//! Release and reacquire of a step's guards.
#![cfg(test)]

use super::*;

/// D99: `release(run)` gives back every guard the run's steps hold and removes nothing — the
/// adopter reads those trees.
#[tokio::test]
async fn release_frees_a_shared_guard_without_removing_a_tree() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    let (docs, docs_checkout, _) = repo(dir.path(), "docs", false);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(
        &dir.path().join("trees"),
        &[(core, core_checkout), (docs, docs_checkout)],
    ))
    .expect("the config validates");

    let first = RunId::new();
    isolator
        .prepare(
            first,
            StepId::new(),
            &[core],
            Isolation::SharedSerialized,
            None,
        )
        .await
        .expect("the shared step prepares");
    let worktree = isolator
        .prepare(first, StepId::new(), &[docs], Isolation::Worktree, None)
        .await
        .expect("the worktree step prepares");
    let worktree_path = PathBuf::from(&worktree.trees[0].tree.path);

    isolator.release(first).await.expect("release answers");

    tokio::time::timeout(
        Duration::from_secs(5),
        isolator.prepare(
            RunId::new(),
            StepId::new(),
            &[core],
            Isolation::SharedSerialized,
            None,
        ),
    )
    .await
    .expect("the released guard admits the next run")
    .expect("the next run prepares");
    assert!(core_path.join("f").exists(), "the checkout is untouched");
    assert!(
        worktree_path.join(".git").exists(),
        "the worktree tree is still there"
    );
}

/// D5a: a stopped step at its base takes its guard back with the tree exactly as the stop left
/// it — dirt included, nothing reset, nothing labelled — holds it until its own `capture`, and
/// a second `reacquire` of the same step does not wait on itself.
#[tokio::test]
async fn reacquire_at_base_holds_the_guard_until_capture_and_resets_nothing() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, head) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let (run, step) = (RunId::new(), StepId::new());
    let prepared = isolator
        .prepare(run, step, &[core], Isolation::SharedSerialized, None)
        .await
        .expect("the step prepares");
    let rows = rows(&prepared);
    std::fs::write(core_path.join("f"), "half-done\n").expect("the agent edits f");
    // `settle_stop`'s release.
    isolator.release(run).await.expect("release answers");
    assert_free(&isolator, core, "after the stop").await;

    isolator
        .reacquire(run, step, &rows)
        .await
        .expect("a checkout at its base is reacquired");
    assert_held(&isolator, core, "after reacquire").await;
    tokio::time::timeout(Duration::from_secs(5), isolator.reacquire(run, step, &rows))
        .await
        .expect("a second reacquire does not wait on its own guard")
        .expect("and is admitted");
    assert_held(&isolator, core, "after the second reacquire").await;

    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        head
    );
    assert_eq!(
        std::fs::read_to_string(core_path.join("f")).expect("f reads"),
        "half-done\n",
        "the stopped step's edit is still there"
    );
    assert!(
        htui_refs(&core_path).is_empty(),
        "no `htui/` ref was written"
    );

    isolator
        .capture(step, &rows)
        .await
        .expect("the step captures");
    assert_free(&isolator, core, "after capture").await;
}

/// D5a: the step's own commits, and its own `htui/<step>` label among them, are its own work:
/// reacquired, guard held, `HEAD` left where the step left it.
#[tokio::test]
async fn reacquire_admits_the_step_s_own_commits_and_its_own_label() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let (run, step) = (RunId::new(), StepId::new());
    let prepared = isolator
        .prepare(run, step, &[core], Isolation::SharedSerialized, None)
        .await
        .expect("the step prepares");
    let rows = rows(&prepared);
    commit_file(&core_path, "g", "one\n", "the agent's first commit");
    let own = commit_file(&core_path, "h", "two\n", "the agent's second commit");
    crate::isolate::git::create_branch(&core_path, &format!("htui/{step}"), &own)
        .expect("the step's own label");
    isolator.release(run).await.expect("release answers");

    isolator
        .reacquire(run, step, &rows)
        .await
        .expect("the step's own commits are reacquired");
    assert_held(&isolator, core, "after reacquire").await;
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        own,
        "never reset"
    );

    isolator
        .capture(step, &rows)
        .await
        .expect("the step captures");
    assert_free(&isolator, core, "after capture").await;
}

/// D5a: another step walked the shared checkout while this one was stopped, and its capture
/// labelled what it committed. `HEAD` still descends from the base, but the foreign label on
/// `base..HEAD` says the work is not this step's: refused with `moved_while_stopped`, every
/// guard the call took released, nothing reset.
#[tokio::test]
async fn reacquire_refuses_a_checkout_a_foreign_label_moved_and_releases() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, base) = repo(dir.path(), "core", true);
    let (docs, docs_checkout, _) = repo(dir.path(), "docs", false);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(
        &dir.path().join("trees"),
        &[(core, core_checkout), (docs, docs_checkout)],
    ))
    .expect("the config validates");

    let (run, stopped) = (RunId::new(), StepId::new());
    let prepared = isolator
        .prepare(
            run,
            stopped,
            &[core, docs],
            Isolation::SharedSerialized,
            None,
        )
        .await
        .expect("the step prepares");
    let stopped_rows = rows(&prepared);
    isolator.release(run).await.expect("release answers");

    let other = StepId::new();
    let walked = isolator
        .prepare(
            RunId::new(),
            other,
            &[core],
            Isolation::SharedSerialized,
            None,
        )
        .await
        .expect("another step prepares the free checkout");
    let tip = commit_file(&core_path, "g", "theirs\n", "another step's commit");
    isolator
        .capture(other, &rows(&walked))
        .await
        .expect("the other step captures and labels its tip");
    assert_eq!(
        crate::isolate::git::branch_target(&core_path, &format!("htui/{other}"))
            .expect("the ref store reads"),
        Some(tip.clone())
    );

    let err = isolator
        .reacquire(run, stopped, &stopped_rows)
        .await
        .expect_err("a checkout another step moved is refused");
    let expected = moved_while_stopped(&core_path, &tip, &base);
    assert!(
        matches!(&err, crate::isolate::IsolateError::Refused(reason) if *reason == expected),
        "{err}"
    );
    assert_eq!(
        expected,
        format!(
            "moved_while_stopped: {} at {tip}, base_ref {base}",
            core_path.display()
        )
    );
    assert_free(&isolator, core, "core after the refusal").await;
    assert_free(&isolator, docs, "docs after the refusal").await;
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        tip,
        "the other step's work is not reset"
    );
}

