//! MOD-106 and MOD-145 T3 repo law.

use super::*;

// ---- MOD-106 / MOD-145 T3: the repo law (plan P4) ------------------------------------------
//
// A project with live repos has exactly one live primary: the first live repo is primary whatever
// its flag says, the primary cannot be unflagged, and archiving it promotes a successor. Archived
// repos leave `repos`, box choices and requested scopes, free their name and keep their history.
// A folder has no remote and no branch and integrates locally only; a git repo needs a branch.

/// MOD-145: a folder request with a fresh id: no remote, no branch.
pub(super) fn new_folder(project: ProjectId, name: &str, is_primary: bool) -> NewRepo {
    NewRepo {
        vcs: Vcs::Folder,
        remote_url: None,
        default_branch: None,
        ..new_repo(project, name, is_primary)
    }
}

/// MOD-106: `project`'s live repos as `(name, is_primary)`, in `repos` order.
pub(super) async fn repo_flags<S: WriteStore>(
    case: &str,
    store: &S,
    project: ProjectId,
) -> Vec<(String, bool)> {
    store
        .repos(project)
        .await
        .expect(case)
        .into_iter()
        .map(|row| (row.name, row.is_primary))
        .collect()
}

/// MOD-106: `name` created in `project`, or a panic naming the case.
pub(super) async fn created_repo<S: WriteStore>(case: &str, store: &S, new: NewRepo) -> Repo {
    let name = new.name.clone();
    store
        .create_repo(new)
        .await
        .unwrap_or_else(|error| panic!("{case}: repo `{name}` is created: {error}"))
}

/// MOD-106 P4: the project's first live repo is primary whatever `is_primary` says, a git repo
/// and a folder alike, and so is the first live repo after the last one was archived.
pub(super) async fn a_first_repo_is_primary_whatever_the_flag<S: WriteStore>(store: &S) {
    const CASE: &str = "a_first_repo_is_primary_whatever_the_flag";
    let git = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "core", false)).await;
    assert!(git.is_primary, "{CASE}: the first git repo is primary");

    let other = store
        .create_project(new_project("t3-first-folder"))
        .await
        .expect(CASE);
    let folder = created_repo(CASE, store, new_folder(other.id, "notes", false)).await;
    assert!(folder.is_primary, "{CASE}: the first folder is primary");

    let archived = applied(
        CASE,
        store
            .archive_repo(git.id, git.updated_at, None)
            .await
            .expect(CASE),
    );
    assert!(
        archived.archived_at.is_some(),
        "{CASE}: the repo is archived"
    );
    let again = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "web", false)).await;
    assert!(
        again.is_primary,
        "{CASE}: the first live repo after the last was archived is primary"
    );
    assert_eq!(
        repo_flags(CASE, store, ids::PROJECT_HTUI).await,
        vec![("web".to_owned(), true)],
        "{CASE}: one live primary"
    );
}

/// MOD-106 P4: a second repo keeps its flag: `false` stays a plain repo, `true` demotes the
/// primary in the same write.
pub(super) async fn a_second_repo_keeps_the_flag<S: WriteStore>(store: &S) {
    const CASE: &str = "a_second_repo_keeps_the_flag";
    created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "core", false)).await;
    let docs = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "docs", false)).await;
    assert!(
        !docs.is_primary,
        "{CASE}: a second repo asked plain stays plain"
    );
    let notes = created_repo(CASE, store, new_folder(ids::PROJECT_HTUI, "notes", true)).await;
    assert!(notes.is_primary, "{CASE}: a repo asked primary is primary");
    assert_eq!(
        repo_flags(CASE, store, ids::PROJECT_HTUI).await,
        vec![
            ("core".to_owned(), false),
            ("docs".to_owned(), false),
            ("notes".to_owned(), true),
        ],
        "{CASE}: promoting demoted the first primary"
    );
}

