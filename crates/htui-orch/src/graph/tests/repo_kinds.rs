//! The `repo_kinds` module of `tests`.
#![cfg(test)]

use htui_core::fixtures::ids;
use htui_core::model::{
    IntegrateMode, Isolation, NewRepo, PhasePart, RepoId, Split, StepGraphPhase, Vcs,
};
use htui_core::store::MemStore;
use serde_json::json;

use super::super::{ResolveError, RunMode, WriteStore, resolve};
use super::{
    BTreeMap, TestSource, feat_1, integrating_repo, replace_feature, resolve_feat, store_with,
    store_with_settings,
};

/// A repo of the HTUI project; a folder takes no remote and no branch.
async fn add_repo(
    store: &MemStore,
    name: &str,
    vcs: Vcs,
    primary: bool,
    remote: Option<&str>,
) -> RepoId {
    store
        .create_repo(NewRepo {
            id: RepoId::new(),
            project_id: ids::PROJECT_HTUI,
            name: name.to_owned(),
            remote_url: remote.map(str::to_owned),
            default_branch: vcs.is_git().then(|| "main".to_owned()),
            is_primary: primary,
            vcs,
        })
        .await
        .expect("the fixture project takes the repo")
        .id
}

/// The demo fixture with the feature graph's `implement` row edited.
fn with_implement(edit: impl Fn(&mut StepGraphPhase)) -> MemStore {
    store_with(|data| {
        for phase in &mut data.phases {
            if phase.graph_id == ids::GRAPH_HTUI_FEAT && phase.name == "implement" {
                edit(phase);
            }
        }
    })
}

/// A repo-less project refuses a graph with a `needs_repo` phase, and resolves the same
/// graph with an empty scope when no phase needs one; a project with a repo runs it.
#[tokio::test]
async fn a_needs_repo_phase_is_refused_on_a_repo_less_project() {
    let store = with_implement(|phase| phase.needs_repo = true);
    let error = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect_err("the project has no repo");
    assert_eq!(
        error,
        ResolveError::NeedsRepo {
            phase: "implement".to_owned(),
        }
    );
    assert_eq!(
        error.to_string(),
        "`implement` needs a repo and this project has none"
    );

    let store = with_implement(|phase| phase.needs_repo = false);
    let resolved = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("no phase needs a repo");
    assert!(resolved.repo_scope.is_empty(), "{:?}", resolved.repo_scope);

    let store = with_implement(|phase| phase.needs_repo = true);
    let primary = add_repo(&store, "htui", Vcs::Git, true, None).await;
    let resolved = resolve_feat(&store, &TestSource::claude(&store))
        .await
        .expect("the project has a repo");
    assert_eq!(resolved.repo_scope, vec![primary]);
}

/// A plain folder in scope: `shared_serialized` needs git; a phase that copies the
/// folder cannot fan out; `local` fanning out stays `LocalFanOut`; one session in any
/// other isolation resolves.
#[tokio::test]
async fn a_folder_in_scope_refuses_what_it_cannot_carry() {
    let phase = || "implement".to_owned();
    let repo = || "notes".to_owned();
    for (isolation, fan_out, expected) in [
        (
            Isolation::SharedSerialized,
            1,
            Some(ResolveError::FolderNeedsGit {
                phase: phase(),
                repo: repo(),
            }),
        ),
        (
            Isolation::Worktree,
            2,
            Some(ResolveError::FolderFanOut {
                phase: phase(),
                repo: repo(),
                fan_out: 2,
            }),
        ),
        (
            Isolation::Copy,
            2,
            Some(ResolveError::FolderFanOut {
                phase: phase(),
                repo: repo(),
                fan_out: 2,
            }),
        ),
        (
            Isolation::Local,
            2,
            Some(ResolveError::LocalFanOut {
                phase: phase(),
                fan_out: 2,
            }),
        ),
        (Isolation::Worktree, 1, None),
        (Isolation::Copy, 1, None),
        (Isolation::Local, 1, None),
    ] {
        let store = with_implement(|row| {
            row.isolation = Some(isolation);
            row.fan_out = fan_out;
            row.split = if fan_out > 1 {
                Split::Compete
            } else {
                Split::None
            };
        });
        let notes = add_repo(&store, "notes", Vcs::Folder, true, None).await;
        let resolved = resolve_feat(&store, &TestSource::claude(&store)).await;
        match expected {
            Some(refusal) => assert_eq!(
                resolved.map(|_| ()),
                Err(refusal),
                "{isolation} fan_out {fan_out}"
            ),
            None => assert_eq!(
                resolved
                    .unwrap_or_else(|err| panic!("{isolation} resolves: {err}"))
                    .repo_scope,
                vec![notes],
                "{isolation}"
            ),
        }
    }
    assert_eq!(
        ResolveError::FolderNeedsGit {
            phase: phase(),
            repo: repo(),
        }
        .to_string(),
        htui_core::model::folder_needs_git("notes", "implement")
    );
}

