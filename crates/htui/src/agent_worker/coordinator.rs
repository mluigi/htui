//! MOD-136 M3 T5: the TUI hosts a person's coordinator turn.
//!
//! A message always opens a turn (`R-TUI-6`, S8): [`AgentRuntime::coordinator_send`] resolves the
//! owner, mints the turn through `start_coordinator_turn` under this process's lease and hosts it
//! as a task whose frames go to the request's address, or queues the text as a follow-up of the
//! owner's live turn. [`AgentRuntime::coordinator_answer`] answers the permission request a turn
//! is parked on. The turn itself is `htui_orch::coordinator::drive_turn`, the same driver the
//! executor host uses.

use super::*;

use htui_agent::record::{Signal, control_channel};
use htui_core::model::{
    AnswerOutcome, CoordinatorOwner, CoordinatorRunSpec, FollowUpRefusal, FollowUpRequest,
    FollowUpText, KeyQualifier, NewFollowUp, RunCommandId, TurnLease, TurnStart, WorkspaceId,
};
use htui_core::prompt::coordinator::{CoordinatorAsk, checklist_ask, relayed_ask};
use htui_core::prompt::render::HostnameLine;
use htui_core::prompt::settings::resolve_coordinator;
use htui_core::store::WorkerStore;
use htui_orch::coordinator::{
    TurnHost, TurnOpening, TurnOutcome, coordinator_dir, drive_turn, plan_opening,
};
use htui_orch::recover::LeaseTimes;

use crate::store_worker::{CoordinatorTarget, NO_COORDINATOR, TurnVia};

/// What `ChatSend` for a coordinator turn's step is refused with (S8).
pub(super) const COORDINATOR_SEND_REFUSED: &str =
    "a coordinator conversation takes messages through chat.coordinator";

/// What `ChatAnswer` for a coordinator turn's step is refused with (S8).
pub(super) const COORDINATOR_ANSWER_REFUSED: &str =
    "answer it through the waiting list or the Chat tab's digits";

/// What `CoordinatorAnswer` answers when the step has no open permission request.
pub(super) const NO_PERMISSION_WAITING: &str = "no permission request is waiting on this turn";

/// How many times a follow-up that found no open window yet is tried again, and how far apart.
const FOLLOW_UP_RETRIES: u32 = 3;
const FOLLOW_UP_RETRY_GAP: Duration = Duration::from_millis(250);

/// Everything the turn's task owns.
struct TurnArgs {
    writer: Writer,
    tools: Option<Arc<dyn ToolHost>>,
    driver: Box<dyn AgentDriver>,
    summary: htui_core::model::AgentSummary,
    policy: PermissionPolicy,
    spec: CoordinatorRunSpec,
    lease: TurnLease,
    heartbeat: Duration,
    cwd: std::path::PathBuf,
    secrets: Option<ChatSecrets>,
    run_cap: Option<RunCap>,
    hostname: HostnameLine,
    ask: CoordinatorAsk,
    caps: DriverCaps,
    commands: mpsc::UnboundedReceiver<ChatCommand>,
    frames: Frames,
    /// The window a cancel gives the session ([`AgentRuntime::with_grace`]).
    grace: Duration,
}

impl AgentRuntime {
    /// Whether `step` is a coordinator turn this runtime hosts.
    pub(super) fn hosts_coordinator(&self, step: StepId) -> bool {
        self.live
            .get(&step)
            .is_some_and(|chat| chat.coordinator && !chat.commands.is_closed())
    }