/// MOD-106 P4: `is_primary: Some(false)` on the primary is `primary_required` and writes
/// nothing; `Some(false)` on a plain repo is a no-op that applies.
pub(super) async fn unflagging_the_primary_is_refused<S: WriteStore>(store: &S) {
    const CASE: &str = "unflagging_the_primary_is_refused";
    let core = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "core", true)).await;
    let docs = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "docs", false)).await;
    refused_with(
        CASE,
        store
            .update_repo(
                core.id,
                core.updated_at,
                RepoPatch {
                    is_primary: Some(false),
                    name: Some("renamed".to_owned()),
                    ..RepoPatch::default()
                },
            )
            .await,
        &primary_required("core"),
        "unflagging the primary",
    );
    let rows = store.repos(ids::PROJECT_HTUI).await.expect(CASE);
    assert_eq!(
        rows.iter().find(|row| row.id == core.id),
        Some(&core),
        "{CASE}: the refusal wrote nothing"
    );
    let plain = applied(
        CASE,
        store
            .update_repo(
                docs.id,
                docs.updated_at,
                RepoPatch {
                    is_primary: Some(false),
                    ..RepoPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert!(!plain.is_primary, "{CASE}: a plain repo stays plain");
}

/// MOD-106 P4: archiving the primary with a named successor promotes that successor, and the
/// archived row is neither primary nor live.
pub(super) async fn archive_promotes_the_named_successor<S: WriteStore>(store: &S) {
    const CASE: &str = "archive_promotes_the_named_successor";
    let core = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "core", true)).await;
    created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "docs", false)).await;
    let web = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "web", false)).await;
    let archived = applied(
        CASE,
        store
            .archive_repo(core.id, core.updated_at, Some(web.id))
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            archived.id,
            archived.is_primary,
            archived.archived_at.is_some()
        ),
        (core.id, false, true),
        "{CASE}: the archived row is answered, not primary, archived"
    );
    assert!(
        archived.updated_at > core.updated_at,
        "{CASE}: the archive moved the token"
    );
    assert_eq!(
        repo_flags(CASE, store, ids::PROJECT_HTUI).await,
        vec![("docs".to_owned(), false), ("web".to_owned(), true)],
        "{CASE}: the named successor is primary"
    );
}

/// MOD-106 P4: archiving the primary with no successor promotes the oldest live repo by
/// `(created_at, id)`; on equal `created_at` the lower id.
pub(super) async fn archive_promotes_the_oldest_live_without_one<S: WriteStore>(store: &S) {
    const CASE: &str = "archive_promotes_the_oldest_live_without_one";
    let core = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "core", true)).await;
    let (low, high) = {
        let (left, right) = (RepoId::new(), RepoId::new());
        if left < right {
            (left, right)
        } else {
            (right, left)
        }
    };
    // `omega` is created first, with the lower id: oldest on both keys, and last by name, so a
    // store that promoted by name would pick `alpha`.
    created_repo(
        CASE,
        store,
        NewRepo {
            id: low,
            ..new_repo(ids::PROJECT_HTUI, "omega", false)
        },
    )
    .await;
    created_repo(
        CASE,
        store,
        NewRepo {
            id: high,
            ..new_repo(ids::PROJECT_HTUI, "alpha", false)
        },
    )
    .await;
    applied(
        CASE,
        store
            .archive_repo(core.id, core.updated_at, None)
            .await
            .expect(CASE),
    );
    assert_eq!(
        repo_flags(CASE, store, ids::PROJECT_HTUI).await,
        vec![("alpha".to_owned(), false), ("omega".to_owned(), true)],
        "{CASE}: the oldest live repo is primary"
    );
}

/// MOD-106 P4: archiving the last live repo leaves the project repo-less; the row stays in
/// `repos_with_archived` with its `repo_box_path` rows.
pub(super) async fn archiving_the_last_repo_leaves_the_project_repo_less<S: WriteStore>(store: &S) {
    const CASE: &str = "archiving_the_last_repo_leaves_the_project_repo_less";
    let core = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "core", true)).await;
    store
        .upsert_repo_box_path(&RepoBoxPath {
            repo_id: core.id,
            box_id: ids::BOX,
            local_path: "/src/core".to_owned(),
            updated_at: Utc::now(),
        })
        .await
        .expect(CASE);
    let archived = applied(
        CASE,
        store
            .archive_repo(core.id, core.updated_at, None)
            .await
            .expect(CASE),
    );
    assert_eq!(
        store.repos(ids::PROJECT_HTUI).await.expect(CASE),
        Vec::<Repo>::new(),
        "{CASE}: no live repo"
    );
    assert_eq!(
        store
            .repos_with_archived(ids::PROJECT_HTUI)
            .await
            .expect(CASE),
        vec![archived],
        "{CASE}: the archived row keeps its history"
    );
    assert_eq!(
        store
            .repo_box_paths(core.id)
            .await
            .expect(CASE)
            .into_iter()
            .map(|row| row.local_path)
            .collect::<Vec<_>>(),
        vec!["/src/core".to_owned()],
        "{CASE}: its box paths stay"
    );
}