/// MOD-125 M3 F1 (review M2): a `worktree` step of another run on the same repository,
/// prepared while the stopped step's checkout sits above its base, branches `htui/<W>` off
/// that `HEAD`. Committing nothing, it keeps the branch after its tree is removed at capture.
/// The branch only marks where `W` started, which is the stopped step's own work: the
/// stopped step is reacquired, its guard held and its `HEAD` left where it was.
#[tokio::test]
async fn reacquire_admits_a_worktree_step_s_unmoved_branch_point_on_the_range() {
    let Some(_git) = crate::skip_without_git!() else {
        return;
    };
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let (run, stopped) = (RunId::new(), StepId::new());
    let prepared = isolator
        .prepare(run, stopped, &[core], Isolation::SharedSerialized, None)
        .await
        .expect("the step prepares");
    let stopped_rows = rows(&prepared);
    let own = commit_file(&core_path, "g", "mine\n", "the stopped step's commit");
    isolator.release(run).await.expect("release answers");

    let worktree_step = StepId::new();
    let branched = isolator
        .prepare(
            RunId::new(),
            worktree_step,
            &[core],
            Isolation::Worktree,
            None,
        )
        .await
        .expect("another run's worktree step prepares");
    assert_eq!(branched.trees[0].before_hash, own, "it branched off HEAD");
    let commits = isolator
        .capture(worktree_step, &rows(&branched))
        .await
        .expect("the worktree step captures with no commit");
    assert!(commits.iter().all(|commit| commit.after_hash.is_none()));
    assert_eq!(
        crate::isolate::git::branch_target(&core_path, &format!("htui/{worktree_step}"))
            .expect("the ref store reads"),
        Some(own.clone()),
        "the premise: its branch point stays on base..HEAD"
    );

    isolator
        .reacquire(run, stopped, &stopped_rows)
        .await
        .expect("a branch point is not a walk of the checkout");
    assert_held(&isolator, core, "after reacquire").await;
    assert_eq!(
        crate::isolate::git::head(&core_path).expect("the checkout has a HEAD"),
        own,
        "never reset"
    );
}

/// D5a: a `HEAD` that no longer descends from the step's base (another walk reset the
/// checkout under it) is refused and released.
#[tokio::test]
async fn reacquire_refuses_a_head_off_the_base_and_releases() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, first) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let base = commit_file(&core_path, "g", "second\n", "two");
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let (run, step) = (RunId::new(), StepId::new());
    let prepared = isolator
        .prepare(run, step, &[core], Isolation::SharedSerialized, None)
        .await
        .expect("the step prepares");
    assert_eq!(prepared.trees[0].before_hash, base);
    let rows = rows(&prepared);
    isolator.release(run).await.expect("release answers");
    {
        let repository = gix::open(&core_path).expect("the repository opens");
        let branch = repository
            .head_name()
            .expect("HEAD reads")
            .expect("HEAD names a branch");
        let target = gix::ObjectId::from_hex(first.as_bytes()).expect("a hash");
        repository
            .reference(
                branch,
                target,
                gix::refs::transaction::PreviousValue::Any,
                "test: moved back",
            )
            .expect("the branch moves back");
    }

    let err = isolator
        .reacquire(run, step, &rows)
        .await
        .expect_err("a HEAD below the base is refused");
    let expected = moved_while_stopped(&core_path, &first, &base);
    assert!(
        matches!(&err, crate::isolate::IsolateError::Refused(reason) if *reason == expected),
        "{err}"
    );
    assert_free(&isolator, core, "after the refusal").await;
}

/// D5a: only `shared_serialized` holds a guard, so `local`, `worktree` and `copy` rows answer
/// `Ok` and take none — a moved `local` checkout included, and a `worktree`/`copy` path is
/// never read.
#[tokio::test]
async fn reacquire_of_local_worktree_and_copy_rows_takes_no_guard() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    let (core, core_checkout, _) = repo(dir.path(), "core", true);
    let core_path = core_checkout.local_path.clone();
    let isolator = GixIsolator::new(config(&dir.path().join("trees"), &[(core, core_checkout)]))
        .expect("the config validates");

    let (run, step) = (RunId::new(), StepId::new());
    let prepared = isolator
        .prepare(run, step, &[core], Isolation::Local, None)
        .await
        .expect("the local step prepares");
    commit_file(&core_path, "g", "moved\n", "the local checkout moved");
    let mut trees = rows(&prepared);
    trees.extend([Isolation::Worktree, Isolation::Copy].map(|mode| {
        RunStepTree {
            run_step_id: step,
            repo_id: RepoId::new(),
            mode,
            path: dir
                .path()
                .join("vanished")
                .join(format!("{mode:?}"))
                .to_string_lossy()
                .into_owned(),
            base_ref: "0".repeat(40),
            dirty: false,
            files_changed: None,
        }
    }));

    isolator
        .reacquire(run, step, &trees)
        .await
        .expect("no guarded row, nothing to refuse");
    assert_free(&isolator, core, "after reacquire").await;
}
