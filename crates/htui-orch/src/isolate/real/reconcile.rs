//! Reconcile of a winning step into the primary checkout or the run branch.

use super::*;

impl GixIsolator {
    /// `reconcile` for a tree that is *not* the checkout: D25's `--no-ff` merge of the winner into
    /// the primary tree.
    ///
    /// The winner's tip is read from the branch for a `worktree` (the tree itself may be gone —
    /// D27 removed it, or milestone 5 will) and from the copy's own `HEAD` for a `copy`, whose
    /// label never moved past the base (blueprint A-2).
    ///
    /// Three refusals stand between the tip and the merge: no usable `git`, a dirty primary
    /// (ANA-2 `:978-979`), and a primary that moved off the base's line. The landed merge (below)
    /// is looked for before the dirty check (MOD-138 M3 R1), since answering it writes nothing. A primary that moved
    /// *ahead* — the base is an ancestor of `HEAD`, as when another run on disjoint paths merged
    /// first (plan D136, rule P) — is merged into on top of its `HEAD`; a real conflict is
    /// [`git::merge_conflict`]'s refusal like any other. Before that, blueprint H-3's crash
    /// between the merge and `record_commits` is looked for: a merge on `HEAD`'s first-parent
    /// history back to the base whose second parent is the tip is this step's, even under a later
    /// run's merge, and the answer is that commit rather than a second merge. Everything from the
    /// clean check to the merge's post-condition runs under the repository's admin lock (D70), so
    /// two runs of one process reconciling one repository take turns.
    pub(super) async fn reconcile_isolated(
        &self,
        step: StepId,
        tree: &RunStepTree,
        checkout: &RepoCheckout,
    ) -> Result<Option<String>, IsolateError> {
        let local = checkout.local_path.clone();
        let Some(after) = isolated_tip(step, tree, &local).await? else {
            return Ok(None);
        };

        let git = self.cli()?.clone();
        // D136 under D70's lock: from the clean check and the `HEAD` read through the merge's
        // post-condition, so another run of this process cannot merge in between and leave this
        // merge on top of one the post-condition does not expect. Nothing below takes the lock
        // again — `tokio`'s mutex is not reentrant. Another *process* is not held off; its merge
        // in between fails the post-condition, the run parks, and the next reconcile finds the
        // landed merge through `merge_of`.
        let _admin = self.admin_guard(tree.repo_id).await;
        #[cfg(test)]
        self.probe_reconcile_admin(tree.repo_id);
        let read = local.clone();
        let head = blocking(move || git::head(&read)).await?;
        // D136: the merge this step would make may be `HEAD`, or lie under a later run's.
        // MOD-138 M3 R1 (review finding 4): looked for before the clean check, so the idempotent
        // re-land of a landed winner (`recover::frontiers`' A8 rule, beside a `pending`, unstarted
        // successor) answers its merge over a dirty primary and writes nothing, rather than
        // parking the run on `dirty_primary_tree`.
        if head != tree.base_ref {
            let (read, at, base, tip) = (
                local.clone(),
                head.clone(),
                tree.base_ref.clone(),
                after.clone(),
            );
            if let Some(merge) = blocking(move || git::merge_of(&read, &at, &base, &tip)).await? {
                return Ok(Some(merge));
            }
        }
        let read = local.clone();
        if blocking(move || git::is_dirty(&read)).await? {
            return Err(IsolateError::Refused(dirty_primary_tree()));
        }
        if head != tree.base_ref {
            let (read, at, base) = (local.clone(), head.clone(), tree.base_ref.clone());
            if !blocking(move || git::is_ancestor(&read, &base, &at)).await? {
                return Err(IsolateError::Refused(primary_moved(&head)));
            }
            // `HEAD` already holds `after` with no merge naming it (the branch was fast-forwarded
            // onto the step): `merge --no-ff` would make no commit, so this is refused as before.
            let (read, at, tip) = (local.clone(), head.clone(), after.clone());
            if blocking(move || git::is_ancestor(&read, &tip, &at)).await? {
                return Err(IsolateError::Refused(primary_moved(&head)));
            }
        }

        if tree.mode == Isolation::Copy {
            // OQ-5: a copy has its own object database, so `<after>` does not resolve in the
            // primary until the range has been written there.
            let (from, to) = (PathBuf::from(&tree.path), local.clone());
            let (base, tip) = (tree.base_ref.clone(), after.clone());
            git::with_retry("copy objects", move || {
                let (from, to, base, tip) = (from.clone(), to.clone(), base.clone(), tip.clone());
                async move { blocking(move || git::copy_range(&from, &to, &base, &tip)).await }
            })
            .await?;
        }

        // D136: onto `HEAD`, which is the base itself or a descendant of it.
        let merged =
            git::with_retry("merge", || git.merge_no_ff(&local, step, &head, &after)).await?;
        #[cfg(test)]
        self.probe_reconcile_admin(tree.repo_id);
        Ok(Some(merged.commit))
    }

