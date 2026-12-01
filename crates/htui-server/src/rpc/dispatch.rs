//! Server-side RPC dispatcher enforcing box-scoped authorization (`R-ID-7`, MOD-47 M2).

use std::collections::BTreeSet;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use chrono::TimeDelta;
use htui_core::model::{
    AuthenticatedWorker, BoxId, BoxInfo, COLLECT_BUNDLE_CHUNK, MemoryBody, MemoryRevalidation,
    MemorySubject, NewRunMemory, OsFamily, RunId, StepId, SuspectNote, UserId,
};
use htui_core::scrub::MinimalScrubber;
use htui_core::store::{
    CollectBundleAccess, ComponentStore, DraftStore, RecorderStore, RelayStore, ServerStore,
    StepFence, StoreError, WorkerHost, WorkerStore,
};
use serde::Serialize;
use serde_json::Value;

use super::types::{WireMemoryRevalidation, WireNewRunMemory, WorkerRpc};

fn encode<T: Serialize>(value: T) -> Result<Value, StoreError> {
    serde_json::to_value(value)
        .map_err(|err| StoreError::Backend(format!("rpc encode failed: {err}")))
}

fn verify_box_scope(authed: &AuthenticatedWorker, box_id: BoxId) -> Result<(), StoreError> {
    if box_id == authed.box_id {
        Ok(())
    } else {
        Err(StoreError::Constraint(format!(
            "box scope mismatch: session belongs to box {}, request targeted {box_id}",
            authed.box_id
        )))
    }
}

fn verify_user_scope(authed: &AuthenticatedWorker, user_id: UserId) -> Result<(), StoreError> {
    if user_id == authed.user_id {
        Ok(())
    } else {
        Err(StoreError::Constraint(format!(
            "user scope mismatch: session belongs to user {}, request attributed to {user_id}",
            authed.user_id
        )))
    }
}

async fn verify_run_owner<S: ServerStore + WorkerHost>(
    store: &S,
    authed: &AuthenticatedWorker,
    run_id: RunId,
) -> Result<(), StoreError> {
    if let Some(run) = store.run(run_id).await?
        && run.executing_box_id != Some(authed.box_id)
        && run.target_box_id != authed.box_id
    {
        return Err(StoreError::Constraint(format!(
            "box scope mismatch: run {run_id} belongs to box {}, not {}",
            run.executing_box_id.unwrap_or(run.target_box_id),
            authed.box_id
        )));
    }
    Ok(())
}

async fn verify_step_owner<S: ServerStore + WorkerHost>(
    store: &S,
    authed: &AuthenticatedWorker,
    step: StepId,
) -> Result<(), StoreError> {
    if let Some(run_id) = store.step_run(step).await? {
        verify_run_owner(store, authed, run_id).await?;
    }
    Ok(())
}

fn writer_of<S: WorkerHost>(store: &S) -> Result<S::Store, StoreError> {
    store
        .writer()
        .ok_or_else(|| StoreError::Unreachable("server worker writer unavailable".to_owned()))
}

fn decode_wire_new_run_memory(wire: WireNewRunMemory) -> Result<NewRunMemory, StoreError> {
    let scrubber = MinimalScrubber::new([]);
    let subject = MemorySubject::new(&wire.subject, &scrubber)
        .map_err(|err| StoreError::Constraint(err.to_string()))?;
    let body = MemoryBody::new(&wire.body, &scrubber)
        .map_err(|err| StoreError::Constraint(err.to_string()))?;
    Ok(NewRunMemory {
        id: wire.id,
        kind: wire.kind,
        subject,
        body,
        evidence: wire.evidence,
        commit: wire.commit,
        pin: wire.pin,
        requirements: wire.requirements,
        carry_stamps: wire.carry_stamps,
        supersedes: wire.supersedes,
    })
}

fn decode_wire_revalidation(
    wire: WireMemoryRevalidation,
) -> Result<MemoryRevalidation, StoreError> {
    match wire {
        WireMemoryRevalidation::Reconfirm { pin_commit } => {
            Ok(MemoryRevalidation::Reconfirm { pin_commit })
        }
        WireMemoryRevalidation::Retire => Ok(MemoryRevalidation::Retire),
        WireMemoryRevalidation::Decline { note } => {
            let scrubber = MinimalScrubber::new([]);
            let note = SuspectNote::new(&note, &scrubber)
                .map_err(|err| StoreError::Constraint(err.to_string()))?;
            Ok(MemoryRevalidation::Decline { note })
        }
    }
}