/// MOD-106 P4: a successor that is archived, of another project, unknown or the archived repo
/// itself is `successor_not_live`, and nothing is written.
pub(super) async fn archive_refuses_a_successor_that_is_not_live<S: WriteStore>(store: &S) {
    const CASE: &str = "archive_refuses_a_successor_that_is_not_live";
    let core = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "core", true)).await;
    created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "docs", false)).await;
    let gone = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "gone", false)).await;
    applied(
        CASE,
        store
            .archive_repo(gone.id, gone.updated_at, None)
            .await
            .expect(CASE),
    );
    let other = store
        .create_project(new_project("t3-successor"))
        .await
        .expect(CASE);
    let foreign = created_repo(CASE, store, new_repo(other.id, "foreign", false)).await;
    let before = store
        .repos_with_archived(ids::PROJECT_HTUI)
        .await
        .expect(CASE);
    let unknown = RepoId::new();
    for (successor, what) in [
        (gone.id, "an archived successor"),
        (foreign.id, "another project's repo"),
        (core.id, "the archived repo itself"),
        (unknown, "an unknown repo"),
    ] {
        refused_with(
            CASE,
            store
                .archive_repo(core.id, core.updated_at, Some(successor))
                .await,
            &successor_not_live(successor),
            what,
        );
    }
    assert_eq!(
        store
            .repos_with_archived(ids::PROJECT_HTUI)
            .await
            .expect(CASE),
        before,
        "{CASE}: every refusal wrote nothing"
    );
}

/// MOD-106 P4 (C15): a live run (`queued`, `running`, `awaiting_approval`, `stopped`,
/// `waiting`) holding the repo in its `repo_scope` refuses the archive with `repo_in_use`; a
/// `done` one does not.
pub(super) async fn archive_refuses_a_repo_a_live_run_scopes<S: WriteStore>(store: &S) {
    use crate::model::RunStatus;

    const CASE: &str = "archive_refuses_a_repo_a_live_run_scopes";
    created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "core", true)).await;
    let docs = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "docs", false)).await;
    let item = minted(CASE, store, "holds docs").await;
    let at = seam_clock();
    let run = store
        .create_run(new_run(ids::PROJECT_HTUI, item, vec![docs.id]))
        .await
        .expect(CASE)
        .id;
    let refused = async |status: RunStatus| {
        refused_with(
            CASE,
            store.archive_repo(docs.id, docs.updated_at, None).await,
            &repo_in_use("docs", 1),
            &format!("a {status} run"),
        );
    };
    refused(RunStatus::Queued).await;
    for (from, to) in [
        (RunStatus::Queued, RunStatus::Running),
        (RunStatus::Running, RunStatus::AwaitingApproval),
        (RunStatus::AwaitingApproval, RunStatus::Running),
        (RunStatus::Running, RunStatus::Stopped),
        (RunStatus::Stopped, RunStatus::Running),
        (RunStatus::Running, RunStatus::Waiting),
        (RunStatus::Waiting, RunStatus::Running),
    ] {
        assert!(
            store.transition_run(run, from, to, at).await.expect(CASE),
            "{CASE}: the run moves {from} -> {to}"
        );
        refused(to).await;
    }
    assert_eq!(
        store.repos(ids::PROJECT_HTUI).await.expect(CASE).len(),
        2,
        "{CASE}: every refusal wrote nothing"
    );
    // The primary is not in the run's scope: archiving it is not refused.
    let other = store
        .create_project(new_project("t3-in-use"))
        .await
        .expect(CASE);
    let elsewhere = created_repo(CASE, store, new_repo(other.id, "docs", false)).await;
    applied(
        CASE,
        store
            .archive_repo(elsewhere.id, elsewhere.updated_at, None)
            .await
            .expect(CASE),
    );
    store
        .finish_run(run, RunStatus::Done, None, at)
        .await
        .expect(CASE);
    let archived = applied(
        CASE,
        store
            .archive_repo(docs.id, docs.updated_at, None)
            .await
            .expect(CASE),
    );
    assert!(
        archived.archived_at.is_some(),
        "{CASE}: a done run does not hold the repo"
    );
    assert_eq!(
        repo_flags(CASE, store, ids::PROJECT_HTUI).await,
        vec![("core".to_owned(), true)],
        "{CASE}: the primary stays"
    );
}

