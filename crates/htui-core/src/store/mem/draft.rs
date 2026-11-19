//! `impl DraftStore for MemStore` (MOD-112 M5, plan D4-D8): each method one `read` or `write`
//! closure over [`State`], with `PgStore`'s check order and refusal texts. A child module of
//! `mem.rs`, so it reaches `State`'s private `step_scope`, `mint`, `close_out` and `upsert_link`.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};

use super::{MemStore, State, require_author};
use crate::model::item_spec::parse_title;
use crate::model::{
    AcceptDraft, AcceptedDraft, CloseOutAccept, CloseOutFollowUps, CloseOutWritten, DRAFTS_PER_RUN,
    Draft, DraftId, DraftStatus, Item, ItemId, LinkKind, NewDocument, NewDraft, NewItem, RunId,
    RunStepCommit, Scope, UserId, WaitingDraft,
};
use crate::store::draft::draft_reason_refusal;
use crate::store::error::{Result, StoreError};
use crate::store::{
    DraftStore, StepFence, already_exists, draft_body_refusal, draft_cap_reached, draft_decided,
    draft_needs_an_item_run, draft_title_refusal, follow_up_has_no_kind, follow_up_of_another_item,
    item_kind_not_in_project,
};

impl DraftStore for MemStore {
    async fn propose_draft(&self, fence: StepFence, new: NewDraft) -> Result<Draft> {
        let now = self.now();
        self.write(|state| state.propose_draft(fence, new, now))
    }

    async fn run_drafts(&self, run: RunId) -> Result<Vec<Draft>> {
        Ok(self.read(|state| {
            let mut rows: Vec<Draft> = state
                .drafts
                .iter()
                .filter(|row| row.run_id == run)
                .cloned()
                .collect();
            rows.sort_by_key(|row| row.number);
            rows
        }))
    }

    async fn draft(&self, id: DraftId) -> Result<Option<Draft>> {
        Ok(self.read(|state| state.drafts.iter().find(|row| row.id == id).cloned()))
    }

    async fn draft_of_item(&self, item: ItemId) -> Result<Option<Draft>> {
        Ok(self.read(|state| {
            state
                .drafts
                .iter()
                .find(|row| row.item_id == Some(item))
                .cloned()
        }))
    }

    async fn pending_drafts(&self, scope: &Scope) -> Result<Vec<WaitingDraft>> {
        Ok(self.read(|state| state.pending_drafts(scope)))
    }

    async fn accept_draft(&self, accept: AcceptDraft) -> Result<AcceptedDraft> {
        let now = self.now();
        self.write(|state| state.accept_draft(accept, now))
    }

    async fn reject_draft(&self, id: DraftId, by: UserId, reason: Option<String>) -> Result<Draft> {
        let now = self.now();
        self.write(|state| state.reject_draft(id, by, reason, now))
    }

    async fn close_out_with_follow_ups(
        &self,
        item: ItemId,
        accept: &CloseOutAccept,
        follow_ups: &CloseOutFollowUps,
        summary: NewDocument,
        commits: &[RunStepCommit],
    ) -> Result<CloseOutWritten> {
        let now = self.now();
        self.write(|state| {
            state.close_out_with_follow_ups(item, accept, follow_ups, summary, commits, now)
        })
    }
}