/// Executes a single worker RPC against `store` with strict `authed.box_id` / `authed.user_id`
/// isolation.
///
/// # Errors
///
/// Returns [`StoreError::Constraint`] when a box-scoped argument or target run/step belongs to a
/// different box, or propagates the underlying store's [`StoreError`].
pub async fn dispatch_rpc<S>(
    store: &S,
    authed: &AuthenticatedWorker,
    op: WorkerRpc,
) -> Result<Value, StoreError>
where
    S: ServerStore + WorkerHost,
{
    match op {
        WorkerRpc::TouchBox { role } => {
            let updated = store.touch_enrolled_box(authed.box_id, &role).await?;
            encode(updated)
        }
        WorkerRpc::AppendEvents { .. }
        | WorkerRpc::SetStepUsage { .. }
        | WorkerRpc::SetAgentBoxQuota { .. }
        | WorkerRpc::OpenPermission { .. }
        | WorkerRpc::Permission { .. }
        | WorkerRpc::ApplyPermission { .. }
        | WorkerRpc::SettlePermissions { .. }
        | WorkerRpc::OpenFollowUps { .. }
        | WorkerRpc::NextFollowUp { .. }
        | WorkerRpc::SettleFollowUp { .. }
        | WorkerRpc::CloseFollowUps { .. }
        | WorkerRpc::CloseDroppedFollowUps { .. }
        | WorkerRpc::WorkspaceComponents { .. }
        | WorkerRpc::ComponentHostPorts
        | WorkerRpc::AddComponent { .. }
        | WorkerRpc::RemoveComponent { .. }
        | WorkerRpc::SetComponentUse { .. } => dispatch_subtraits(store, authed, op).await,

        WorkerRpc::ProposeDraft { .. }
        | WorkerRpc::RunDrafts { .. }
        | WorkerRpc::Draft { .. }
        | WorkerRpc::DraftOfItem { .. }
        | WorkerRpc::PendingDrafts { .. }
        | WorkerRpc::AcceptDraft { .. }
        | WorkerRpc::RejectDraft { .. }
        | WorkerRpc::CloseOutWithFollowUps { .. }
        | WorkerRpc::ProposeFollowUp { .. }
        | WorkerRpc::ProposeResolution { .. }
        | WorkerRpc::FollowUpsFor { .. }
        | WorkerRpc::ProposeCitation { .. }
        | WorkerRpc::ItemCitationProposals { .. }
        | WorkerRpc::ProposeRequirementDraft { .. }
        | WorkerRpc::RunRequirementDrafts { .. }
        | WorkerRpc::RequirementDraft { .. }
        | WorkerRpc::PendingRequirementDrafts { .. }
        | WorkerRpc::RequirementDraftsTouching { .. }
        | WorkerRpc::AcceptRequirementDraft { .. }
        | WorkerRpc::RejectRequirementDraft { .. }
        | WorkerRpc::ProposeStatusRequest { .. }
        | WorkerRpc::RunStatusRequests { .. }
        | WorkerRpc::ItemPendingStatusRequests { .. }
        | WorkerRpc::StatusRequest { .. }
        | WorkerRpc::PendingStatusRequests { .. }
        | WorkerRpc::AcceptStatusRequest { .. }
        | WorkerRpc::RejectStatusRequest { .. } => dispatch_drafts(store, authed, op).await,

        WorkerRpc::BoxInfo
        | WorkerRpc::ThisUser
        | WorkerRpc::AppSettings
        | WorkerRpc::BoxProfile { .. }
        | WorkerRpc::Agents
        | WorkerRpc::HostBoxRow { .. }
        | WorkerRpc::HostRepoPaths { .. }
        | WorkerRpc::Workspaces
        | WorkerRpc::ActiveRunsOnBox { .. }
        | WorkerRpc::ResolveGraph { .. }
        | WorkerRpc::ResolveGraphById { .. }
        | WorkerRpc::PhaseAgents { .. }
        | WorkerRpc::PromptTemplate { .. }
        | WorkerRpc::AgentBoxes { .. }
        | WorkerRpc::BoundSkills { .. }
        | WorkerRpc::BoundMcpServers { .. }
        | WorkerRpc::BoundCommands { .. }
        | WorkerRpc::BoundEnvPresets { .. }
        | WorkerRpc::MissingTags { .. }
        | WorkerRpc::QueuedRunsOnBox { .. }
        | WorkerRpc::ReadyItems { .. }
        | WorkerRpc::RunningRunsOnBox { .. }
        | WorkerRpc::QueueEntries { .. }
        | WorkerRpc::OpenBatchOf { .. }
        | WorkerRpc::BatchCancelledItems { .. }
        | WorkerRpc::PruneFinishedEntries { .. }
        | WorkerRpc::CloseDrainedBatch { .. }
        | WorkerRpc::BatchSpend { .. }
        | WorkerRpc::ProjectSettings { .. } => dispatch_host(store, authed, op).await,

        WorkerRpc::ReportProbe { .. }
        | WorkerRpc::BundleBegin { .. }
        | WorkerRpc::BundleChunk { .. }
        | WorkerRpc::BundleFinish { .. } => dispatch_enrolled(store, authed, op).await,

        _ => dispatch_worker(store, authed, op).await,
    }
}

/// The one sentence for a bundle verb on a run this session's box is not executing: the same for
/// another box's run and for a run that does not exist, so it names neither (no oracle for ids).
fn not_this_boxs_run(run_id: RunId) -> StoreError {
    StoreError::Constraint(format!(
        "box scope mismatch: run {run_id} is not one this box is executing"
    ))
}

/// The collect-bundle seam of `store`, for a run this session's box is executing.
///
/// A bundle write needs the walk's own lease (`StepFence::Lease`: an unleased write is refused, so
/// a worker cannot replace a bundle the person's box is reading, or plant one on a finished run),
/// the run's `executing_box_id` to be this box (the claim sets it and the hand-over moves it to the
/// collecting box; the target box is no fallback) and the run to be live. The store's own fence
/// then checks that the lease is the run's current one.
async fn bundle_access<S>(
    store: &S,
    authed: &AuthenticatedWorker,
    fence: StepFence,
    run_id: RunId,
) -> Result<std::sync::Arc<dyn CollectBundleAccess>, StoreError>
where
    S: ServerStore + WorkerHost,
{
    let run = store
        .run(run_id)
        .await?
        .filter(|run| run.executing_box_id == Some(authed.box_id))
        .ok_or_else(|| not_this_boxs_run(run_id))?;
    if !matches!(fence, StepFence::Lease(_)) {
        return Err(StoreError::Constraint(format!(
            "a bundle write for run {run_id} needs the run's lease"
        )));
    }
    if !run.status.is_active() {
        return Err(StoreError::Constraint(format!(
            "run {run_id} is {}: it takes no bundle any more",
            run.status
        )));
    }
    store
        .collect_bundles()
        .ok_or_else(|| StoreError::Constraint("no bundle store".to_owned()))
}

/// Decodes one uploaded chunk, refusing a text that could not hold at most
/// `COLLECT_BUNDLE_CHUNK` bytes before it allocates.
fn decode_chunk(data_b64: &str) -> Result<Vec<u8>, StoreError> {
    if data_b64.len() > COLLECT_BUNDLE_CHUNK.div_ceil(3) * 4 {
        return Err(StoreError::Constraint(format!(
            "a bundle chunk is at most {COLLECT_BUNDLE_CHUNK} bytes"
        )));
    }
    BASE64
        .decode(data_b64)
        .map_err(|err| StoreError::Constraint(format!("bundle chunk is not base64: {err}")))
}