/// MOD-106 P4: `archive_repo` is a compare-and-set: a spent token is `Stale` with the row as it
/// is, and nothing is written.
pub(super) async fn archive_is_a_cas<S: WriteStore>(store: &S) {
    const CASE: &str = "archive_is_a_cas";
    let core = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "core", true)).await;
    created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "docs", false)).await;
    let renamed = applied(
        CASE,
        store
            .update_repo(
                core.id,
                core.updated_at,
                RepoPatch {
                    name: Some("kernel".to_owned()),
                    ..RepoPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    let spent = stale(
        CASE,
        store
            .archive_repo(core.id, core.updated_at, None)
            .await
            .expect(CASE),
    );
    assert_eq!(spent, renamed, "{CASE}: Stale carries the row as it is now");
    assert_eq!(
        repo_flags(CASE, store, ids::PROJECT_HTUI).await,
        vec![("docs".to_owned(), false), ("kernel".to_owned(), true)],
        "{CASE}: a stale archive wrote nothing"
    );
    let unknown = store
        .archive_repo(RepoId::new(), core.updated_at, None)
        .await;
    assert!(
        matches!(unknown, Err(StoreError::NotFound { entity: "repo", .. })),
        "{CASE}: an unknown id is NotFound, got {unknown:?}"
    );
}

/// MOD-106 P4: an archived repo refuses an edit and a second archive with `repo_archived`.
pub(super) async fn an_archived_repo_refuses_updates<S: WriteStore>(store: &S) {
    const CASE: &str = "an_archived_repo_refuses_updates";
    created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "core", true)).await;
    let docs = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "docs", false)).await;
    let archived = applied(
        CASE,
        store
            .archive_repo(docs.id, docs.updated_at, None)
            .await
            .expect(CASE),
    );
    for (patch, what) in [
        (
            RepoPatch {
                name: Some("documents".to_owned()),
                ..RepoPatch::default()
            },
            "a rename",
        ),
        (
            RepoPatch {
                is_primary: Some(true),
                ..RepoPatch::default()
            },
            "a promotion",
        ),
    ] {
        refused_with(
            CASE,
            store.update_repo(docs.id, archived.updated_at, patch).await,
            &repo_archived("docs"),
            what,
        );
    }
    refused_with(
        CASE,
        store.archive_repo(docs.id, archived.updated_at, None).await,
        &repo_archived("docs"),
        "a second archive",
    );
    assert_eq!(
        store
            .repos_with_archived(ids::PROJECT_HTUI)
            .await
            .expect(CASE)
            .last(),
        Some(&archived),
        "{CASE}: every refusal wrote nothing"
    );
}

/// MOD-106 P4: `repos` answers live rows only, by name bytes.
pub(super) async fn repos_lists_live_repos_only<S: WriteStore>(store: &S) {
    const CASE: &str = "repos_lists_live_repos_only";
    created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "core", true)).await;
    let beta = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "beta", false)).await;
    created_repo(CASE, store, new_folder(ids::PROJECT_HTUI, "alpha", false)).await;
    applied(
        CASE,
        store
            .archive_repo(beta.id, beta.updated_at, None)
            .await
            .expect(CASE),
    );
    assert_eq!(
        repo_flags(CASE, store, ids::PROJECT_HTUI).await,
        vec![("alpha".to_owned(), false), ("core".to_owned(), true)],
        "{CASE}: the archived repo is not listed"
    );
}

/// MOD-106 P4: `repos_with_archived` answers live and archived rows by name bytes, then
/// `archived_at` (the live row of a name after its archived ones).
pub(super) async fn repos_with_archived_lists_both<S: WriteStore>(store: &S) {
    const CASE: &str = "repos_with_archived_lists_both";
    created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "core", true)).await;
    let first = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "beta", false)).await;
    created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "alpha", false)).await;
    applied(
        CASE,
        store
            .archive_repo(first.id, first.updated_at, None)
            .await
            .expect(CASE),
    );
    let second = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "beta", false)).await;
    let rows = store
        .repos_with_archived(ids::PROJECT_HTUI)
        .await
        .expect(CASE);
    assert_eq!(
        rows.iter()
            .map(|row| (row.name.as_str(), row.id, row.archived_at.is_some()))
            .collect::<Vec<_>>(),
        vec![
            ("alpha", rows[0].id, false),
            ("beta", first.id, true),
            ("beta", second.id, false),
            ("core", rows[3].id, false),
        ],
        "{CASE}: by name, the archived row before the live one"
    );
    assert_eq!(
        repo_flags(CASE, store, ids::PROJECT_HTUI).await.len(),
        3,
        "{CASE}: repos still answers the live three"
    );
}