    /// MOD-133 M3 D3: `reconcile` of a `worktree` or `copy` tree onto `branch`, the run branch of
    /// its repo, in the run's detached landing tree; the primary's `HEAD`, index and files are
    /// never touched. Everything from the branch read to the ref move runs under the repository's
    /// admin lock (D70), which nothing below takes again (the `tokio` mutex is not reentrant):
    ///
    /// 1. the branch's tip, or `no_run_branch`; a branch checked out in the checkout or any of
    ///    its linked worktrees is refused `run_branch_checked_out` (probe C12);
    /// 2. D136: a merge of the step on the branch's first-parent line back to the base is
    ///    answered as it is (refs and objects are shared with the landing tree);
    /// 3. the landing tree `<scratch root>/<run>/landing/<repo name>`, found or (re-)added detached
    ///    at the tip;
    /// 4. a landing tree off the tip (an orphan merge a crash left before the ref move), mid-merge
    ///    (`MERGE_HEAD`, a `git merge` killed with a conflicted index) or dirty has any merge
    ///    aborted and is reset to the tip: a scratch tree, nothing to lose;
    /// 5. a reset that fails, or leaves the tree dirty, is refused `dirty_landing_tree`;
    /// 6. a branch off the base's line, or already holding the step with no merge naming it, is
    ///    refused `run_branch_moved`;
    /// 7. under `copy` the step's range is written into the checkout's object database first;
    /// 8. `merge --no-ff` onto the tip in the landing tree ([`Cli::merge_no_ff`]: hooks, abort and
    ///    `merge_conflict` unchanged);
    /// 9. `run_branch_checked_out` is asked again, then the branch moves from the tip to the
    ///    merge by compare-and-swap ([`git::move_branch`]): a branch moved by anyone else in
    ///    between fails the run's landing as a `Git` error, and the next attempt resyncs the
    ///    landing tree (step 4) and merges again.
    pub(super) async fn reconcile_onto_branch(
        &self,
        step: StepId,
        tree: &RunStepTree,
        checkout: &RepoCheckout,
        run: RunId,
        branch: &str,
    ) -> Result<Option<String>, IsolateError> {
        let local = checkout.local_path.clone();
        let Some(after) = isolated_tip(step, tree, &local).await? else {
            return Ok(None);
        };
        let git = self.cli()?.clone();
        let _admin = self.admin_guard(tree.repo_id).await;
        #[cfg(test)]
        self.probe_reconcile_admin(tree.repo_id);

        let (read, name) = (local.clone(), branch.to_owned());
        let Some(tip) = blocking(move || git::branch_target(&read, &name)).await? else {
            return Err(IsolateError::Refused(no_run_branch(branch)));
        };
        refuse_checked_out(&local, branch).await?;
        if tip != tree.base_ref {
            let (read, at, base, merged) = (
                local.clone(),
                tip.clone(),
                tree.base_ref.clone(),
                after.clone(),
            );
            if let Some(merge) = blocking(move || git::merge_of(&read, &at, &base, &merged)).await?
            {
                return Ok(Some(merge));
            }
        }

        let landing = self
            .config
            .scratch_root
            .join(run.to_string())
            .join("landing")
            .join(&checkout.name);
        self.landing_tree_at(&git, &local, &landing, run, &tip)
            .await?;
        let (read, at) = (landing.clone(), tip.clone());
        let stale = blocking(move || {
            Ok(git::head(&read)? != at || git::merge_in_progress(&read)? || git::is_dirty(&read)?)
        })
        .await?;
        if stale {
            let reset = async {
                git::with_retry("merge --abort", || git.abort_merge(&landing)).await?;
                git::with_retry("reset --hard", || git.reset_hard(&landing, &tip)).await
            };
            if let Err(err) = reset.await {
                tracing::warn!(landing = %landing.display(), %err, "the landing tree could not be reset to its run branch");
                return Err(IsolateError::Refused(dirty_landing_tree(&landing)));
            }
            let read = landing.clone();
            if blocking(move || git::is_dirty(&read)).await? {
                return Err(IsolateError::Refused(dirty_landing_tree(&landing)));
            }
        }
        if tip != tree.base_ref {
            let (read, base, at) = (local.clone(), tree.base_ref.clone(), tip.clone());
            if !blocking(move || git::is_ancestor(&read, &base, &at)).await? {
                return Err(IsolateError::Refused(run_branch_moved(branch, &tip)));
            }
            let (read, merged, at) = (local.clone(), after.clone(), tip.clone());
            if blocking(move || git::is_ancestor(&read, &merged, &at)).await? {
                return Err(IsolateError::Refused(run_branch_moved(branch, &tip)));
            }
        }

        if tree.mode == Isolation::Copy {
            // OQ-5: the copy's own object database holds the range; the landing tree shares the
            // checkout's.
            let (from, to) = (PathBuf::from(&tree.path), local.clone());
            let (base, copied) = (tree.base_ref.clone(), after.clone());
            git::with_retry("copy objects", move || {
                let (from, to, base, copied) =
                    (from.clone(), to.clone(), base.clone(), copied.clone());
                async move { blocking(move || git::copy_range(&from, &to, &base, &copied)).await }
            })
            .await?;
        }

        let merged =
            git::with_retry("merge", || git.merge_no_ff(&landing, step, &tip, &after)).await?;
        refuse_checked_out(&local, branch).await?;
        let (at, name, from, to) = (
            local.clone(),
            branch.to_owned(),
            tip.clone(),
            merged.commit.clone(),
        );
        git::with_retry("move branch", move || {
            let (at, name, from, to) = (at.clone(), name.clone(), from.clone(), to.clone());
            async move { blocking(move || git::move_branch(&at, &name, &from, &to)).await }
        })
        .await?;
        #[cfg(test)]
        self.probe_reconcile_admin(tree.repo_id);
        Ok(Some(merged.commit))
    }

