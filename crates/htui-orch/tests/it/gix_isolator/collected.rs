//! The `collected` topic of `gix_isolator`.

use super::*;

/// P9 step 6: a `source_branch` pushes its tip to `refs/heads/<target>` of the bare remote; the
/// local `main` does not move, and landing again pushes nothing.
#[tokio::test]
async fn a_collected_branch_lands_on_the_remote_target() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let remote_dir = tempfile::tempdir().expect("a temporary directory");
    let remote = bare_remote(&git, remote_dir.path(), "core", &fix.core.path).await;
    let tip = collected_branch(&git, &fix).await;

    let request = fix.collected_request(&remote, "main", COLLECTED, vec![tip.clone()]);
    assert_eq!(
        fix.isolator.land(&request).await.expect("the landing runs"),
        LandOutcome::Landed { hash: tip.clone() }
    );
    assert_eq!(remote_main(&git, &remote).await, tip, "the remote has it");
    assert_eq!(
        branch_at(&git, &remote, COLLECTED).await,
        None,
        "the collected branch itself is not pushed"
    );
    assert_eq!(
        git_out(&git, &fix.core.path, &["rev-parse", "refs/heads/main"]).await,
        fix.core.head,
        "the local target branch is not moved"
    );
    assert_eq!(
        fix.isolator.land(&request).await.expect("the landing runs"),
        LandOutcome::Landed { hash: tip.clone() },
        "a remote that holds it lands it again with nothing pushed"
    );
    assert_eq!(remote_main(&git, &remote).await, tip);
}

/// P9 step 6: a commit that is not an ancestor of the collected branch is `not_on_target`
/// naming the branch, and a collected branch this checkout lacks is `no_collected_branch`;
/// neither reaches the remote.
#[tokio::test]
async fn a_commit_off_the_collected_branch_is_refused() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let remote_dir = tempfile::tempdir().expect("a temporary directory");
    let remote = bare_remote(&git, remote_dir.path(), "core", &fix.core.path).await;
    let tip = collected_branch(&git, &fix).await;
    // Work on `main` that the collected branch does not hold.
    let off = commit_file(&fix.core.path, "off.txt", "off\n", "not collected");

    assert_eq!(
        fix.isolator
            .land(&fix.collected_request(&remote, "main", COLLECTED, vec![off.clone(), tip]))
            .await
            .expect("the landing runs"),
        LandOutcome::Refused {
            reason: format!("not_on_target: {} is not on {COLLECTED}", &off[..7])
        }
    );
    assert_eq!(
        fix.isolator
            .land(&fix.collected_request(&remote, "main", "htui/item/GONE-1", Vec::new()))
            .await
            .expect("the landing runs"),
        LandOutcome::Refused {
            reason: no_collected_branch("htui/item/GONE-1")
        }
    );
    assert_eq!(
        remote_main(&git, &remote).await,
        fix.core.head,
        "nothing reached the remote"
    );
}

/// P9 step 6: a remote whose target moved refuses the collected tip's fast-forward; nothing is
/// forced and the remote keeps its own commit.
#[tokio::test]
async fn a_collected_branch_onto_a_moved_remote_is_refused_never_forced() {
    let Some(git) = skip_without_git!() else {
        return;
    };
    let fix = Fixture::new(Isolation::Worktree, None).await;
    let elsewhere = tempfile::tempdir().expect("a temporary directory");
    let other = elsewhere.path().join("other");
    std::fs::create_dir_all(&other).expect("the directory is made");
    // `repo_with_one_commit` is deterministic, so the moved remote carries one commit more.
    repo_with_one_commit(&other);
    let foreign = commit_file(&other, "elsewhere.txt", "moved\n", "the remote moved");
    let remote = bare_remote(&git, elsewhere.path(), "core", &other).await;
    let tip = collected_branch(&git, &fix).await;

    assert_eq!(
        fix.isolator
            .land(&fix.collected_request(&remote, "main", COLLECTED, vec![tip]))
            .await
            .expect("the landing runs"),
        LandOutcome::Refused {
            reason: "non_fast_forward: main on the remote has moved; merge it locally, then retry"
                .to_owned()
        }
    );
    assert_eq!(remote_main(&git, &remote).await, foreign, "never forced");
}