/// MOD-106 P4: an archived repo's name is free: a new repo takes it, primary when it is the only
/// live one.
pub(super) async fn an_archived_name_registers_again<S: WriteStore>(store: &S) {
    const CASE: &str = "an_archived_name_registers_again";
    let core = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "core", true)).await;
    let duplicate = store
        .create_repo(new_repo(ids::PROJECT_HTUI, "core", false))
        .await;
    assert!(
        matches!(duplicate, Err(StoreError::Constraint(_))),
        "{CASE}: a live name is taken, got {duplicate:?}"
    );
    applied(
        CASE,
        store
            .archive_repo(core.id, core.updated_at, None)
            .await
            .expect(CASE),
    );
    let again = created_repo(CASE, store, new_folder(ids::PROJECT_HTUI, "core", false)).await;
    assert_ne!(again.id, core.id, "{CASE}: a new row");
    assert!(again.is_primary, "{CASE}: the only live repo is primary");
    assert_eq!(
        store
            .repos_with_archived(ids::PROJECT_HTUI)
            .await
            .expect(CASE)
            .into_iter()
            .map(|row| (row.id, row.vcs))
            .collect::<Vec<_>>(),
        vec![(core.id, Vcs::Git), (again.id, Vcs::Folder)],
        "{CASE}: both rows are kept"
    );
}