    /// MOD-133 M3 D3 step 3: the run's landing tree at `path`, detached at `tip` when it is made.
    /// A tree `git` lists and whose `HEAD` reads is reused as it is (step 4 resyncs it); anything
    /// else at `path` is removed (`worktree remove` tolerates a tree that is not there) and the
    /// tree added again. The caller holds the repository's admin lock.
    pub(super) async fn landing_tree_at(
        &self,
        git: &Cli,
        local: &Path,
        path: &Path,
        run: RunId,
        tip: &str,
    ) -> Result<(), IsolateError> {
        let (main, tree) = (local.to_path_buf(), path.to_path_buf());
        let listed = blocking(move || git::worktree_by_path(&main, &tree))
            .await?
            .is_some();
        if listed && path.join(".git").exists() {
            let read = path.to_path_buf();
            if blocking(move || git::head(&read)).await.is_ok() {
                return Ok(());
            }
        }
        git::with_retry("worktree remove", || git.remove_worktree(local, path)).await?;
        remove_directory(path).await?;
        if let Some(parent) = path.parent() {
            create_directory(parent).await?;
        }
        git::with_retry("worktree add", || {
            git.add_detached_worktree(local, path, run, tip)
        })
        .await
    }

    /// MOD-133 M3 D1: one repository's run branch made sure of, under its admin lock (see
    /// [`Isolator::run_branches`]); answers its tip.
    pub(super) async fn ensure_run_branch(
        &self,
        repo: RepoId,
        checkout: &RepoCheckout,
        branch: &str,
    ) -> Result<String, IsolateError> {
        let _admin = self.admin_guard(repo).await;
        let local = checkout.local_path.clone();
        refuse_checked_out(&local, branch).await?;
        let head = self.head_of(checkout).await?;
        let (read, name) = (local.clone(), branch.to_owned());
        let found = blocking(move || git::branch_target(&read, &name)).await?;
        let tip = match found {
            Some(tip) => tip,
            None => {
                let (at, name, target) = (local.clone(), branch.to_owned(), head.clone());
                let created = git::with_retry("create branch", move || {
                    let (at, name, target) = (at.clone(), name.clone(), target.clone());
                    async move { blocking(move || git::create_branch(&at, &name, &target)).await }
                })
                .await;
                match created {
                    Ok(()) => return Ok(head),
                    // Another process created it first: its branch stands, and is read again.
                    Err(err) => {
                        let (read, name) = (local.clone(), branch.to_owned());
                        blocking(move || git::branch_target(&read, &name))
                            .await?
                            .ok_or(err)?
                    }
                }
            }
        };
        if tip == head {
            return Ok(tip);
        }
        let (read, from, to) = (local.clone(), tip.clone(), head.clone());
        if !blocking(move || git::is_ancestor(&read, &from, &to)).await? {
            // Diverged (or ahead of `HEAD`): kept, so a re-run continues the same pull request.
            return Ok(tip);
        }
        let (at, name, from, to) = (local, branch.to_owned(), tip, head.clone());
        git::with_retry("move branch", move || {
            let (at, name, from, to) = (at.clone(), name.clone(), from.clone(), to.clone());
            async move { blocking(move || git::move_branch(&at, &name, &from, &to)).await }
        })
        .await?;
        Ok(head)
    }

