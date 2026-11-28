//! Premerge of a run's parts and the check that every part reached the integrate tree.

use super::*;

impl GixIsolator {
    /// MOD-139 M3 D2, D3: one repository's pre-merge, every part in plan order (blueprint §1.3).
    /// Under `copy` every committed part's range is copied in first, conflicted and not-attempted
    /// parts included (D2); then each part is `NoCommits`, `NotAttempted` once the repository
    /// stopped, or [`premerge_part`](Self::premerge_part)'s answer.
    pub(super) async fn premerge_repo(
        &self,
        git: &Cli,
        tree: &RunStepTree,
        parts: &[PartTip],
    ) -> Result<RepoPremerge, IsolateError> {
        let name = self.checkout_of(tree)?.name.clone();
        if tree.mode == Isolation::Copy {
            self.copy_part_ranges(tree, parts).await?;
        }
        let mut stopped = false;
        let mut entries = Vec::with_capacity(parts.len());
        for part in parts {
            let tip = committed_tip(part, tree.repo_id).map(|(_, tip)| tip);
            let merge = match &tip {
                None => PartMerge::NoCommits,
                Some(_) if stopped => PartMerge::NotAttempted,
                Some(tip) => {
                    let merge = self.premerge_part(git, tree, part.step, tip).await?;
                    stopped = matches!(merge, PartMerge::Conflicted { .. });
                    merge
                }
            };
            entries.push(PartPremerge {
                step: part.step,
                key: part.key.clone(),
                tip,
                merge,
            });
        }
        let path = self.premerge_path(tree)?;
        let head = blocking(move || git::head(&path)).await?;
        Ok(RepoPremerge {
            repo_id: tree.repo_id,
            name,
            head,
            parts: entries,
        })
    }

    /// MOD-139 M3 D2: under `copy` a part's commits live in its own copy's object database and the
    /// primary has no label for them, so every committed part's `before..tip` is copied into the
    /// integrate copy (objects only, `reconcile_isolated`'s precedent) and labelled
    /// `htui/<part>` there; a label already at the tip is tolerated (a retry of this verb).
    pub(super) async fn copy_part_ranges(
        &self,
        tree: &RunStepTree,
        parts: &[PartTip],
    ) -> Result<(), IsolateError> {
        let to = PathBuf::from(&tree.path);
        if !to.join(".git").is_dir() {
            return Err(IsolateError::Refused(copy_tree_vanished(&to)));
        }
        for part in parts {
            let Some((commit, tip)) = committed_tip(part, tree.repo_id) else {
                continue;
            };
            let from = part
                .trees
                .iter()
                .find(|row| row.repo_id == tree.repo_id && row.mode == Isolation::Copy)
                .map(|row| PathBuf::from(&row.path))
                .ok_or_else(|| {
                    IsolateError::Refused(no_part_copy(part.step, &self.checkout_name(tree)))
                })?;
            if !from.join(".git").is_dir() {
                return Err(IsolateError::Refused(copy_tree_vanished(&from)));
            }
            let (to, base) = (to.clone(), commit.before_hash.clone());
            let (copy_to, copy_tip) = (to.clone(), tip.clone());
            git::with_retry("copy objects", move || {
                let (from, to, base, tip) = (
                    from.clone(),
                    copy_to.clone(),
                    base.clone(),
                    copy_tip.clone(),
                );
                async move { blocking(move || git::copy_range(&from, &to, &base, &tip)).await }
            })
            .await?;
            let name = format!("htui/{}", part.step);
            git::with_retry("create branch", move || {
                let (to, name, tip) = (to.clone(), name.clone(), tip.clone());
                async move { blocking(move || git::create_branch(&to, &name, &tip)).await }
            })
            .await?;
        }
        Ok(())
    }

    /// The checkout's name for a refusal, or the repo id when the box has no checkout of it.
    pub(super) fn checkout_name(&self, tree: &RunStepTree) -> String {
        self.checkout_of(tree).map_or_else(
            |_| tree.repo_id.to_string(),
            |checkout| checkout.name.clone(),
        )
    }

    /// MOD-139 M3 D3: where integrate's pre-merge works: the checkout for the in-place modes, the
    /// tree itself for `worktree` and `copy`.
    pub(super) fn premerge_path(&self, tree: &RunStepTree) -> Result<PathBuf, IsolateError> {
        Ok(match tree.mode {
            Isolation::Local | Isolation::SharedSerialized => {
                self.checkout_of(tree)?.local_path.clone()
            }
            Isolation::Worktree | Isolation::Copy => PathBuf::from(&tree.path),
        })
    }