/// MOD-145 P4: a folder with a remote or a branch is refused on create and on update; clearing a
/// folder's (absent) remote applies.
pub(super) async fn a_folder_refuses_git_fields<S: WriteStore>(store: &S) {
    const CASE: &str = "a_folder_refuses_git_fields";
    for (new, what) in [
        (
            NewRepo {
                remote_url: Some("git@example.invalid:notes.git".to_owned()),
                ..new_folder(ids::PROJECT_HTUI, "notes", false)
            },
            "a folder with a remote",
        ),
        (
            NewRepo {
                default_branch: Some("main".to_owned()),
                ..new_folder(ids::PROJECT_HTUI, "notes", false)
            },
            "a folder with a branch",
        ),
    ] {
        refused_with(
            CASE,
            store.create_repo(new).await,
            &folder_has_no_git_fields("notes"),
            what,
        );
    }
    assert_eq!(
        store.repos(ids::PROJECT_HTUI).await.expect(CASE),
        Vec::<Repo>::new(),
        "{CASE}: no refused create wrote a row"
    );
    let notes = created_repo(CASE, store, new_folder(ids::PROJECT_HTUI, "notes", false)).await;
    for (patch, what) in [
        (
            RepoPatch {
                default_branch: Some("main".to_owned()),
                ..RepoPatch::default()
            },
            "a branch on a folder",
        ),
        (
            RepoPatch {
                remote_url: Some(Some("git@example.invalid:notes.git".to_owned())),
                ..RepoPatch::default()
            },
            "a remote on a folder",
        ),
    ] {
        refused_with(
            CASE,
            store.update_repo(notes.id, notes.updated_at, patch).await,
            &folder_has_no_git_fields("notes"),
            what,
        );
    }
    let cleared = applied(
        CASE,
        store
            .update_repo(
                notes.id,
                notes.updated_at,
                RepoPatch {
                    remote_url: Some(None),
                    name: Some("journal".to_owned()),
                    ..RepoPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            cleared.name.as_str(),
            cleared.remote_url,
            cleared.default_branch
        ),
        ("journal", None, None),
        "{CASE}: a rename and a remote clear apply"
    );
}

/// MOD-145 P4: a git repo without a default branch is `git_needs_branch`.
pub(super) async fn a_git_repo_needs_a_branch<S: WriteStore>(store: &S) {
    const CASE: &str = "a_git_repo_needs_a_branch";
    refused_with(
        CASE,
        store
            .create_repo(NewRepo {
                default_branch: None,
                ..new_repo(ids::PROJECT_HTUI, "core", false)
            })
            .await,
        &git_needs_branch("core"),
        "a git repo with no branch",
    );
    assert_eq!(
        store.repos(ids::PROJECT_HTUI).await.expect(CASE),
        Vec::<Repo>::new(),
        "{CASE}: nothing written"
    );
}

/// MOD-145 P4: a folder's `integrate` takes `local` or the project default, never `push` or
/// `pull_request`.
pub(super) async fn a_folder_integrates_locally<S: WriteStore>(store: &S) {
    const CASE: &str = "a_folder_integrates_locally";
    let notes = created_repo(CASE, store, new_folder(ids::PROJECT_HTUI, "notes", false)).await;
    for mode in [IntegrateMode::Push, IntegrateMode::PullRequest] {
        refused_with(
            CASE,
            store
                .update_repo(
                    notes.id,
                    notes.updated_at,
                    RepoPatch {
                        integrate: Some(Some(mode)),
                        ..RepoPatch::default()
                    },
                )
                .await,
            &folder_integrates_locally("notes"),
            &format!("a folder integrating {mode}"),
        );
    }
    let local = applied(
        CASE,
        store
            .update_repo(
                notes.id,
                notes.updated_at,
                RepoPatch {
                    integrate: Some(Some(IntegrateMode::Local)),
                    ..RepoPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(
        local.integrate,
        Some(IntegrateMode::Local),
        "{CASE}: local applies"
    );
    let cleared = applied(
        CASE,
        store
            .update_repo(
                notes.id,
                local.updated_at,
                RepoPatch {
                    integrate: Some(None),
                    ..RepoPatch::default()
                },
            )
            .await
            .expect(CASE),
    );
    assert_eq!(cleared.integrate, None, "{CASE}: clearing applies");
}

/// MOD-106 P4: a run's requested scope naming an archived repo is refused as an unknown one
/// (`references_no_row`), and no run is written.
pub(super) async fn a_requested_scope_naming_an_archived_repo_is_refused<S: WriteStore>(store: &S) {
    const CASE: &str = "a_requested_scope_naming_an_archived_repo_is_refused";
    created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "core", true)).await;
    let docs = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "docs", false)).await;
    applied(
        CASE,
        store
            .archive_repo(docs.id, docs.updated_at, None)
            .await
            .expect(CASE),
    );
    let item = minted(CASE, store, "asks for an archived repo").await;
    refused_with(
        CASE,
        store
            .create_run(new_run(ids::PROJECT_HTUI, item, vec![docs.id]))
            .await,
        &references_no_row("run.repo_scope", docs.id, "repo"),
        "a scope naming an archived repo",
    );
    assert_eq!(
        store.runs(item).await.expect(CASE).len(),
        0,
        "{CASE}: no run was written"
    );
}

/// MOD-145 P15: `set_isolation_path` writes the step's session folder under its fence: a wrong
/// lease is `Fenced`, an unknown step `NotFound`.
pub(super) async fn set_isolation_path_writes_the_session_folder<S: WriteStore>(store: &S) {
    const CASE: &str = "set_isolation_path_writes_the_session_folder";
    let owner = Uuid::now_v7();
    let (run, step) = leased_step(CASE, store, owner, seam_clock()).await;
    let path_of = async || {
        store
            .run_steps(run)
            .await
            .expect(CASE)
            .into_iter()
            .find(|row| row.id == step)
            .unwrap_or_else(|| panic!("{CASE}: the step is listed"))
    };
    let before = path_of().await;
    assert_eq!(before.isolation_path, None, "{CASE}: no path yet");
    let fenced = store
        .set_isolation_path(StepFence::Lease(Uuid::now_v7()), step, "/scratch/elsewhere")
        .await;
    assert!(
        matches!(fenced, Err(StoreError::Fenced { step: s }) if s == step),
        "{CASE}: another lease is Fenced, got {fenced:?}"
    );
    assert_eq!(
        path_of().await,
        before,
        "{CASE}: the fenced write wrote nothing"
    );
    store
        .set_isolation_path(StepFence::Lease(owner), step, "/scratch/run/session")
        .await
        .expect(CASE);
    let after = path_of().await;
    assert_eq!(
        after.isolation_path.as_deref(),
        Some("/scratch/run/session"),
        "{CASE}: the session folder is written"
    );
    not_found_on(
        CASE,
        store
            .set_isolation_path(StepFence::Lease(owner), StepId::new(), "/x")
            .await,
        "run_step",
        "an unknown step",
    );
}