impl State {
    /// Plan D5, in its order: the step and fence, the run's item, the kind's project, the text,
    /// the cap. Every refusal is decided before the push.
    fn propose_draft(
        &mut self,
        fence: StepFence,
        new: NewDraft,
        now: DateTime<Utc>,
    ) -> Result<Draft> {
        let (run, item, _) = self.step_scope(new.step, fence)?;
        if item.is_none() {
            return Err(StoreError::Constraint(draft_needs_an_item_run()));
        }
        if self
            .kinds
            .get(&new.kind_id)
            .is_none_or(|kind| kind.project_id != new.project_id)
        {
            return Err(StoreError::Constraint(item_kind_not_in_project(
                new.kind_id,
                new.project_id,
            )));
        }
        if let Some(refusal) = draft_title_refusal(&new.title) {
            return Err(StoreError::Constraint(refusal));
        }
        let title = parse_title(&new.title).map_err(|e| StoreError::Constraint(e.to_string()))?;
        if let Some(refusal) = draft_body_refusal(&new.body) {
            return Err(StoreError::Constraint(refusal));
        }
        if self.drafts.iter().filter(|row| row.run_id == run).count() >= DRAFTS_PER_RUN {
            return Err(StoreError::Constraint(draft_cap_reached()));
        }
        if self.drafts.iter().any(|row| row.id == new.id) {
            return Err(StoreError::Constraint(already_exists("item_draft", new.id)));
        }
        self.draft_numbers += 1;
        let draft = Draft {
            id: new.id,
            number: self.draft_numbers,
            project_id: new.project_id,
            kind_id: Some(new.kind_id),
            title,
            body: new.body,
            run_id: run,
            step_id: Some(new.step),
            status: DraftStatus::Pending,
            item_id: None,
            decided_by: None,
            decided_at: None,
            reason: None,
            created_at: now,
        };
        self.drafts.push(draft.clone());
        Ok(draft)
    }