/// A `divide` node over a folder: its premerge and parts are git ranges.
#[tokio::test]
async fn a_divide_node_over_a_folder_is_refused() {
    let store = MemStore::demo();
    replace_feature(&store, |body| {
        let node = body
            .nodes
            .iter_mut()
            .find(|node| node.phase.name == "implement")
            .expect("the feature graph has `implement`");
        node.phase.split = Split::Divide;
        node.phase.fan_out = 1;
        node.phase.max_parts = Some(2);
        node.parts = vec![PhasePart {
            phase_id: node.phase.id,
            position: 0,
            key: "api".to_owned(),
            title: "The API".to_owned(),
            brief: String::new(),
            owned_paths: vec!["src/api".to_owned()],
            acceptance: None,
            agent_id: None,
            model: None,
            persona_id: None,
        }];
    })
    .await;
    add_repo(&store, "notes", Vcs::Folder, true, None).await;
    assert_eq!(
        resolve_feat(&store, &TestSource::claude(&store))
            .await
            .map(|_| ()),
        Err(ResolveError::FolderDivide {
            phase: "implement".to_owned(),
            repo: "notes".to_owned(),
        })
    );
}

/// `FEAT-1` touching the primary and `notes`, resolved.
async fn resolve_both(store: &MemStore) -> super::Resolved {
    let mut item = feat_1(store).await;
    item.touched_paths = vec!["src/**".to_owned(), "notes:docs/**".to_owned()];
    resolve(
        store,
        &TestSource::claude(store),
        &item,
        RunMode::Manual,
        &BTreeMap::new(),
        None,
        ids::BOX,
        None,
    )
    .await
    .expect("a git repo beside a folder resolves")
}

/// P12: under a project default of `push` the git repo is frozen and the folder is not;
/// a `pull_request` git repo beside a folder that copies resolves.
#[tokio::test]
async fn a_folder_beside_a_git_repo_is_never_frozen_for_integration() {
    let store = store_with_settings(json!({ "integrate": "push" }));
    let core = add_repo(
        &store,
        "core",
        Vcs::Git,
        true,
        Some("https://forge.example/o/core.git"),
    )
    .await;
    let notes = add_repo(&store, "notes", Vcs::Folder, false, None).await;
    let resolved = resolve_both(&store).await;
    let mut scope = resolved.repo_scope.clone();
    scope.sort_unstable();
    let mut both = vec![core, notes];
    both.sort_unstable();
    assert_eq!(scope, both);
    assert_eq!(
        resolved
            .snapshot
            .integrate
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec![core],
        "the folder writes no record"
    );

    let store = MemStore::demo();
    let core = integrating_repo(&store, IntegrateMode::PullRequest).await;
    add_repo(&store, "notes", Vcs::Folder, false, None).await;
    let resolved = resolve_both(&store).await;
    assert_eq!(
        resolved
            .snapshot
            .integrate
            .keys()
            .copied()
            .collect::<Vec<_>>(),
        vec![core]
    );
}