/// MOD-145 P8: a folder copy's row of the step, under `owner`'s lease.
pub(super) async fn folder_copy_step<S: WriteStore>(
    case: &str,
    store: &S,
    owner: Uuid,
    mode: Isolation,
) -> (RunId, StepId, Repo) {
    let notes = created_repo(case, store, new_folder(ids::PROJECT_HTUI, "notes", false)).await;
    let (run, step) = leased_step(case, store, owner, seam_clock()).await;
    store
        .upsert_step_tree(
            StepFence::Lease(owner),
            step,
            &[RunStepTree {
                run_step_id: step,
                repo_id: notes.id,
                mode,
                path: "/scratch/run/notes".to_owned(),
                base_ref: crate::model::folder_copy_base(&"ab".repeat(32)),
                dirty: false,
                files_changed: None,
            }],
        )
        .await
        .expect(case);
    (run, step, notes)
}

/// MOD-145 P8: `record_folder_sync` sets a `copy` row's `files_changed` under the fence and
/// moves the step's `updated_at`.
pub(super) async fn record_folder_sync_sets_files_changed<S: WriteStore>(store: &S) {
    const CASE: &str = "record_folder_sync_sets_files_changed";
    let owner = Uuid::now_v7();
    let (run, step, notes) = folder_copy_step(CASE, store, owner, Isolation::Copy).await;
    let step_row = async || {
        store
            .run_steps(run)
            .await
            .expect(CASE)
            .into_iter()
            .find(|row| row.id == step)
            .unwrap_or_else(|| panic!("{CASE}: the step is listed"))
    };
    let before = step_row().await;
    let fenced = store
        .record_folder_sync(StepFence::Lease(Uuid::now_v7()), step, notes.id, 3)
        .await;
    assert!(
        matches!(fenced, Err(StoreError::Fenced { step: s }) if s == step),
        "{CASE}: another lease is Fenced, got {fenced:?}"
    );
    store
        .record_folder_sync(StepFence::Lease(owner), step, notes.id, 3)
        .await
        .expect(CASE);
    let trees = store.step_trees(step).await.expect(CASE);
    assert_eq!(
        trees
            .iter()
            .map(|row| row.files_changed)
            .collect::<Vec<_>>(),
        vec![Some(3)],
        "{CASE}: the count is written"
    );
    assert!(
        step_row().await.updated_at > before.updated_at,
        "{CASE}: the step's updated_at moved, so the mirror's cursor does"
    );
    store
        .record_folder_sync(StepFence::Lease(owner), step, notes.id, 0)
        .await
        .expect(CASE);
    assert_eq!(
        store.step_trees(step).await.expect(CASE)[0].files_changed,
        Some(0),
        "{CASE}: a second sync replaces it"
    );
}

/// MOD-145 P8: `record_folder_sync` refuses a `local` row, a repo with no row and a negative
/// count, writing nothing.
pub(super) async fn record_folder_sync_refuses_a_row_that_is_not_a_copy<S: WriteStore>(store: &S) {
    const CASE: &str = "record_folder_sync_refuses_a_row_that_is_not_a_copy";
    let owner = Uuid::now_v7();
    let (_, step, notes) = folder_copy_step(CASE, store, owner, Isolation::Local).await;
    refused_with(
        CASE,
        store
            .record_folder_sync(StepFence::Lease(owner), step, notes.id, 2)
            .await,
        &no_folder_copy(step, notes.id),
        "a local row",
    );
    let unknown = RepoId::new();
    refused_with(
        CASE,
        store
            .record_folder_sync(StepFence::Lease(owner), step, unknown, 2)
            .await,
        &no_folder_copy(step, unknown),
        "a repo with no row",
    );
    refused_with(
        CASE,
        store
            .record_folder_sync(StepFence::Lease(owner), step, notes.id, -1)
            .await,
        &files_changed_negative(-1),
        "a negative count",
    );
    assert_eq!(
        store.step_trees(step).await.expect(CASE)[0].files_changed,
        None,
        "{CASE}: every refusal wrote nothing"
    );
    not_found_on(
        CASE,
        store
            .record_folder_sync(StepFence::Lease(owner), StepId::new(), notes.id, 2)
            .await,
        "run_step",
        "an unknown step",
    );
}