    /// MOD-139 M3 D3: one part in one repository. `Contained` when `tip` is already an ancestor of
    /// the tree's `HEAD`, read now; otherwise `merge --no-ff` onto that `HEAD` under D39's retry.
    /// In-place trees hold the repository's admin lock from the `HEAD` read through the merge's
    /// post-condition, as `reconcile_isolated` does (D70, D136): another run's reconcile into the
    /// same checkout would otherwise move `HEAD` under the two-parent check.
    pub(super) async fn premerge_part(
        &self,
        git: &Cli,
        tree: &RunStepTree,
        part: StepId,
        tip: &str,
    ) -> Result<PartMerge, IsolateError> {
        let in_place = matches!(tree.mode, Isolation::Local | Isolation::SharedSerialized);
        let _admin = if in_place {
            Some(self.admin_guard(tree.repo_id).await)
        } else {
            None
        };
        #[cfg(test)]
        {
            if in_place {
                self.probe_reconcile_admin(tree.repo_id);
            }
        }
        let path = self.premerge_path(tree)?;
        let read = path.clone();
        let head = blocking(move || git::head(&read)).await?;
        let (read, ancestor, at) = (path.clone(), tip.to_owned(), head.clone());
        if blocking(move || git::is_ancestor(&read, &ancestor, &at)).await? {
            return Ok(PartMerge::Contained);
        }
        let message = git::premerge_message(part);
        let attempt =
            git::with_retry("merge", || git.merge_no_ff_as(&path, &message, &head, tip)).await?;
        #[cfg(test)]
        {
            if in_place {
                self.probe_reconcile_admin(tree.repo_id);
            }
        }
        Ok(match attempt {
            MergeAttempt::Merged(merged) => PartMerge::Merged {
                commit: merged.commit,
            },
            MergeAttempt::Conflicted(paths) => PartMerge::Conflicted { paths },
        })
    }

    /// MOD-139 M3 D6 (blueprint §1.10): the parts integrate's capture row `head` does not hold,
    /// added to `failing`. The descendant is `after_hash`, else `before_hash`; a part with a
    /// commit in that repository fails when its tip is not an ancestor of it, or when its own
    /// changed paths miss `<part before>..<descendant>`'s (Confirm 2(a), P-5). An empty own list
    /// or a list cut at [`git::DIFF_CAP`] exempts the path half only (P-6).
    pub(super) async fn unmerged_in(
        &self,
        git: &Cli,
        trees: &[RunStepTree],
        head: &RunStepCommit,
        parts: &[PartTip],
        failing: &mut BTreeSet<StepId>,
    ) -> Result<(), IsolateError> {
        let descendant = head
            .after_hash
            .clone()
            .unwrap_or_else(|| head.before_hash.clone());
        let repo = self.repo_holding(trees, head.repo_id, &descendant).await?;
        for part in parts {
            let Some((commit, tip)) = committed_tip(part, head.repo_id) else {
                continue;
            };
            let (read, ancestor, at) = (repo.clone(), tip.clone(), descendant.clone());
            if !blocking(move || git::is_ancestor(&read, &ancestor, &at)).await? {
                failing.insert(part.step);
                continue;
            }
            let own = git.name_only(&repo, &commit.before_hash, &tip).await?;
            if own.paths.is_empty() || own.truncated {
                continue;
            }
            let merged = git
                .name_only(&repo, &commit.before_hash, &descendant)
                .await?;
            if merged.truncated {
                continue;
            }
            let merged: BTreeSet<&str> = merged.paths.iter().map(String::as_str).collect();
            if !own.paths.iter().any(|path| merged.contains(path.as_str())) {
                failing.insert(part.step);
            }
        }
        Ok(())
    }

    /// D74 (blueprint A-3), factored out of [`range_of`](Self::range_of) for MOD-139 M3 D6: the
    /// repository that holds `commit` for `repo` — the `copy` tree of the rows when its own object
    /// database holds it, else the checkout. A `worktree` path is never opened, so a tree capture
    /// removed (D27) is never read.
    pub(super) async fn repo_holding(
        &self,
        trees: &[RunStepTree],
        repo: RepoId,
        commit: &str,
    ) -> Result<PathBuf, IsolateError> {
        let checkout = self
            .config
            .repos
            .get(&repo)
            .ok_or_else(|| IsolateError::Refused(no_checkout_for_repo()))?;
        if let Some(tree) = trees
            .iter()
            .find(|tree| tree.repo_id == repo && tree.mode == Isolation::Copy)
        {
            let copy = PathBuf::from(&tree.path);
            // A copy that is gone, or does not hold the commit, falls back to the checkout; a
            // commit neither holds is the caller's `git` refusal.
            let (probe, hex) = (copy.clone(), commit.to_owned());
            if blocking(move || git::has_commit(&probe, &hex))
                .await
                .unwrap_or(false)
            {
                return Ok(copy);
            }
        }
        Ok(checkout.local_path.clone())
    }

    /// Where `htui/<step>` points in `checkout`, or `None` when the step never labelled it.
    pub(super) async fn label_of(
        &self,
        checkout: &RepoCheckout,
        step: StepId,
    ) -> Result<Option<String>, IsolateError> {
        let path = checkout.local_path.clone();
        let name = format!("htui/{step}");
        blocking(move || git::branch_target(&path, &name)).await
    }
}