    /// `CoordinatorAsk`'s path: the item's project's coordinator, asked for the item's checklist
    /// (D2: a person's re-ask names no `checklist_of`).
    pub(super) async fn coordinator_ask(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        item: ItemId,
    ) -> Result<Served, StoreError> {
        // Offline is refused before anything is read, as `ChatStart` is.
        backend
            .writer()
            .ok_or_else(|| StoreError::Unreachable(htui_store::DATABASE_UNREACHABLE.to_owned()))?;
        let item = backend
            .item(item)
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "item",
                id: item.to_string(),
            })?;
        let target = CoordinatorTarget::Owner(CoordinatorOwner::Project(item.project_id));
        let ask = CoordinatorAsk::Checklist {
            item: item.id,
            key: item.key,
        };
        self.coordinator_send(backend, replies, addr, target, ask)
            .await
    }

    /// A person's message, or a re-ask, to `target`'s coordinator (S8).
    pub(super) async fn coordinator_send(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        target: CoordinatorTarget,
        ask: CoordinatorAsk,
    ) -> Result<Served, StoreError> {
        let request = match ask {
            CoordinatorAsk::Message(_) => "coordinator_send",
            CoordinatorAsk::Checklist { .. } => "coordinator_ask",
            // A relay is hosted by the run runtime alone; the TUI's own runtime never gets one.
            CoordinatorAsk::Relayed { .. } => "coordinator_send",
        };
        let refuse = |message: String| Ok(Served::Reply(StoreReply::Failed { request, message }));
        let writer = backend
            .writer()
            .ok_or_else(|| StoreError::Unreachable(htui_store::DATABASE_UNREACHABLE.to_owned()))?;
        let Some(root) = self.coordinator_root.clone() else {
            return refuse(
                "htui has no configuration directory: a coordinator turn needs one".to_owned(),
            );
        };

        // S10: the owner and the key it displays under.
        let Some(owner) = resolve_owner(backend, target).await? else {
            return refuse("this workspace has no scope row to hold a coordinator".to_owned());
        };
        let project =
            backend
                .project(owner.project())
                .await?
                .ok_or_else(|| StoreError::NotFound {
                    entity: "project",
                    id: owner.project().to_string(),
                })?;
        let key = KeyQualifier::new([(project.id, project.slug.clone(), Vec::new())])
            .coordinator(project.id);
        let project_settings = backend.project_settings(owner.project()).await?;
        let Some(chosen) = resolve_coordinator(project_settings.as_ref()) else {
            return refuse(format!("{} has {NO_COORDINATOR}", project.slug));
        };

        // The chat's own refusals: a missing, disabled or switched-off agent.
        let summary = backend
            .agents()
            .await?
            .into_iter()
            .find(|summary| summary.agent.id == chosen.agent_id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "agent",
                id: chosen.agent_id.to_string(),
            })?;
        if !summary.agent.enabled {
            return Err(StoreError::Constraint(format!(
                "agent `{}` is disabled",
                summary.agent.name
            )));
        }
        refuse_switched_off(&summary)?;
        let box_id = backend
            .box_info()
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "box",
                id: "this box is not registered".to_owned(),
            })?
            .box_id;
        let user = backend.this_user().await?;
        let driver = self
            .factory
            .driver_for(&summary.agent, summary.on_box.as_ref())
            .map_err(|err| StoreError::Backend(err.to_string()))?;
        let settings: AgentSettings =
            serde_json::from_value(summary.agent.settings.clone()).unwrap_or_default();
        let project_caps = project_caps_for(owner.project(), project_settings.clone())?;
        let secrets = match self.chat_secrets(backend, owner.project()).await? {
            Ok(secrets) => secrets,
            Err(refusal) => return refuse(refusal),
        };
        let times = match backend.app_settings().await {
            Ok(app) => LeaseTimes::from_app(&app),
            Err(err) => {
                tracing::warn!(%err, "app settings unread; the default lease times apply");
                LeaseTimes::from_app(&BTreeMap::new())
            }
        };

        // S8: start, or follow the live turn.
        let spec =
            CoordinatorRunSpec::mint(owner, box_id, user, chosen.agent_id, chosen.model.clone());
        let lease = TurnLease {
            owner: self.lease_owner,
            box_id,
            ttl: times.ttl,
        };
        let mut restarts = 0_u32;
        let mut follow_retries = 0_u32;
        loop {
            match WriteStore::start_coordinator_turn(&writer, &spec, lease, None).await? {
                TurnStart::Started => break,
                TurnStart::Checklisted { .. } => {
                    return refuse("a checklist turn already exists for this run".to_owned());
                }
                TurnStart::Live { run, step, .. } => {
                    let text = match &ask {
                        CoordinatorAsk::Message(text) => text.clone(),
                        CoordinatorAsk::Checklist { key, .. } => checklist_ask(key),
                        CoordinatorAsk::Relayed { from, text } => relayed_ask(from, text),
                    };
                    let text = match FollowUpText::new(text) {
                        Ok(text) => text,
                        Err(err) => return refuse(err.to_string()),
                    };
                    let new = NewFollowUp {
                        id: RunCommandId::new(),
                        run_step_id: step,
                        text,
                        issued_by: user,
                        issued_box: box_id,
                    };
                    match WriteStore::request_follow_up(&writer, new).await? {
                        FollowUpRequest::Queued(_) => {
                            return Ok(Served::Reply(StoreReply::CoordinatorTurn {
                                owner,
                                key,
                                run,
                                step,
                                via: TurnVia::FollowUp,
                            }));
                        }
                        // The turn just ended: a message always opens a turn, so start again. The
                        // old run turns terminal only after its session's `drive` returned and the
                        // finish committed, so wait a beat between the bounded tries.
                        FollowUpRequest::Refused(
                            FollowUpRefusal::SessionEnded | FollowUpRefusal::NotRunning,
                        ) if restarts < FOLLOW_UP_RETRIES => {
                            restarts += 1;
                            tokio::time::sleep(FOLLOW_UP_RETRY_GAP).await;
                        }
                        // The turn has no window yet (it is still starting).
                        FollowUpRequest::Refused(FollowUpRefusal::NotStarted)
                            if follow_retries < FOLLOW_UP_RETRIES =>
                        {
                            follow_retries += 1;
                            tokio::time::sleep(FOLLOW_UP_RETRY_GAP).await;
                        }
                        FollowUpRequest::Refused(why) => return refuse(why.to_string()),
                    }
                }
            }
        }

        // Started: this process hosts the turn.
        let (commands_tx, commands) = mpsc::unbounded_channel();
        let caps = driver.caps();
        let frames = Frames::new(replies.clone(), addr);
        self.live.insert(
            spec.step_id,
            LiveChat {
                commands: commands_tx,
                caps,
                task: None,
                stream: frames.stream.clone(),
                coordinator: true,
            },
        );
        self.started.push(spec.step_id);
        let step_id = spec.step_id;
        frames.accept(StoreReply::CoordinatorTurn {
            owner,
            key,
            run: spec.run_id,
            step: spec.step_id,
            via: TurnVia::Opened,
        });
        let answer = frames.answer(chat_failed);
        let args = TurnArgs {
            writer,
            tools: self.tools.clone(),
            driver,
            summary,
            policy: settings.permission,
            spec,
            lease,
            heartbeat: times.refresh,
            cwd: coordinator_dir(&root, owner.project()),
            secrets,
            run_cap: project_caps.run_micros.map(|micros| RunCap {
                micros,
                grace: self.grace,
                basis: CapBasis::Run,
            }),
            hostname: hostname_line(project_settings.as_ref()),
            ask,
            caps,
            commands,
            frames,
            grace: self.grace,
        };
        Ok(Served::Start {
            step_id,
            task: Box::pin(answering("coordinator", turn_task(args), Some(answer))),
        })
    }

    /// `CoordinatorAnswer`: the step's one open permission request, answered through the write
    /// `AnswerPermission` serves (S8; claim 19: a chat frame carries no `PermissionId`).
    pub(super) async fn coordinator_answer(
        &self,
        backend: &Backend,
        owner: CoordinatorOwner,
        step_id: StepId,
        option_id: &str,
    ) -> Result<StoreReply, StoreError> {
        let writer = backend
            .writer()
            .ok_or_else(|| StoreError::Unreachable(htui_store::DATABASE_UNREACHABLE.to_owned()))?;
        let scope = Scope {
            workspace_id: owner
                .workspace()
                .unwrap_or_else(|| WorkspaceId::from_uuid(uuid::Uuid::nil())),
            project_ids: vec![owner.project()],
        };
        let open = WriteStore::open_permissions(&writer, &scope).await?;
        let Some(waiting) = open
            .into_iter()
            .find(|row| row.permission.run_step_id == step_id)
        else {
            return Ok(StoreReply::Failed {
                request: "coordinator_answer",
                message: NO_PERMISSION_WAITING.to_owned(),
            });
        };
        let user = backend.this_user().await?;
        let box_id = backend
            .box_info()
            .await?
            .map(|info| info.box_id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "box",
                id: "this box".to_owned(),
            })?;
        let permission = waiting.permission.id;
        Ok(
            match WriteStore::answer_permission(&writer, permission, option_id, user, box_id)
                .await?
            {
                AnswerOutcome::Answered => StoreReply::PermissionAnswered { permission },
                AnswerOutcome::Refused(why) => StoreReply::Failed {
                    request: "coordinator_answer",
                    message: why.to_string(),
                },
            },
        )
    }
}