    /// The index of the pending draft `id`: `NotFound item_draft`, then `draft_decided`.
    fn pending_draft(&self, id: DraftId) -> Result<usize> {
        let at = self
            .drafts
            .iter()
            .position(|row| row.id == id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "item_draft",
                id: id.to_string(),
            })?;
        let draft = &self.drafts[at];
        if draft.status != DraftStatus::Pending {
            return Err(StoreError::Constraint(draft_decided(
                draft.reference(),
                draft.status,
            )));
        }
        Ok(at)
    }

    /// Plan D6: the pending check, the kind's project, the mint (which refuses before it writes),
    /// the mark and the `origin` link, under one lock.
    fn accept_draft(&mut self, accept: AcceptDraft, now: DateTime<Utc>) -> Result<AcceptedDraft> {
        let at = self.pending_draft(accept.draft)?;
        let new = accept.item;
        if let Some(kind) = self.kinds.get(&new.kind_id)
            && kind.project_id != new.project_id
        {
            return Err(StoreError::Constraint(item_kind_not_in_project(
                new.kind_id,
                new.project_id,
            )));
        }
        let decider = new.created_by;
        let item = self.mint(new, now)?;
        Ok(self.mark_accepted(at, item, decider, now))
    }

    /// The draft at `at` is `accepted` by `by` with the minted `item`, and `item --origin--> the
    /// proposing item` is linked as a person's link: the writes after the mint, shared by
    /// [`State::accept_draft`] and [`State::close_out_with_follow_ups`] so both write the same.
    fn mark_accepted(
        &mut self,
        at: usize,
        item: Item,
        by: UserId,
        now: DateTime<Utc>,
    ) -> AcceptedDraft {
        let proposing = self
            .runs
            .get(&self.drafts[at].run_id)
            .and_then(|run| run.item_id);
        let draft = &mut self.drafts[at];
        draft.status = DraftStatus::Accepted;
        draft.item_id = Some(item.id);
        draft.decided_by = Some(by);
        draft.decided_at = Some(now);
        let draft = draft.clone();
        let origin = proposing.map(|to| self.upsert_link(item.id, to, LinkKind::Origin, None, now));
        AcceptedDraft {
            item,
            draft,
            origin,
        }
    }

    /// MOD-135 M3 D4: every accepted draft is decided first (pending, proposed by a run of
    /// `item`, with a kind), then the inputs a mint would refuse (an item id repeated or taken, a
    /// nil decider), then [`State::close_out`] decides its own guards before its first write;
    /// only then does anything write: the close-out, and each draft's mint, mark and `origin`
    /// link, in draft-id order. `MemStore::write` has no undo, so nothing may refuse after the
    /// first write.
    fn close_out_with_follow_ups(
        &mut self,
        item: ItemId,
        accept: &CloseOutAccept,
        follow_ups: &CloseOutFollowUps,
        summary: NewDocument,
        commits: &[RunStepCommit],
        now: DateTime<Utc>,
    ) -> Result<CloseOutWritten> {
        let mut accepted = Vec::with_capacity(follow_ups.accepted.len());
        for (&draft, &id) in &follow_ups.accepted {
            let at = self.pending_draft(draft)?;
            let row = &self.drafts[at];
            if self.runs.get(&row.run_id).and_then(|run| run.item_id) != Some(item) {
                return Err(StoreError::Constraint(follow_up_of_another_item(
                    row.reference(),
                    item,
                )));
            }
            if row.kind_id.is_none() {
                return Err(StoreError::Constraint(follow_up_has_no_kind(
                    row.reference(),
                )));
            }
            accepted.push((at, id));
        }
        // D4's fact-check amendment: what `State::mint` would refuse on the caller's inputs, so
        // no mint below can refuse after the close-out wrote.
        let mut minted = BTreeSet::new();
        for &id in follow_ups.accepted.values() {
            if !minted.insert(id) || self.items.contains_key(&id) {
                return Err(StoreError::Constraint(already_exists("item", id)));
            }
        }
        if !accepted.is_empty() {
            require_author(follow_ups.decided_by, "item.created_by")?;
        }

        let summary = self.close_out(item, accept, summary, commits, now)?;
        let mut written = Vec::with_capacity(accepted.len());
        for (at, id) in accepted {
            let row = &self.drafts[at];
            let kind_id = row
                .kind_id
                .ok_or_else(|| StoreError::Constraint(follow_up_has_no_kind(row.reference())))?;
            let new = NewItem {
                id,
                project_id: row.project_id,
                kind_id,
                title: row.title.clone(),
                body: row.body.clone(),
                required_tags: Vec::new(),
                touched_paths: Vec::new(),
                priority: 0,
                step_graph_id: None,
                target_id: None,
                created_by: follow_ups.decided_by,
                box_id: follow_ups.box_id,
            };
            // Cannot refuse after the checks above: the kind exists (a kind delete sets the
            // draft's `kind_id` to none) and is the draft's project's (MOD-112 D5); the id is
            // fresh and the author is not nil. Still a `Result`, not an `expect`, as MOD-135 R1a
            // F5 keeps the close-out's lookups, so a moved guard refuses but never panics.
            let minted = self.mint(new, now)?;
            written.push(self.mark_accepted(at, minted, follow_ups.decided_by, now));
        }
        Ok(CloseOutWritten {
            summary,
            follow_ups: written,
        })
    }

    /// Plan D7: the pending check, then the reason (trimmed, blank as none, refused by
    /// [`draft_reason_refusal`]), then the mark.
    fn reject_draft(
        &mut self,
        id: DraftId,
        by: UserId,
        reason: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<Draft> {
        let at = self.pending_draft(id)?;
        let reason = reason
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned);
        if let Some(refusal) = reason.as_deref().and_then(draft_reason_refusal) {
            return Err(StoreError::Constraint(refusal));
        }
        self.require_user(by, "item_draft.decided_by")?;
        let draft = &mut self.drafts[at];
        draft.status = DraftStatus::Rejected;
        draft.decided_by = Some(by);
        draft.decided_at = Some(now);
        draft.reason = reason;
        Ok(draft.clone())
    }

    /// Plan D11: every pending draft with a step whose proposing item's project is in `scope`,
    /// joined to its run, item, step, target project and kind.
    fn pending_drafts(&self, scope: &Scope) -> Vec<WaitingDraft> {
        let mut rows: Vec<WaitingDraft> = self
            .drafts
            .iter()
            .filter(|draft| draft.status == DraftStatus::Pending)
            .filter_map(|draft| {
                let run = self.runs.get(&draft.run_id)?;
                let item = self.items.get(&run.item_id?)?;
                if !scope.contains(item.project_id) {
                    return None;
                }
                let step = self.steps.get(&draft.step_id?)?;
                let target = self.projects.get(&draft.project_id)?;
                // The Runs pane's rule, as `open_permissions` applies it.
                let step_fanned = self.steps.values().any(|sibling| {
                    sibling.run_id == step.run_id
                        && sibling.position == step.position
                        && sibling.attempt == step.attempt
                        && sibling.fanout_index != 0
                });
                Some(WaitingDraft {
                    item: item.id,
                    project: item.project_id,
                    item_key: item.key.clone(),
                    key_prefix: item.key_prefix.clone(),
                    key_number: item.key_number,
                    run_id: run.id,
                    run_queued_at: run.queued_at,
                    step_id: step.id,
                    step_position: step.position,
                    step_attempt: step.attempt,
                    step_fanout_index: step.fanout_index,
                    step_fanned,
                    phase_name: step.phase_name.clone(),
                    draft: draft.reference(),
                    target_slug: target.slug.clone(),
                    kind_prefix: draft
                        .kind_id
                        .and_then(|kind| self.kinds.get(&kind))
                        .map(|kind| kind.prefix.clone()),
                    title: draft.title.clone(),
                    created_at: draft.created_at,
                })
            })
            .collect();
        WaitingDraft::sort_canonical(&mut rows);
        rows
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;
    use crate::fixtures::ids;
    use crate::model::{NewRun, NewRunStep, RunMode, StepId, StepRole};
    use crate::store::WriteStore;

    /// Plan D8: a pending draft is not an item, so the scheduler's read never lists one.
    #[tokio::test]
    async fn ready_items_never_list_a_draft() {
        let store = MemStore::demo();
        let scope = Scope {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
        };
        let snapshot = store
            .read(|state| {
                state
                    .runs
                    .values()
                    .find_map(|run| run.graph_snapshot.clone())
            })
            .expect("the fixture's runs carry a snapshot");
        let run = WriteStore::create_run(
            &store,
            NewRun {
                id: RunId::new(),
                project_id: ids::PROJECT_HTUI,
                item_id: ids::HTUI_ANA_2,
                mode: RunMode::Manual,
                target_box_id: ids::BOX,
                executing_box_id: None,
                started_by: ids::USER,
                graph_snapshot: serde_json::from_value(snapshot).expect("a snapshot"),
                repo_scope: Vec::new(),
                queued_at: Utc::now(),
                batch_id: None,
                workspace_id: None,
                target: None,
                parent_run_id: None,
                parent_step_id: None,
            },
        )
        .await
        .expect("the run is created")
        .id;
        let step = WriteStore::create_step(
            &store,
            NewRunStep {
                id: StepId::new(),
                run_id: run,
                position: 0,
                attempt: 1,
                fanout_index: 0,
                phase_name: "implement".to_owned(),
                agent_id: Some(ids::AGENT_CLAUDE),
                model: None,
                role: StepRole::Step,
                parent_step_id: None,
                node_key: None,
            },
        )
        .await
        .expect("the step is created")
        .id;
        let before = store.ready_items(&scope, ids::BOX).await.expect("ready");
        store
            .propose_draft(
                StepFence::Unleased,
                NewDraft {
                    id: DraftId::new(),
                    project_id: ids::PROJECT_HTUI,
                    kind_id: ids::KIND_HTUI_FEAT,
                    title: "zz-ready-draft".to_owned(),
                    body: String::new(),
                    step,
                },
            )
            .await
            .expect("the draft is proposed");
        let after = store.ready_items(&scope, ids::BOX).await.expect("ready");
        assert_eq!(after, before, "a pending draft adds no ready item");
        assert!(
            after.iter().all(|row| row.title != "zz-ready-draft"),
            "no ready row is the draft: {after:?}"
        );
    }
}