async fn dispatch_enrolled<S>(
    store: &S,
    authed: &AuthenticatedWorker,
    op: WorkerRpc,
) -> Result<Value, StoreError>
where
    S: ServerStore + WorkerHost,
{
    match op {
        WorkerRpc::ReportProbe { report } => {
            store.apply_enrolled_probe(authed.box_id, &report).await?;
            encode(())
        }
        WorkerRpc::BundleBegin { fence, new } => {
            let access = bundle_access(store, authed, fence, new.run).await?;
            encode(access.begin(fence, &new).await?)
        }
        WorkerRpc::BundleChunk {
            fence,
            run,
            repo,
            seq,
            data_b64,
        } => {
            // The text is checked before the run is read: a refused frame costs no query.
            let data = decode_chunk(&data_b64)?;
            let access = bundle_access(store, authed, fence, run).await?;
            encode(access.put_chunk(fence, run, repo, seq, data).await?)
        }
        WorkerRpc::BundleFinish { fence, run, repo } => {
            let access = bundle_access(store, authed, fence, run).await?;
            encode(access.finish(fence, run, repo).await?)
        }
        _ => Err(StoreError::Backend(
            "rpc routing error: not an enrolled verb".to_owned(),
        )),
    }
}

async fn dispatch_subtraits<S>(
    store: &S,
    authed: &AuthenticatedWorker,
    op: WorkerRpc,
) -> Result<Value, StoreError>
where
    S: ServerStore + WorkerHost,
{
    let w = writer_of(store)?;
    match op {
        WorkerRpc::AppendEvents { fence, events } => {
            let steps: BTreeSet<StepId> = events.iter().map(|ev| ev.run_step_id).collect();
            for step in steps {
                verify_step_owner(store, authed, step).await?;
            }
            encode(w.append_events(fence, &events).await?)
        }
        WorkerRpc::SetStepUsage {
            fence,
            step,
            usage,
            prompt_digest,
        } => {
            verify_step_owner(store, authed, step).await?;
            w.set_step_usage(fence, step, usage, prompt_digest).await?;
            encode(())
        }
        WorkerRpc::SetAgentBoxQuota {
            agent_id,
            box_id,
            quota,
            quota_at,
        } => {
            verify_box_scope(authed, box_id)?;
            encode(
                w.set_agent_box_quota(agent_id, box_id, quota, quota_at)
                    .await?,
            )
        }
        WorkerRpc::OpenPermission { open } => {
            verify_run_owner(store, authed, open.run_id).await?;
            verify_step_owner(store, authed, open.run_step_id).await?;
            encode(w.open_permission(open).await?)
        }
        WorkerRpc::Permission { id } => encode(w.permission(id).await?),
        WorkerRpc::ApplyPermission { id, owner } => {
            if let Some(perm) = w.permission(id).await? {
                verify_run_owner(store, authed, perm.run_id).await?;
            }
            encode(w.apply_permission(id, owner).await?)
        }
        WorkerRpc::SettlePermissions { session, to } => {
            encode(w.settle_permissions(session, to).await?)
        }
        WorkerRpc::OpenFollowUps {
            run,
            step,
            session,
            owner,
        } => {
            verify_run_owner(store, authed, run).await?;
            verify_step_owner(store, authed, step).await?;
            encode(w.open_follow_ups(run, step, session, owner).await?)
        }
        WorkerRpc::NextFollowUp { step, session } => encode(w.next_follow_up(step, session).await?),
        WorkerRpc::SettleFollowUp { id, owner, to } => {
            encode(w.settle_follow_up(id, owner, to).await?)
        }
        WorkerRpc::CloseFollowUps {
            step,
            session,
            reason,
        } => {
            verify_step_owner(store, authed, step).await?;
            encode(w.close_follow_ups(step, session, &reason).await?)
        }
        WorkerRpc::CloseDroppedFollowUps { run, owner, reason } => {
            verify_run_owner(store, authed, run).await?;
            encode(w.close_dropped_follow_ups(run, owner, &reason).await?)
        }
        WorkerRpc::WorkspaceComponents { workspace } => {
            encode(w.workspace_components(workspace).await?)
        }
        WorkerRpc::ComponentHostPorts => encode(w.component_host_ports().await?),
        WorkerRpc::AddComponent { new } => encode(w.add_component(new).await?),
        WorkerRpc::RemoveComponent { id } => encode(w.remove_component(id).await?),
        WorkerRpc::SetComponentUse {
            component,
            project,
            use_,
        } => encode(w.set_component_use(component, project, use_).await?),
        _ => unreachable!("routed only RecorderStore/RelayStore/ComponentStore RPCs"),
    }
}