/// MOD-145 F1 S-L3: `upsert_step_tree` never writes `files_changed`: a new row has none
/// whatever the caller's row carries, and a re-upsert keeps the count `record_folder_sync` wrote.
pub(super) async fn upsert_step_tree_leaves_files_changed_alone<S: WriteStore>(store: &S) {
    const CASE: &str = "upsert_step_tree_leaves_files_changed_alone";
    let owner = Uuid::now_v7();
    let notes = created_repo(CASE, store, new_folder(ids::PROJECT_HTUI, "notes", false)).await;
    let (_, step) = leased_step(CASE, store, owner, seam_clock()).await;
    let tree = |files_changed| RunStepTree {
        run_step_id: step,
        repo_id: notes.id,
        mode: Isolation::Copy,
        path: "/scratch/run/notes".to_owned(),
        base_ref: crate::model::folder_copy_base(&"ab".repeat(32)),
        dirty: false,
        files_changed,
    };
    let count = async || store.step_trees(step).await.expect(CASE)[0].files_changed;
    store
        .upsert_step_tree(StepFence::Lease(owner), step, &[tree(Some(7))])
        .await
        .expect(CASE);
    assert_eq!(count().await, None, "{CASE}: a new row has no count");
    store
        .record_folder_sync(StepFence::Lease(owner), step, notes.id, 3)
        .await
        .expect(CASE);
    for carried in [None, Some(9)] {
        store
            .upsert_step_tree(StepFence::Lease(owner), step, &[tree(carried)])
            .await
            .expect(CASE);
        assert_eq!(
            count().await,
            Some(3),
            "{CASE}: a re-upsert carrying {carried:?} keeps the synced count"
        );
    }
}

/// MOD-145 F1 S-L4: `record_folder_sync` refuses the `copy` row of a git repo, writing nothing:
/// only a folder has a copy-back to count.
pub(super) async fn record_folder_sync_refuses_a_git_repos_copy<S: WriteStore>(store: &S) {
    const CASE: &str = "record_folder_sync_refuses_a_git_repos_copy";
    let owner = Uuid::now_v7();
    let core = created_repo(CASE, store, new_repo(ids::PROJECT_HTUI, "core", true)).await;
    let (_, step) = leased_step(CASE, store, owner, seam_clock()).await;
    store
        .upsert_step_tree(
            StepFence::Lease(owner),
            step,
            &[RunStepTree {
                run_step_id: step,
                repo_id: core.id,
                mode: Isolation::Copy,
                path: "/scratch/run/core".to_owned(),
                base_ref: "main".to_owned(),
                dirty: false,
                files_changed: None,
            }],
        )
        .await
        .expect(CASE);
    refused_with(
        CASE,
        store
            .record_folder_sync(StepFence::Lease(owner), step, core.id, 2)
            .await,
        &no_folder_copy(step, core.id),
        "a git repo's copy row",
    );
    assert_eq!(
        store.step_trees(step).await.expect(CASE)[0].files_changed,
        None,
        "{CASE}: the refusal wrote nothing"
    );
}

/// MOD-145 F1 S-L4: `set_isolation_path` refuses a step that has trees (its path is the
/// primary tree's, `upsert_step_tree`'s choice), writing nothing.
pub(super) async fn set_isolation_path_refuses_a_step_with_trees<S: WriteStore>(store: &S) {
    const CASE: &str = "set_isolation_path_refuses_a_step_with_trees";
    let owner = Uuid::now_v7();
    let (run, step, _) = folder_copy_step(CASE, store, owner, Isolation::Copy).await;
    let path_of = async || {
        store
            .run_steps(run)
            .await
            .expect(CASE)
            .into_iter()
            .find(|row| row.id == step)
            .unwrap_or_else(|| panic!("{CASE}: the step is listed"))
            .isolation_path
    };
    assert_eq!(
        path_of().await.as_deref(),
        Some("/scratch/run/notes"),
        "{CASE}: the tree named the path"
    );
    refused_with(
        CASE,
        store
            .set_isolation_path(StepFence::Lease(owner), step, "/scratch/run/session")
            .await,
        &step_has_trees(step),
        "a step with trees",
    );
    assert_eq!(
        path_of().await.as_deref(),
        Some("/scratch/run/notes"),
        "{CASE}: the refusal wrote nothing"
    );
}