/// S10: the owner `target` names. `None` for a workspace with no scope row.
async fn resolve_owner(
    backend: &Backend,
    target: CoordinatorTarget,
) -> Result<Option<CoordinatorOwner>, StoreError> {
    Ok(match target {
        CoordinatorTarget::Owner(owner) => Some(owner),
        CoordinatorTarget::Scope { workspace, project } => {
            let scope_row = backend.scope_project(workspace).await?;
            match (project, scope_row) {
                (Some(project), Some(row)) if project == row => Some(CoordinatorOwner::Workspace {
                    workspace,
                    scope_row: row,
                }),
                (Some(project), _) => Some(CoordinatorOwner::Project(project)),
                (None, Some(scope_row)) => Some(CoordinatorOwner::Workspace {
                    workspace,
                    scope_row,
                }),
                (None, None) => None,
            }
        }
    })
}

/// One coordinator turn: the scrubber, the opening, then `drive_turn` with its frames forwarded and
/// its commands (`Cancel` only) served; closes with the frames the Chat tab ends on.
async fn turn_task(args: TurnArgs) {
    let TurnArgs {
        writer,
        tools,
        driver,
        summary,
        policy,
        spec,
        lease,
        heartbeat,
        cwd,
        secrets,
        run_cap,
        hostname,
        ask,
        caps,
        mut commands,
        frames,
        grace,
    } = args;
    let owner = spec.owner;

    // R-SEC-2: no project secret reaches the session, but the recorder masks the project's own.
    let scrubber = match secrets {
        None => MinimalScrubber::new(Vec::<String>::new()),
        Some(ChatSecrets { source, project }) => {
            match resolve_project(source.as_deref(), &project).await {
                Ok(resolved) => {
                    let map = resolved
                        .as_ref()
                        .map(|resolved| resolved.as_map().clone())
                        .unwrap_or_default();
                    MinimalScrubber::from_resolved(&map).0
                }
                Err(cause) => {
                    let message = cause.refusal();
                    finish_unopened(&writer, &spec, lease, &message, &mut commands, &frames).await;
                    return;
                }
            }
        }
    };

    let opening = async {
        let reach = WorkerStore::read_reach(&writer, owner.project(), owner.workspace()).await?;
        plan_opening(
            &writer,
            &reach,
            owner,
            lease.box_id,
            spec.agent_id,
            caps,
            &ask,
        )
        .await
        .map_err(|err| StoreError::Backend(err.to_string()))
    }
    .await;
    let opening: TurnOpening = match opening {
        Ok(opening) => opening,
        Err(err) => {
            finish_unopened(
                &writer,
                &spec,
                lease,
                &err.to_string(),
                &mut commands,
                &frames,
            )
            .await;
            return;
        }
    };

    let (ui_tx, mut ui_rx) = mpsc::channel(UI_FRAMES);
    let (cancel, control) = control_channel();
    let host = TurnHost {
        store: &writer,
        tools: tools.as_deref(),
        driver,
        agent: &summary,
        policy,
        box_id: lease.box_id,
        user: spec.started_by,
        lease,
        heartbeat,
        cwd,
        scrubber: &scrubber,
        run_cap,
        hostname,
        ui: Some(ui_tx),
        control,
    };
    let mut cancel_reply: Option<ReplyAddr> = None;
    let mut open = true;
    let outcome = {
        // Boxed: `drive_turn`'s state machine inline would grow this task past the debug stack.
        let mut driving = Box::pin(drive_turn(host, &spec, opening));
        loop {
            tokio::select! {
                biased;
                out = &mut driving => break out,
                Some(frame) = ui_rx.recv() => frames.event(frame),
                command = commands.recv(), if open => match command {
                    Some(ChatCommand::Cancel { reply }) => {
                        cancel_reply = cancel_reply.or(reply);
                        cancel.send_replace(Signal::Cancel { grace });
                    }
                    Some(ChatCommand::Send { reply, .. }) => frames.reply(
                        &reply,
                        StoreReply::Failed {
                            request: "chat_send",
                            message: COORDINATOR_SEND_REFUSED.to_owned(),
                        },
                    ),
                    Some(ChatCommand::Answer { reply, .. }) => frames.reply(
                        &reply,
                        StoreReply::Failed {
                            request: "chat_answer",
                            message: COORDINATOR_ANSWER_REFUSED.to_owned(),
                        },
                    ),
                    // The runtime is gone: end the session rather than leave a child running.
                    None => {
                        open = false;
                        cancel.send_replace(Signal::Cancel { grace });
                    }
                },
            }
        }
    };
    forward(&mut ui_rx, &frames);

    let last_stop = match &outcome {
        TurnOutcome::Done => StopReason::EndTurn,
        TurnOutcome::Cancelled | TurnOutcome::CapExceeded => StopReason::Cancelled,
        TurnOutcome::Failed(message) => {
            frames.failed(message.clone());
            StopReason::EndTurn
        }
        TurnOutcome::Fenced => {
            frames.failed(
                "another process took over this coordinator turn: nothing more is recorded"
                    .to_owned(),
            );
            StopReason::EndTurn
        }
    };
    if outcome == TurnOutcome::CapExceeded {
        frames.failed("stopped: the per-run token cap was reached".to_owned());
    }
    if let Some(reply) = cancel_reply {
        frames.reply(
            &reply,
            StoreReply::Chat(ChatFrame::Ended {
                stop_reason: last_stop,
            }),
        );
    }
    frames.ended(last_stop);
    answer_queued(&mut VecDeque::new(), &mut commands, &frames, last_stop).await;
}

/// Ends a turn that never opened a session (its secrets or its opening did not read): the run
/// closes `failed` under the lease, and the tab hears it.
async fn finish_unopened(
    writer: &Writer,
    spec: &CoordinatorRunSpec,
    lease: TurnLease,
    message: &str,
    commands: &mut mpsc::UnboundedReceiver<ChatCommand>,
    frames: &Frames,
) {
    if let Err(err) = WriteStore::finish_coordinator_turn(
        writer,
        spec.run_id,
        lease.owner,
        RunStatus::Failed,
        Some(message),
    )
    .await
    {
        tracing::error!(%err, "a coordinator turn that never opened could not be closed");
    }
    frames.failed(message.to_owned());
    frames.ended(StopReason::EndTurn);
    answer_queued(&mut VecDeque::new(), commands, frames, StopReason::EndTurn).await;
}