async fn dispatch_drafts<S>(
    store: &S,
    authed: &AuthenticatedWorker,
    op: WorkerRpc,
) -> Result<Value, StoreError>
where
    S: ServerStore + WorkerHost,
{
    let w = writer_of(store)?;
    match op {
        WorkerRpc::ProposeDraft { fence, new } => {
            verify_step_owner(store, authed, new.step).await?;
            encode(w.propose_draft(fence, new).await?)
        }
        WorkerRpc::RunDrafts { run } => encode(w.run_drafts(run).await?),
        WorkerRpc::Draft { id } => encode(w.draft(id).await?),
        WorkerRpc::DraftOfItem { item } => encode(w.draft_of_item(item).await?),
        WorkerRpc::PendingDrafts { scope } => encode(w.pending_drafts(&scope).await?),
        WorkerRpc::AcceptDraft { accept } => {
            verify_user_scope(authed, accept.item.created_by)?;
            if let Some(b) = accept.item.box_id {
                verify_box_scope(authed, b)?;
            }
            encode(w.accept_draft(accept).await?)
        }
        WorkerRpc::RejectDraft { id, by, reason } => {
            verify_user_scope(authed, by)?;
            encode(w.reject_draft(id, by, reason).await?)
        }
        WorkerRpc::CloseOutWithFollowUps {
            item,
            accept,
            follow_ups,
            summary,
            commits,
        } => {
            verify_user_scope(authed, follow_ups.decided_by)?;
            verify_user_scope(authed, summary.created_by)?;
            if let Some(b) = follow_ups.box_id {
                verify_box_scope(authed, b)?;
            }
            if let Some(step) = summary.produced_by_step_id {
                verify_step_owner(store, authed, step).await?;
            }
            encode(
                w.close_out_with_follow_ups(item, &accept, &follow_ups, *summary, &commits)
                    .await?,
            )
        }
        WorkerRpc::ProposeFollowUp {
            fence,
            new,
            for_item,
        } => {
            verify_step_owner(store, authed, new.step).await?;
            encode(w.propose_follow_up(fence, new, for_item).await?)
        }
        WorkerRpc::ProposeResolution {
            fence,
            new,
            for_item,
        } => {
            verify_step_owner(store, authed, new.step).await?;
            encode(w.propose_resolution(fence, new, for_item).await?)
        }
        WorkerRpc::FollowUpsFor { item } => encode(w.follow_ups_for(item).await?),
        WorkerRpc::ProposeCitation { fence, new } => {
            verify_step_owner(store, authed, new.step).await?;
            encode(w.propose_citation(fence, new).await?)
        }
        WorkerRpc::ItemCitationProposals { item } => encode(w.item_citation_proposals(item).await?),
        WorkerRpc::ProposeRequirementDraft { fence, new } => {
            verify_step_owner(store, authed, new.step).await?;
            encode(w.propose_requirement_draft(fence, new).await?)
        }
        WorkerRpc::RunRequirementDrafts { run } => encode(w.run_requirement_drafts(run).await?),
        WorkerRpc::RequirementDraft { id } => encode(w.requirement_draft(id).await?),
        WorkerRpc::PendingRequirementDrafts { scope } => {
            encode(w.pending_requirement_drafts(&scope).await?)
        }
        WorkerRpc::RequirementDraftsTouching { projects } => {
            encode(w.requirement_drafts_touching(&projects).await?)
        }
        WorkerRpc::AcceptRequirementDraft { accept } => {
            verify_user_scope(authed, accept.decided_by)?;
            if let Some(b) = accept.box_id {
                verify_box_scope(authed, b)?;
            }
            encode(w.accept_requirement_draft(accept).await?)
        }
        WorkerRpc::RejectRequirementDraft { id, by, reason } => {
            verify_user_scope(authed, by)?;
            encode(w.reject_requirement_draft(id, by, reason).await?)
        }
        WorkerRpc::ProposeStatusRequest { fence, new } => {
            verify_step_owner(store, authed, new.step).await?;
            encode(w.propose_status_request(fence, new).await?)
        }
        WorkerRpc::RunStatusRequests { run } => encode(w.run_status_requests(run).await?),
        WorkerRpc::ItemPendingStatusRequests { item } => {
            encode(w.item_pending_status_requests(item).await?)
        }
        WorkerRpc::StatusRequest { id } => encode(w.status_request(id).await?),
        WorkerRpc::PendingStatusRequests { scope } => {
            encode(w.pending_status_requests(&scope).await?)
        }
        WorkerRpc::AcceptStatusRequest { id, by } => {
            verify_user_scope(authed, by)?;
            encode(w.accept_status_request(id, by).await?)
        }
        WorkerRpc::RejectStatusRequest { id, by, reason } => {
            verify_user_scope(authed, by)?;
            encode(w.reject_status_request(id, by, reason).await?)
        }
        _ => unreachable!("routed only DraftStore RPCs"),
    }
}

async fn dispatch_host<S>(
    store: &S,
    authed: &AuthenticatedWorker,
    op: WorkerRpc,
) -> Result<Value, StoreError>
where
    S: ServerStore + WorkerHost,
{
    match op {
        // Server-side overrides: never leak the server host's own box or user.
        WorkerRpc::BoxInfo => {
            let info = store.box_row(authed.box_id).await?.map(|row| BoxInfo {
                box_id: row.id,
                hostname: row.hostname,
                os_family: row.os_family.unwrap_or(OsFamily::Linux),
                probed_tags: row.probed_tags,
                declared_tags: row.declared_tags,
                settings: row.settings,
            });
            encode(info)
        }
        WorkerRpc::ThisUser => encode(authed.user_id),
        WorkerRpc::AppSettings => encode(store.app_settings().await?),
        WorkerRpc::BoxProfile { id } => {
            verify_box_scope(authed, id)?;
            encode(store.box_profile(id).await?)
        }
        WorkerRpc::Agents => encode(store.agents().await?),
        WorkerRpc::HostBoxRow { id } => {
            verify_box_scope(authed, id)?;
            encode(store.box_row(id).await?)
        }
        WorkerRpc::HostRepoPaths { box_id } => {
            verify_box_scope(authed, box_id)?;
            encode(WorkerHost::repo_paths(store, box_id).await?)
        }
        WorkerRpc::Workspaces => encode(store.workspaces().await?),
        WorkerRpc::ActiveRunsOnBox { box_id } => {
            verify_box_scope(authed, box_id)?;
            encode(store.active_runs_on_box(box_id).await?)
        }
        WorkerRpc::ResolveGraph { item } => encode(store.resolve_graph(item).await?),
        WorkerRpc::ResolveGraphById { graph } => encode(store.resolve_graph_by_id(graph).await?),
        WorkerRpc::PhaseAgents { phase } => encode(store.phase_agents(phase).await?),
        WorkerRpc::PromptTemplate {
            project,
            name,
            version,
        } => encode(store.prompt_template(project, &name, version).await?),
        WorkerRpc::AgentBoxes { box_id } => {
            verify_box_scope(authed, box_id)?;
            encode(store.agent_boxes(box_id).await?)
        }
        WorkerRpc::BoundSkills { scope } => encode(store.bound_skills(scope).await?),
        WorkerRpc::BoundMcpServers { scope } => encode(store.bound_mcp_servers(scope).await?),
        WorkerRpc::BoundCommands { scope } => encode(store.bound_commands(scope).await?),
        WorkerRpc::BoundEnvPresets { scope } => encode(store.bound_env_presets(scope).await?),
        WorkerRpc::MissingTags { item, box_id } => {
            verify_box_scope(authed, box_id)?;
            encode(store.missing_tags(item, box_id).await?)
        }
        WorkerRpc::QueuedRunsOnBox { box_id } => {
            verify_box_scope(authed, box_id)?;
            encode(store.queued_runs_on_box(box_id).await?)
        }
        WorkerRpc::ReadyItems { scope, box_id } => {
            verify_box_scope(authed, box_id)?;
            encode(store.ready_items(&scope, box_id).await?)
        }
        WorkerRpc::RunningRunsOnBox { box_id } => {
            verify_box_scope(authed, box_id)?;
            encode(store.running_runs_on_box(box_id).await?)
        }
        WorkerRpc::QueueEntries { box_id } => {
            verify_box_scope(authed, box_id)?;
            encode(store.queue_entries(box_id).await?)
        }
        WorkerRpc::OpenBatchOf { box_id } => {
            verify_box_scope(authed, box_id)?;
            encode(store.open_batch_of(box_id).await?)
        }
        WorkerRpc::BatchCancelledItems { batch } => {
            encode(store.batch_cancelled_items(batch).await?)
        }
        WorkerRpc::PruneFinishedEntries { box_id } => {
            verify_box_scope(authed, box_id)?;
            encode(store.prune_finished_entries(box_id).await?)
        }
        WorkerRpc::CloseDrainedBatch { batch, seen, at } => {
            match store.open_batch_of(authed.box_id).await? {
                Some(open) if open.id == batch => {}
                Some(open) => {
                    return Err(StoreError::Constraint(format!(
                        "box scope mismatch: session open batch is {}, request targeted {batch}",
                        open.id
                    )));
                }
                None => {
                    return Err(StoreError::Constraint(format!(
                        "box scope mismatch: box {} has no open batch {batch}",
                        authed.box_id
                    )));
                }
            }
            encode(store.close_drained_batch(batch, &seen, at).await?)
        }
        WorkerRpc::BatchSpend { batch } => encode(store.batch_spend(batch).await?),
        WorkerRpc::ProjectSettings { project } => encode(store.project_settings(project).await?),
        _ => unreachable!("routed only WorkerHost RPCs"),
    }
}