    /// `reconcile` for a tree that is the checkout itself: nothing to merge, because the step
    /// committed into the primary tree as it went.
    ///
    /// For a fan-out winner under `shared_serialized` (D56) the checkout is wherever the *last*
    /// sibling left it, so the checked-out branch is moved to the winner's label — or to the base,
    /// for a winner that committed nothing — with `reset --hard`. That move is taken only when it
    /// destroys nothing: the checkout is clean, and its `HEAD` is the group base or a sibling's
    /// label. With no siblings (`fan_out = 1`) the M3 rule stands unchanged. Clean includes plan
    /// D121's half (D137): an untracked file at a path the target tracks refuses
    /// `dirty_tree_not_reset`.
    pub(super) async fn reconcile_in_place(
        &self,
        step: StepId,
        tree: &RunStepTree,
        checkout: &RepoCheckout,
        siblings: &[StepId],
    ) -> Result<Option<String>, IsolateError> {
        let head = self.head_of(checkout).await?;
        if tree.mode == Isolation::Local {
            return Ok((head != tree.base_ref).then_some(head));
        }

        // `shared_serialized`: the label D26 wrote at capture is what says the checkout is still
        // where this step left it.
        let label = self.label_of(checkout, step).await?;
        let target = label.clone().unwrap_or_else(|| tree.base_ref.clone());
        if head == target {
            return Ok((head != tree.base_ref).then_some(head));
        }
        if siblings.is_empty() {
            // M3: anything else moved it, and a `fan_out = 1` step has no sibling whose work the
            // checkout could be holding.
            return Err(IsolateError::Refused(primary_moved(&head)));
        }

        let read = checkout.local_path.clone();
        if blocking(move || git::is_dirty(&read)).await? {
            return Err(IsolateError::Refused(dirty_primary_tree()));
        }
        let mut left_by_us = head == tree.base_ref;
        for sibling in siblings {
            if left_by_us {
                break;
            }
            left_by_us = self.label_of(checkout, *sibling).await?.as_deref() == Some(&*head);
        }
        if !left_by_us {
            return Err(IsolateError::Refused(primary_moved(&head)));
        }
        // D137: `is_dirty` above leaves untracked files out; the reset would not.
        self.refuse_untracked_under(&checkout.local_path, &target)
            .await?;
        let git = self.cli()?.clone();
        let local = checkout.local_path.clone();
        git::with_retry("reset --hard", || git.reset_hard(&local, &target)).await?;
        Ok(label.filter(|label| *label != tree.base_ref))
    }
}