async fn dispatch_worker<S>(
    store: &S,
    authed: &AuthenticatedWorker,
    op: WorkerRpc,
) -> Result<Value, StoreError>
where
    S: ServerStore + WorkerHost,
{
    let w = writer_of(store)?;
    match op {
        WorkerRpc::Items { scope, filter } => encode(w.items(&scope, &filter).await?),
        WorkerRpc::Item { id } => encode(WorkerStore::item(&w, id).await?),
        WorkerRpc::Documents { id } => encode(WorkerStore::documents(&w, id).await?),
        WorkerRpc::Runs { id } => encode(WorkerStore::runs(&w, id).await?),
        WorkerRpc::LatestGraphRuns { items } => encode(w.latest_graph_runs(&items).await?),
        WorkerRpc::StepEvents { step } => encode(w.step_events(step).await?),
        WorkerRpc::Document { id } => encode(w.document(id).await?),
        WorkerRpc::DocumentsOfKinds { item, kinds } => {
            encode(w.documents_of_kinds(item, &kinds).await?)
        }
        WorkerRpc::UpstreamSummaries { id, hops, scope } => {
            encode(w.upstream_summaries(id, hops, &scope).await?)
        }
        WorkerRpc::Project { id } => encode(w.project(id).await?),
        WorkerRpc::Run { id } => encode(WorkerStore::run(&w, id).await?),
        WorkerRpc::RunSteps { run } => encode(WorkerStore::run_steps(&w, run).await?),
        WorkerRpc::StepTrees { step } => encode(w.step_trees(step).await?),
        WorkerRpc::StepCommits { step } => encode(w.step_commits(step).await?),
        WorkerRpc::ResolveInputs { item, run, kinds } => {
            encode(w.resolve_inputs(item, run, &kinds).await?)
        }
        WorkerRpc::Notes { id } => encode(w.notes(id).await?),
        WorkerRpc::MemoryEntries { project, states } => {
            encode(w.memory_entries(project, states).await?)
        }
        WorkerRpc::RunPlans { run } => encode(w.run_plans(run).await?),
        WorkerRpc::Links { id, hops } => encode(w.links(id, hops).await?),
        WorkerRpc::ItemRequirements { item } => encode(w.item_requirements(item).await?),
        WorkerRpc::Requirements { project, filter } => {
            encode(w.requirements(project, &filter).await?)
        }
        WorkerRpc::Requirement { id } => encode(w.requirement(id).await?),
        WorkerRpc::RequirementCoverage { requirement } => {
            encode(w.requirement_coverage(requirement).await?)
        }
        WorkerRpc::RequirementRefinements { id } => encode(w.requirement_refinements(id).await?),
        WorkerRpc::OwnerDocuments { project } => encode(w.owner_documents(project).await?),
        WorkerRpc::RequirementAreas { project } => encode(w.requirement_areas(project).await?),
        WorkerRpc::RequirementRevisions { id } => encode(w.requirement_revisions(id).await?),
        WorkerRpc::CloseOutChecklist { item } => encode(w.close_out_checklist(item).await?),
        WorkerRpc::Repos { project } => encode(w.repos(project).await?),
        WorkerRpc::ReposWithArchived { project } => encode(w.repos_with_archived(project).await?),
        WorkerRpc::RepoBoxPaths { repo } => encode(w.repo_box_paths(repo).await?),
        WorkerRpc::ItemKinds { project } => encode(w.item_kinds(project).await?),
        WorkerRpc::Phases { graph } => encode(w.phases(graph).await?),
        WorkerRpc::CommandRuns { step } => encode(w.command_runs(step).await?),
        WorkerRpc::RelayView { item } => encode(w.relay_view(item).await?),
        WorkerRpc::WorkspaceStop { workspace } => encode(w.workspace_stop(workspace).await?),
        WorkerRpc::RequirementVersions { ids } => encode(w.requirement_versions(&ids).await?),
        WorkerRpc::WorkspaceBoxPaths { workspace } => {
            encode(w.workspace_box_paths(workspace).await?)
        }
        WorkerRpc::Transition { id, from, to } => encode(w.transition(id, from, to).await?),
        WorkerRpc::BlockIfIdle { note } => {
            verify_user_scope(authed, note.created_by)?;
            if let Some(b) = note.box_id {
                verify_box_scope(authed, b)?;
            }
            if let Some(step) = note.via_step_id {
                verify_step_owner(store, authed, step).await?;
            }
            encode(w.block_if_idle(note).await?)
        }
        WorkerRpc::SetStepPrompt {
            fence,
            step,
            digest,
            trim,
        } => {
            verify_step_owner(store, authed, step).await?;
            w.set_step_prompt(fence, step, &digest, &trim).await?;
            encode(())
        }
        WorkerRpc::CreateRun { new } => {
            let driving_box = new.executing_box_id.unwrap_or(new.target_box_id);
            verify_box_scope(authed, driving_box)?;
            encode(w.create_run(*new).await?)
        }
        WorkerRpc::ClaimRun {
            run,
            box_id,
            owner,
            at,
            ttl_ms,
        } => {
            verify_box_scope(authed, box_id)?;
            verify_run_owner(store, authed, run).await?;
            encode(
                w.claim_run(run, box_id, owner, at, TimeDelta::milliseconds(ttl_ms))
                    .await?,
            )
        }
        WorkerRpc::BoxTarget { box_id } => {
            verify_box_scope(authed, box_id)?;
            encode(w.box_target(box_id).await?)
        }
        WorkerRpc::StartCoordinatorTurn {
            spec,
            lease,
            checklist_of,
        } => {
            verify_box_scope(authed, lease.box_id)?;
            encode(w.start_coordinator_turn(&spec, lease, checklist_of).await?)
        }
        WorkerRpc::FinishCoordinatorTurn {
            run,
            owner,
            status,
            failure,
        } => {
            verify_run_owner(store, authed, run).await?;
            encode(
                w.finish_coordinator_turn(run, owner, status, failure.as_deref())
                    .await?,
            )
        }
        WorkerRpc::ReapCoordinatorTurns { box_id, now } => {
            verify_box_scope(authed, box_id)?;
            encode(w.reap_coordinator_turns(box_id, now).await?)
        }
        WorkerRpc::ChecklistTurnsDue { box_id } => {
            verify_box_scope(authed, box_id)?;
            encode(w.checklist_turns_due(box_id).await?)
        }
        WorkerRpc::LastCoordinatorTurn { project } => {
            encode(w.last_coordinator_turn(project).await?)
        }
        WorkerRpc::RelayedTurns { project, limit } => {
            encode(w.relayed_turns(project, limit).await?)
        }
        WorkerRpc::CoordinatorGroups { workspace } => {
            encode(w.coordinator_groups(workspace).await?)
        }
        WorkerRpc::RefreshLease { run, owner, ttl_ms } => {
            verify_run_owner(store, authed, run).await?;
            encode(
                w.refresh_lease(run, owner, TimeDelta::milliseconds(ttl_ms))
                    .await?,
            )
        }
        WorkerRpc::AdoptRuns {
            box_id,
            owner,
            ttl_ms,
        } => {
            verify_box_scope(authed, box_id)?;
            encode(
                w.adopt_runs(box_id, owner, TimeDelta::milliseconds(ttl_ms))
                    .await?,
            )
        }
        WorkerRpc::TakeLease {
            run,
            box_id,
            owner,
            ttl_ms,
        } => {
            verify_box_scope(authed, box_id)?;
            verify_run_owner(store, authed, run).await?;
            encode(
                w.take_lease(run, box_id, owner, TimeDelta::milliseconds(ttl_ms))
                    .await?,
            )
        }
        WorkerRpc::ReleaseLease { run, owner } => {
            verify_run_owner(store, authed, run).await?;
            encode(w.release_lease(run, owner).await?)
        }
        WorkerRpc::StopRun { run, owner } => {
            verify_run_owner(store, authed, run).await?;
            encode(w.stop_run(run, owner).await?)
        }
        WorkerRpc::PendingResumes { box_id } => {
            verify_box_scope(authed, box_id)?;
            encode(w.pending_resumes(box_id).await?)
        }
        WorkerRpc::PendingCollects { box_id } => {
            verify_box_scope(authed, box_id)?;
            encode(w.pending_collects(box_id).await?)
        }
        WorkerRpc::ResumeRun {
            run,
            box_id,
            owner,
            ttl_ms,
        } => {
            verify_box_scope(authed, box_id)?;
            verify_run_owner(store, authed, run).await?;
            encode(
                w.resume_run(run, box_id, owner, TimeDelta::milliseconds(ttl_ms))
                    .await?,
            )
        }
        WorkerRpc::CancelStoppedRun { run, box_id, at } => {
            if let Some(b) = box_id {
                verify_box_scope(authed, b)?;
            }
            verify_run_owner(store, authed, run).await?;
            encode(w.cancel_stopped_run(run, box_id, at).await?)
        }
        WorkerRpc::ItemChildren { parent } => encode(w.item_children(parent).await?),
        WorkerRpc::ChildRuns { parent } => encode(w.child_runs(parent).await?),
        WorkerRpc::WaitRun { run, owner } => {
            verify_run_owner(store, authed, run).await?;
            encode(w.wait_run(run, owner).await?)
        }
        WorkerRpc::PendingWakes { box_id } => {
            verify_box_scope(authed, box_id)?;
            encode(w.pending_wakes(box_id).await?)
        }
        WorkerRpc::WakeRun {
            run,
            box_id,
            owner,
            ttl_ms,
        } => {
            verify_box_scope(authed, box_id)?;
            verify_run_owner(store, authed, run).await?;
            encode(
                w.wake_run(run, box_id, owner, TimeDelta::milliseconds(ttl_ms))
                    .await?,
            )
        }
        WorkerRpc::CancelWaitingRun { run, box_id, at } => {
            if let Some(b) = box_id {
                verify_box_scope(authed, b)?;
            }
            verify_run_owner(store, authed, run).await?;
            encode(w.cancel_waiting_run(run, box_id, at).await?)
        }
        WorkerRpc::RecordOpening { step, opening } => {
            verify_step_owner(store, authed, step).await?;
            w.record_opening(step, opening).await?;
            encode(())
        }
        WorkerRpc::CreateStep { new } => {
            verify_run_owner(store, authed, new.run_id).await?;
            encode(w.create_step(new).await?)
        }
        WorkerRpc::TransitionRun { run, from, to, at } => {
            verify_run_owner(store, authed, run).await?;
            encode(w.transition_run(run, from, to, at).await?)
        }
        WorkerRpc::TransitionStep { step, from, to, at } => {
            verify_step_owner(store, authed, step).await?;
            encode(w.transition_step(step, from, to, at).await?)
        }
        WorkerRpc::FinishStep {
            fence,
            step,
            outcome,
        } => {
            verify_step_owner(store, authed, step).await?;
            w.finish_step(fence, step, outcome).await?;
            encode(())
        }
        WorkerRpc::InterruptStep { step, note, at } => {
            verify_step_owner(store, authed, step).await?;
            encode(w.interrupt_step(step, &note, at).await?)
        }
        WorkerRpc::AnswerGate {
            step,
            outcome,
            note,
            at,
        } => {
            verify_step_owner(store, authed, step).await?;
            encode(w.answer_gate(step, outcome, note, at).await?)
        }
        WorkerRpc::SelectFanout {
            run,
            position,
            attempt,
            winner,
            reason,
        } => {
            verify_run_owner(store, authed, run).await?;
            w.select_fanout(run, position, attempt, winner, reason)
                .await?;
            encode(())
        }
        WorkerRpc::SupersedeStep { step } => {
            verify_step_owner(store, authed, step).await?;
            w.supersede_step(step).await?;
            encode(())
        }
        WorkerRpc::UpsertStepTree { fence, step, trees } => {
            verify_step_owner(store, authed, step).await?;
            w.upsert_step_tree(fence, step, &trees).await?;
            encode(())
        }
        WorkerRpc::SetIsolationPath { fence, step, path } => {
            verify_step_owner(store, authed, step).await?;
            w.set_isolation_path(fence, step, &path).await?;
            encode(())
        }
        WorkerRpc::RecordFolderSync {
            fence,
            step,
            repo,
            files_changed,
        } => {
            verify_step_owner(store, authed, step).await?;
            w.record_folder_sync(fence, step, repo, files_changed)
                .await?;
            encode(())
        }
        WorkerRpc::RecordCommits {
            fence,
            step,
            commits,
        } => {
            verify_step_owner(store, authed, step).await?;
            w.record_commits(fence, step, &commits).await?;
            encode(())
        }
        WorkerRpc::RecordBranch {
            fence,
            step,
            branch,
        } => {
            verify_step_owner(store, authed, step).await?;
            encode(w.record_branch(fence, step, &branch).await?)
        }
        WorkerRpc::InsertRunPlan { fence, plan } => {
            verify_run_owner(store, authed, plan.run_id).await?;
            verify_step_owner(store, authed, plan.planner_step_id).await?;
            encode(w.insert_run_plan(fence, plan).await?)
        }
        WorkerRpc::AdmitPlan { fence, admission } => {
            verify_run_owner(store, authed, admission.run_id).await?;
            verify_step_owner(store, authed, admission.planner_step_id).await?;
            encode(w.admit_plan(fence, admission).await?)
        }
        WorkerRpc::AbandonPlans {
            fence,
            planner_step,
        } => {
            verify_step_owner(store, authed, planner_step).await?;
            encode(w.abandon_plans(fence, planner_step).await?)
        }
        WorkerRpc::RecordCommandRun { new } => {
            verify_box_scope(authed, new.box_id)?;
            verify_step_owner(store, authed, new.run_step_id).await?;
            encode(w.record_command_run(new).await?)
        }
        WorkerRpc::PromoteStep { step, at } => {
            verify_step_owner(store, authed, step).await?;
            w.promote_step(step, at).await?;
            encode(())
        }
        WorkerRpc::PassStep {
            fence,
            step,
            note,
            at,
        } => {
            verify_step_owner(store, authed, step).await?;
            encode(w.pass_step(fence, step, note.as_deref(), at).await?)
        }
        WorkerRpc::ParkStep { fence, step } => {
            verify_step_owner(store, authed, step).await?;
            encode(w.park_step(fence, step).await?)
        }
        WorkerRpc::FinishRun {
            run,
            to,
            failure,
            at,
        } => {
            verify_run_owner(store, authed, run).await?;
            w.finish_run(run, to, failure.as_deref(), at).await?;
            encode(())
        }
        WorkerRpc::Integrations { run } => encode(w.integrations(run).await?),
        WorkerRpc::TakeIntegrations {
            box_id,
            owner,
            ttl_ms,
            run,
        } => {
            verify_box_scope(authed, box_id)?;
            if let Some(r) = run {
                verify_run_owner(store, authed, r).await?;
            }
            encode(
                w.take_integrations(box_id, owner, TimeDelta::milliseconds(ttl_ms), run)
                    .await?,
            )
        }
        WorkerRpc::SettleIntegration {
            run,
            repo,
            owner,
            outcome,
        } => {
            verify_run_owner(store, authed, run).await?;
            encode(w.settle_integration(run, repo, owner, &outcome).await?)
        }
        WorkerRpc::RetryLanding { run } => {
            verify_run_owner(store, authed, run).await?;
            encode(w.retry_landing(run).await?)
        }
        WorkerRpc::UpsertRepoBoxPath { path } => {
            verify_box_scope(authed, path.box_id)?;
            w.upsert_repo_box_path(&path).await?;
            encode(())
        }
        WorkerRpc::RecordPrepared { fence, row } => {
            verify_run_owner(store, authed, row.run_id).await?;
            encode(w.record_prepared(fence, &row).await?)
        }
        WorkerRpc::RunCollects { run } => encode(w.run_collects(run).await?),
        WorkerRpc::AwaitCollect { fence, run } => {
            verify_run_owner(store, authed, run).await?;
            encode(w.await_collect(fence, run).await?)
        }
        WorkerRpc::RequestCollect {
            run,
            consents,
            user,
            at,
        } => {
            verify_run_owner(store, authed, run).await?;
            verify_user_scope(authed, user)?;
            encode(w.request_collect(run, &consents, user, at).await?)
        }
        WorkerRpc::SettleCollect {
            fence,
            run,
            repo,
            outcome,
            at,
        } => {
            verify_run_owner(store, authed, run).await?;
            encode(w.settle_collect(fence, run, repo, &outcome, at).await?)
        }
        WorkerRpc::CloseOutAccepted {
            item,
            accept,
            summary,
            commits,
        } => {
            verify_user_scope(authed, summary.created_by)?;
            if let Some(step) = summary.produced_by_step_id {
                verify_step_owner(store, authed, step).await?;
            }
            encode(
                w.close_out_accepted(item, &accept, summary, &commits)
                    .await?,
            )
        }
        WorkerRpc::AddNote { note } => {
            verify_user_scope(authed, note.created_by)?;
            if let Some(b) = note.box_id {
                verify_box_scope(authed, b)?;
            }
            if let Some(step) = note.via_step_id {
                verify_step_owner(store, authed, step).await?;
            }
            encode(w.add_note(note).await?)
        }
        WorkerRpc::WriteDocument { new } => {
            verify_user_scope(authed, new.created_by)?;
            if let Some(step) = new.produced_by_step_id {
                verify_step_owner(store, authed, step).await?;
            }
            encode(w.write_document(new).await?)
        }
        WorkerRpc::RequestCancel { run, user, box_id } => {
            verify_box_scope(authed, box_id)?;
            verify_user_scope(authed, user)?;
            verify_run_owner(store, authed, run).await?;
            encode(w.request_cancel(run, user, box_id).await?)
        }
        WorkerRpc::PendingCommands { owner, box_id } => {
            verify_box_scope(authed, box_id)?;
            encode(w.pending_commands(owner, box_id).await?)
        }
        WorkerRpc::PendingStops { owner } => encode(w.pending_stops(owner).await?),
        WorkerRpc::ResolveCommand { id, to, resolution } => {
            encode(w.resolve_command(id, to, resolution).await?)
        }
        WorkerRpc::WriteStepDocument { fence, new } => {
            verify_user_scope(authed, new.created_by)?;
            let Some(step) = new.produced_by_step_id else {
                return Err(StoreError::Constraint(
                    "step-scoped document write requires produced_by_step_id".to_owned(),
                ));
            };
            verify_step_owner(store, authed, step).await?;
            encode(w.write_step_document(fence, new).await?)
        }
        WorkerRpc::AddStepNote { fence, note } => {
            verify_user_scope(authed, note.created_by)?;
            if let Some(b) = note.box_id {
                verify_box_scope(authed, b)?;
            }
            let Some(step) = note.via_step_id else {
                return Err(StoreError::Constraint(
                    "step-scoped note write requires via_step_id".to_owned(),
                ));
            };
            verify_step_owner(store, authed, step).await?;
            encode(w.add_step_note(fence, note).await?)
        }
        WorkerRpc::WriteRunMemory { fence, step, new } => {
            verify_step_owner(store, authed, step).await?;
            let decoded = decode_wire_new_run_memory(new)?;
            encode(w.write_run_memory(fence, step, decoded).await?)
        }
        WorkerRpc::FlagMemorySuspect {
            id,
            expected_version,
            reason,
            box_id,
            at,
        } => {
            if let Some(b) = box_id {
                verify_box_scope(authed, b)?;
            }
            encode(
                w.flag_memory_suspect(id, expected_version, reason, box_id, at)
                    .await?,
            )
        }
        WorkerRpc::AutoRetireMemory {
            id,
            expected_version,
            period_ms,
            box_id,
            at,
        } => {
            if let Some(b) = box_id {
                verify_box_scope(authed, b)?;
            }
            encode(
                w.auto_retire_memory(
                    id,
                    expected_version,
                    TimeDelta::milliseconds(period_ms),
                    box_id,
                    at,
                )
                .await?,
            )
        }
        WorkerRpc::RevalidateMemoryEntry {
            fence,
            step,
            id,
            expected_version,
            answer,
        } => {
            verify_step_owner(store, authed, step).await?;
            let decoded = decode_wire_revalidation(answer)?;
            encode(
                w.revalidate_memory_entry(fence, step, id, expected_version, decoded)
                    .await?,
            )
        }
        WorkerRpc::ProposeLink { fence, link } => {
            verify_step_owner(store, authed, link.step).await?;
            encode(w.propose_link(fence, link).await?)
        }
        WorkerRpc::WithdrawLink { fence, link } => {
            verify_step_owner(store, authed, link.step).await?;
            encode(w.withdraw_link(fence, link).await?)
        }
        WorkerRpc::ProposeDocumentLink { fence, link } => {
            verify_step_owner(store, authed, link.step).await?;
            encode(w.propose_document_link(fence, link).await?)
        }
        WorkerRpc::WithdrawDocumentLink { fence, link } => {
            verify_step_owner(store, authed, link.step).await?;
            encode(w.withdraw_document_link(fence, link).await?)
        }
        WorkerRpc::ItemByKey { project, key } => encode(w.item_by_key(project, &key).await?),
        WorkerRpc::LeaseHolds { run, fence } => {
            verify_run_owner(store, authed, run).await?;
            encode(w.lease_holds(run, fence).await?)
        }
        WorkerRpc::EnqueueCommand { new } => {
            verify_box_scope(authed, new.box_id)?;
            verify_step_owner(store, authed, new.run_step_id).await?;
            encode(w.enqueue_command(new).await?)
        }
        WorkerRpc::ClaimCommand {
            id,
            claimant,
            limit,
        } => encode(w.claim_command(id, claimant, limit).await?),
        WorkerRpc::BeatCommand { id, claimant } => encode(w.beat_command(id, claimant).await?),
        WorkerRpc::FinishCommand {
            id,
            claimant,
            status,
            exit_code,
            output,
        } => encode(
            w.finish_command(id, claimant, status, exit_code, output)
                .await?,
        ),
        WorkerRpc::CancelCommand { id } => encode(w.cancel_command(id).await?),
        WorkerRpc::PutCommandLog { log } => {
            w.put_command_log(log).await?;
            encode(())
        }
        WorkerRpc::CommandLogOfRun { run, id } => encode(w.command_log_of_run(run, id).await?),
        WorkerRpc::RunBatchSpend { run } => encode(w.run_batch_spend(run).await?),
        WorkerRpc::ScopeProject { workspace } => encode(w.scope_project(workspace).await?),
        WorkerRpc::TargetBinding { id } => encode(w.target_binding(id).await?),
        WorkerRpc::WorkerBoxRow { id } => {
            verify_box_scope(authed, id)?;
            encode(WorkerStore::box_row(&w, id).await?)
        }
        WorkerRpc::LocalTarget { box_id } => {
            verify_box_scope(authed, box_id)?;
            encode(w.local_target(box_id).await?)
        }
        WorkerRpc::WorkerRepoPaths { box_id } => {
            verify_box_scope(authed, box_id)?;
            encode(WorkerStore::repo_paths(&w, box_id).await?)
        }
        WorkerRpc::CreateCommand { new } => encode(w.create_command(new).await?),
        WorkerRpc::CreateEnvPreset { new } => encode(w.create_env_preset(new).await?),
        WorkerRpc::CreateMcpServer { new } => encode(w.create_mcp_server(new).await?),
        WorkerRpc::CreateSkill { new } => encode(w.create_skill(new).await?),
        WorkerRpc::ReadReach { home, workspace } => encode(w.read_reach(home, workspace).await?),
        WorkerRpc::ItemTextMatches { projects, needle } => {
            encode(w.item_text_matches(&projects, &needle).await?)
        }
        _ => unreachable!("handled by specialized dispatchers"),
    }
}
