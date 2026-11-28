//! Promoted steps, serving requests, the sweep of finished tasks and shutdown.

use super::coordinator::{COORDINATOR_ANSWER_REFUSED, COORDINATOR_SEND_REFUSED};
use super::*;
use htui_core::prompt::coordinator::CoordinatorAsk;

impl AgentRuntime {
    /// [`attach_promoted`](Self::attach_promoted)'s body, with `?` for the store's refusals.
    pub(super) async fn bind_promoted(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        promoted: crate::run_worker::Promoted,
    ) -> Result<Served, StoreError> {
        // A follow served ahead of this bind (T7) is this promotion's only if it names its step;
        // taken on every path, so a refusal leaves no stale slot.
        let follow = self
            .pending_follow
            .take()
            .filter(|(step, _)| *step == promoted.step)
            .map(|(_, follow)| follow);
        // A chat that ended on this step before must not make the new one a second entry.
        self.live.retain(|_, chat| !chat.commands.is_closed());
        // Blueprint D185, for the race the run runtime's guard cannot see: two promotions served
        // before either was bound both found no chat live, so both passed `chat_open`. A chat this
        // runtime already holds is the only one — a second session on the same step would be two
        // agents writing one log, and on another step a chat the tab cannot hold — so this one is
        // refused with `ChatLive(None)`'s sentence.
        //
        // The tab reset its view when it read this promotion's `Promoted`, and this address is now
        // the newest `Orch` one from it, which leaves the live chat's own address stale. So the
        // live chat's stream moves here and its acceptance is sent again, after the refusal: the
        // tab is left driving the one session rather than beside a chat it can neither see nor end.
        if let Some(chat) = self.live.values().find(|chat| !chat.commands.is_closed()) {
            chat.stream.hand_over(
                replies,
                addr,
                StoreReply::Failed {
                    request: PROMOTE_STEP,
                    message: htui_orch::EngineError::ChatLive { step: None }.to_string(),
                },
            );
            return Ok(Served::Deferred);
        }
        let crate::run_worker::Promoted {
            run,
            step: step_id,
            project: project_id,
            opening,
        } = promoted;

        let writer = backend
            .writer()
            .ok_or_else(|| StoreError::Unreachable(htui_store::DATABASE_UNREACHABLE.to_owned()))?;
        let box_id = registered_box(backend).await?;
        let summary = backend
            .agents()
            .await?
            .into_iter()
            .find(|summary| summary.agent.id == opening.agent_id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "agent",
                id: opening.agent_id.to_string(),
            })?;
        if !summary.agent.enabled {
            return Err(StoreError::Constraint(format!(
                "agent `{}` is disabled",
                summary.agent.name
            )));
        }
        // MOD-23 review L-3: a promotion is a chat on this box, so the per-box switch gates it the
        // way it gates `ChatStart`. Offline, `CacheStore::agents` answers `user_off: false`
        // because `agent_box` is not mirrored — but an offline backend has no writer and was
        // refused above.
        refuse_switched_off(&summary)?;
        let driver = self
            .factory
            .driver_for(&summary.agent, summary.on_box.as_ref())
            .map_err(|err| StoreError::Backend(err.to_string()))?;
        let settings: AgentSettings =
            serde_json::from_value(summary.agent.settings.clone()).unwrap_or_default();
        let project_settings = backend.project_settings(project_id).await?;
        let project_caps = project_caps_for(project_id, project_settings.clone())?;
        // MOD-10 D12: a column fault refuses here, before the log is read or a lease opened.
        let secrets = match self.chat_secrets(backend, project_id).await? {
            Ok(secrets) => secrets,
            Err(refusal) => {
                return Ok(Served::Reply(StoreReply::Failed {
                    request: PROMOTE_STEP,
                    message: refusal,
                }));
            }
        };
        let quota_latch = quota_latch_for(&summary.agent, box_id, settings.quota.source);
        let Some(tail) = writer.step_events(step_id).await? else {
            return Ok(Served::Reply(StoreReply::Failed {
                request: PROMOTE_STEP,
                message: "the step's log is not on this box".to_owned(),
            }));
        };

        // MOD-11 D11, OQ-8: the step's own item and the kind its run's snapshot names, unleased
        // (a promoted step's park released the walk's lease).
        let lease = match &self.tools {
            Some(tools) => {
                let (item_id, output_kind) = promoted_output(&writer, run, step_id).await;
                Some(open_chat_lease(
                    tools.as_ref(),
                    ToolScope {
                        run_id: run,
                        step_id,
                        project_id,
                        // MOD-112 M1 D1: chats read every workspace of their project (PRD).
                        workspace_id: None,
                        item_id,
                        box_id,
                        work_box_id: box_id,
                        user: backend.this_user().await?,
                        fence: htui_core::store::StepFence::Unleased,
                        output_kind,
                        hostname: hostname_line(project_settings.as_ref()),
                        command_queue: false,
                        cwd: opening.cwd.clone(),
                        extra_dirs: Vec::new(),
                        transport: summary.agent.transport,
                        toolbox_writes: false,
                        coordinator: None,
                    },
                )?)
            }
            None => None,
        };
        let policy = chat_policy(settings.permission, lease.as_ref());
        let (resume, opening_text, fallback) = match opening.path {
            // Review M-1: a resume whose handoff could not be built has no fallback.
            OpeningPath::Resume {
                session_ref,
                text,
                fallback,
            } => (
                Some(session_ref.clone()),
                text,
                fallback.map(|handoff| ResumeFallback {
                    session_ref,
                    handoff: handoff.text,
                }),
            ),
            OpeningPath::Handoff { text, .. } => (None, text, None),
        };
        let spec = SessionSpec {
            agent_id: opening.agent_id,
            step_id,
            cwd: opening.cwd,
            extra_dirs: opening.extra_dirs,
            env: BTreeMap::new(),
            model: opening
                .model
                .or_else(|| summary.agent.default_model.clone()),
            tools: ToolExposure::default(),
            mcp: lease.iter().map(|lease| lease.spec.clone()).collect(),
            permission: policy.clone(),
            retain_raw: std::env::var(KEEP_RAW_ENV).is_ok_and(|value| value == "1"),
            resume,
            budget_micros: project_caps.run_micros,
            prompt: lease.as_ref().and_then(|lease| lease.prompt.clone()),
            place: None,
        };

        let (commands_tx, commands_rx) = mpsc::unbounded_channel();
        let caps = driver.caps();
        // The stream opens at the follow's address when one arrived first: the promotion's own
        // is an `Orch` one, which any later `Orch` request from the tab supersedes.
        let frames = Frames::new(replies.clone(), follow.unwrap_or(addr));
        self.live.insert(
            step_id,
            LiveChat {
                commands: commands_tx,
                caps,
                task: None,
                stream: frames.stream.clone(),
                coordinator: false,
            },
        );
        self.started.push(step_id);

        let answer = frames.answer(chat_failed);
        let args = ChatArgs {
            driver,
            writer,
            binding: ChatBinding::Promoted {
                step_id,
                tail,
                fallback,
            },
            spec,
            prompt: opening_text,
            policy,
            caps,
            commands: commands_rx,
            frames,
            grace: self.grace,
            reprobe: None,
            project_caps,
            quota_latch,
            lease,
            mode: ChatMode::Conversation,
            secrets,
        };
        Ok(Served::Start {
            step_id,
            task: Box::pin(answering("chat", run_chat(args), Some(answer))),
        })
    }

    /// MOD-10 D12 (blueprint B.10): `project_id`'s secret columns, checked on the serve arm. The
    /// inner `Ok` is `None` for a provider-less project and the chat task's [`ChatSecrets`] for a
    /// provider one; the inner `Err` is a column fault's `secrets_refused: …` sentence. No I/O
    /// beyond the project row: the resolution itself is the chat task's (blueprint A-12, `R-NF-3`).
    pub(super) async fn chat_secrets(
        &self,
        backend: &Backend,
        project_id: ProjectId,
    ) -> Result<Result<Option<ChatSecrets>, String>, StoreError> {
        let project = backend
            .project(project_id)
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "project",
                id: project_id.to_string(),
            })?;
        Ok(match project_scope(&project) {
            Ok(None) => Ok(None),
            Ok(Some(_)) => Ok(Some(ChatSecrets {
                source: self.secrets.clone(),
                project,
            })),
            Err(cause) => Err(cause.refusal()),
        })
    }

    /// Serves one request the agent runtime owns: the four chat variants, `ProbeAgents`, and
    /// MOD-20's three install variants.
    ///
    /// # Panics
    ///
    /// Never: a request this runtime does not own is answered with a `Failed` naming it rather
    /// than by panicking, because the worker's match is the only caller and a widened enum should
    /// not become a crash.
    ///
    /// A registration probe deferred by a held claim starts **after** the request is answered
    /// (MOD-179 M1 R1b), so the request that would have taken the claim — a confirm the user
    /// just pressed `y` for — is not refused by a probe that started a moment earlier.
    pub async fn serve(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        envelope: &RequestEnvelope,
    ) -> Served {
        let served = self.serve_request(backend, replies, envelope).await;
        self.resume_registration(backend, replies);
        served
    }

    /// [`serve`](Self::serve)'s answer, before a deferred registration probe is looked at.
    pub(super) async fn serve_request(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        envelope: &RequestEnvelope,
    ) -> Served {
        self.sweep_finished();

        let addr = ReplyAddr {
            seq: envelope.seq,
            origin: envelope.origin.clone(),
        };
        match &envelope.request {
            StoreRequest::ChatStart {
                project_id,
                agent_id,
                model,
                prompt,
            } => {
                match self
                    .start(
                        backend,
                        replies,
                        addr,
                        *project_id,
                        *agent_id,
                        model.clone(),
                        Opening::Chat(prompt.clone()),
                    )
                    .await
                {
                    Ok(started) => started,
                    Err(err) => Served::Reply(failed("chat_start", &err)),
                }
            }
            // MOD-55 P1: a help turn is a chat `start` in help mode, with the row's default model
            // (PRD D1). Every refusal a chat has is a help's too, answered under its own name.
            StoreRequest::EditHelp {
                project_id,
                agent_id,
                prompt,
            } => {
                match self
                    .start(
                        backend,
                        replies,
                        addr,
                        *project_id,
                        *agent_id,
                        None,
                        Opening::Help(prompt.clone()),
                    )
                    .await
                {
                    Ok(started) => started,
                    Err(err) => Served::Reply(failed(EDIT_HELP, &err)),
                }
            }
            // MOD-118 M3 D4: a rewrite is a help turn on the light model's agent and model. No
            // light model answers `Failed` with nothing started; every refusal `start` has is the
            // rewrite's too, answered under its own name.
            StoreRequest::RequirementRewrite { project_id, prompt } => {
                let light = match backend.app_settings().await {
                    Ok(app) => resolve_light_model(&app),
                    Err(err) => return Served::Reply(failed(REQUIREMENT_REWRITE, &err)),
                };
                let Some(light) = light else {
                    return Served::Reply(StoreReply::Failed {
                        request: REQUIREMENT_REWRITE,
                        message: NO_LIGHT_MODEL.to_owned(),
                    });
                };
                match self
                    .start(
                        backend,
                        replies,
                        addr,
                        *project_id,
                        light.agent_id,
                        Some(light.model),
                        Opening::Rewrite(prompt.clone()),
                    )
                    .await
                {
                    Ok(started) => started,
                    Err(err) => Served::Reply(failed(REQUIREMENT_REWRITE, &err)),
                }
            }
            // MOD-136 M3 S8: a coordinator turn takes its messages and answers through its own
            // requests; the chat's two are refused for its step.
            StoreRequest::ChatSend { step_id, .. } if self.hosts_coordinator(*step_id) => {
                Served::Reply(StoreReply::Failed {
                    request: "chat_send",
                    message: COORDINATOR_SEND_REFUSED.to_owned(),
                })
            }
            StoreRequest::ChatAnswer { step_id, .. } if self.hosts_coordinator(*step_id) => {
                Served::Reply(StoreReply::Failed {
                    request: "chat_answer",
                    message: COORDINATOR_ANSWER_REFUSED.to_owned(),
                })
            }
            StoreRequest::ChatSend { step_id, text } => self.command(
                *step_id,
                "chat_send",
                ChatCommand::Send {
                    text: text.clone(),
                    reply: addr,
                },
            ),
            StoreRequest::ChatAnswer {
                step_id,
                request_id,
                answer,
            } => self.command(
                *step_id,
                "chat_answer",
                ChatCommand::Answer {
                    request_id: request_id.clone(),
                    answer: answer.clone(),
                    reply: addr,
                },
            ),
            StoreRequest::CoordinatorSend { target, text } => {
                let ask = CoordinatorAsk::Message(text.clone());
                match self
                    .coordinator_send(backend, replies, addr, *target, ask)
                    .await
                {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed("coordinator_send", &err)),
                }
            }
            StoreRequest::CoordinatorAsk { item } => {
                match self.coordinator_ask(backend, replies, addr, *item).await {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed("coordinator_ask", &err)),
                }
            }
            StoreRequest::CoordinatorAnswer {
                owner,
                step_id,
                option_id,
            } => match self
                .coordinator_answer(backend, *owner, *step_id, option_id)
                .await
            {
                Ok(reply) => Served::Reply(reply),
                Err(err) => Served::Reply(failed("coordinator_answer", &err)),
            },
            StoreRequest::ChatCancel { step_id } => self.command(
                *step_id,
                "chat_cancel",
                ChatCommand::Cancel { reply: Some(addr) },
            ),
            StoreRequest::ChatFollow { step_id } => {
                self.follow(*step_id, addr);
                Served::Deferred
            }
            StoreRequest::ProbeAgents => match self.probe(backend, replies, addr).await {
                Ok(served) => served,
                Err(err) => Served::Reply(failed("probe_agents", &err)),
            },
            StoreRequest::ProbeBox => match self.probe_box(backend, replies, addr).await {
                Ok(served) => served,
                Err(err) => Served::Reply(failed("probe_box", &err)),
            },
            StoreRequest::ProbeTarget(id) => {
                match self.probe_target(backend, replies, addr, *id).await {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed(PROBE_TARGET, &err)),
                }
            }
            StoreRequest::SetToolPaths { agent_id, paths } => {
                match self
                    .set_tool_paths(backend, replies, addr, *agent_id, paths)
                    .await
                {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed(SET_TOOL_PATHS, &err)),
                }
            }
            StoreRequest::PromptPreview {
                item,
                template_name,
                scope,
            } => self.preview(
                backend,
                replies,
                addr,
                *item,
                template_name.clone(),
                scope.clone(),
            ),
            StoreRequest::InstallPlan { agent_id } => {
                match self.install_plan(backend, replies, addr, *agent_id).await {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed("install_plan", &err)),
                }
            }
            StoreRequest::InstallConfirm { plan } => {
                match self
                    .install_confirm(backend, replies, addr, plan.clone())
                    .await
                {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed("install_confirm", &err)),
                }
            }
            StoreRequest::InstallCancel => self.install_cancel(),
            // MOD-131 M4 P58: an install on a target, under the same claim and cancel.
            StoreRequest::TargetInstallPlan { target, agent_id } => {
                match self
                    .target_install_plan(backend, replies, addr, *target, *agent_id)
                    .await
                {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed("target_install_plan", &err)),
                }
            }
            StoreRequest::TargetInstallConfirm { plan } => {
                match self
                    .target_install_confirm(backend, replies, addr, plan.clone())
                    .await
                {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed("target_install_confirm", &err)),
                }
            }
            StoreRequest::ToolInstallPlan { key } => {
                match self
                    .tool_install_plan(backend, replies, addr, key.clone())
                    .await
                {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed("tool_install_plan", &err)),
                }
            }
            StoreRequest::ToolInstallConfirm { plan } => {
                match self
                    .tool_install_confirm(backend, replies, addr, plan.clone())
                    .await
                {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed("tool_install_confirm", &err)),
                }
            }
            StoreRequest::ToolVersions { refresh } => {
                match self.tool_versions(replies, addr, *refresh) {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed(TOOL_VERSIONS, &err)),
                }
            }
            StoreRequest::BundleReadiness { refresh } => {
                match self.bundle_readiness(backend, replies, addr, *refresh) {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed(BUNDLE_READINESS, &err)),
                }
            }
            StoreRequest::UpdateComponentCatalogue => {
                match self.catalogue_update(backend, replies, addr) {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed(component_kind_settings::UPDATE_NAME, &err)),
                }
            }
            // MOD-117 M3 D10: the component host's five, each in a task of its own.
            StoreRequest::ComponentStatus(workspace) => {
                let workspace = *workspace;
                self.component_task::<0, _>(
                    backend,
                    replies,
                    addr,
                    move |host, writer, this_box| {
                        Box::pin(async move {
                            host.status(&writer, workspace, this_box)
                                .await
                                .map(|read| StoreReply::ComponentStatus(Box::new(read)))
                        })
                    },
                )
                .await
            }
            StoreRequest::StartComponent { component, project } => {
                let (component, project) = (*component, *project);
                self.component_task::<1, _>(
                    backend,
                    replies,
                    addr,
                    move |host, writer, this_box| {
                        Box::pin(async move {
                            host.start(&writer, component, project, this_box)
                                .await
                                .map(|toggled| StoreReply::ComponentToggled(Box::new(toggled)))
                        })
                    },
                )
                .await
            }
            StoreRequest::StopComponent { component, project } => {
                let (component, project) = (*component, *project);
                self.component_task::<2, _>(
                    backend,
                    replies,
                    addr,
                    move |host, writer, this_box| {
                        Box::pin(async move {
                            host.stop(&writer, component, project, this_box)
                                .await
                                .map(|toggled| StoreReply::ComponentToggled(Box::new(toggled)))
                        })
                    },
                )
                .await
            }
            // D12: by label, so no database is needed and it is served offline too.
            StoreRequest::RetireComponents(retire) => {
                let retire = *retire;
                self.offline_component_task::<3, _>(replies, addr, move |host| {
                    Box::pin(async move {
                        Ok(StoreReply::ComponentsRetired(Box::new(
                            host.retire(&retire).await,
                        )))
                    })
                })
            }
            StoreRequest::SyncComponentSecrets(sync) => {
                let sync = *sync;
                self.component_task::<4, _>(backend, replies, addr, move |host, writer, _| {
                    Box::pin(async move {
                        host.sync_secrets(&writer, &sync)
                            .await
                            .map(|report| StoreReply::ComponentSecretsSynced(Box::new(report)))
                    })
                })
                .await
            }
            StoreRequest::AuthStart { agent_id } => {
                match self.auth_start(backend, replies, addr, *agent_id).await {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed("auth_start", &err)),
                }
            }
            StoreRequest::AuthChoose { choice } => self.auth_command(
                "auth_choose",
                AuthCommand::Choose {
                    choice: choice.clone(),
                    reply: addr,
                },
            ),
            StoreRequest::AuthOpen { url } => self.auth_command(
                "auth_open",
                AuthCommand::Open {
                    url: url.clone(),
                    reply: addr,
                },
            ),
            // A wiped copy: the envelope's own is wiped when the loop drops the envelope.
            StoreRequest::AuthDeliver { url } => self.auth_command(
                "auth_deliver",
                AuthCommand::Deliver {
                    url: url.clone(),
                    reply: addr,
                },
            ),
            StoreRequest::AuthCancel => self.auth_cancel(),
            StoreRequest::CheckSecretProvider => self.check_provider(replies, addr),
            StoreRequest::CheckSecretScope { project } => {
                match self.check_scope(backend, replies, addr, *project).await {
                    Ok(served) => served,
                    Err(err) => Served::Reply(failed(CHECK_SECRET_SCOPE, &err)),
                }
            }
            other => Served::Reply(StoreReply::Failed {
                request: other.name(),
                message: "not a chat request".to_owned(),
            }),
        }
    }

    /// Forgets every task that has finished, so a finished one holds no claim (blueprint D27).
    ///
    /// Run before [`serve`](Self::serve) looks anything up and before
    /// [`on_online`](Self::on_online) asks for the claim.
    pub(super) fn sweep_finished(&mut self) {
        // A finished chat leaves its entry behind; sweep before anything looks one up, so a second
        // chat on a finished step is a start and not a "no live chat".
        self.live.retain(|_, chat| !chat.commands.is_closed());
        // The same sweep for the tasks that answer their own request: a probe that has answered is
        // not a probe still running, and `background_len` is what a test reads.
        self.background.retain(|entry| !entry.task().is_finished());
        // And for the right to cancel a preview, which must not outlive the task it names: an
        // origin whose preview has answered has nothing left to supersede (review finding M3).
        self.previews.retain(|_, preview| !preview.is_finished());
        // And for the install claim, which is one deep: an install that has answered must not go
        // on refusing the next `i` (blueprint H-10).
        self.install.take_if(|live| live.task.is_finished());
        // And for the login claim, which is one deep for the same reason. Dropping the value here
        // is also what releases its `ReprobeClaim`: a finished flow must not go on excluding the
        // chat re-probe of its own row (blueprint H-25).
        self.auth.take_if(|live| live.task.is_finished());
        // And for the box probe, one deep too (MOD-7 D27): a probe that has answered must not go on
        // refusing an install, a login or the next registration probe.
        self.box_probe.take_if(|task| task.is_finished());
        // And for the target probe's slot (MOD-44 M3, P39).
        self.target_probe.take_if(|task| task.is_finished());
    }

    /// The env and hardware a probe resolves through: the injected ones when a test gave them
    /// (blueprint D35), else [`ProbeEnv::host`] over the working directory and
    /// [`SystemHardware::host`].
    pub(super) fn probe_env(&self) -> Result<(ProbeEnv, Arc<dyn HardwareSource>), StoreError> {
        if let (Some(env), Some(hardware)) = (&self.probe_env, &self.hardware) {
            return Ok((env.clone(), Arc::clone(hardware)));
        }
        let cwd = std::env::current_dir().map_err(|err| {
            StoreError::Backend(format!("this process has no working directory: {err}"))
        })?;
        Ok((ProbeEnv::host(cwd), Arc::new(SystemHardware::host())))
    }

    /// Cancels every live chat and waits for it, then gives up on stragglers.
    ///
    /// Called when the UI is gone. Without it the runtime drops every session task at its first
    /// await and the agent processes are orphaned (`docs/ANA-4.md` §11 criterion 11).
    ///
    /// Background tasks are aborted rather than awaited, after the chats are down: a probe's child
    /// dies with the guard the handshake holds it in, and reaping it at process exit buys nothing
    /// but a wait on a handshake nobody will read.
    ///
    /// **The install is cancelled before it is aborted**, and it is the one place shutdown does
    /// more than `abort()` (blueprint P-3). `JoinHandle::abort` drops a future at its next await
    /// and does nothing at all to the `spawn_blocking` thread an unpack runs on, so a shutdown
    /// mid-unpack would leave a thread writing into `.staging/` after the runtime is gone. The
    /// token is what that thread checks between entries (hazard H-8); the abort is what stops the
    /// async half from waiting on it.
    pub async fn shutdown(&mut self, grace: Duration) {
        for (step, chat) in self.live.drain() {
            let _ = chat.commands.send(ChatCommand::Cancel { reply: None });
            let Some(task) = chat.task else { continue };
            if tokio::time::timeout(grace * 2, task).await.is_err() {
                tracing::warn!(%step, "a chat did not end within the grace window");
            }
        }
        if let Some(live) = self.install.take() {
            // Cancelled, then given the same bounded window a chat gets, and only then aborted.
            // The task's own cleanup is what removes a partial `.staging/` entry (blueprint H-6),
            // and `abort()` cannot run it — nor can it stop the `spawn_blocking` unpack at all
            // (P-3), so an immediate abort leaves residue for the next install's hourly sweep.
            live.cancel.cancel();
            if tokio::time::timeout(grace * 2, live.task).await.is_err() {
                tracing::warn!(
                    subject = %live.subject,
                    "an install did not end within the grace window; its staging entry waits for the next sweep"
                );
            }
        }
        if let Some(live) = self.auth.take() {
            // The same arm, for the same reason and one more: the flow's child is an adapter with
            // an open loopback listener waiting for an OAuth redirect, and only the task's own
            // exit runs `ChildGuard::kill_and_reap` (MOD-21 D12). The token is what gets it there.
            live.cancel.cancel();
            if tokio::time::timeout(grace * 2, live.task).await.is_err() {
                tracing::warn!(
                    agent = %live.agent_id,
                    "a login did not end within the grace window"
                );
            }
        }
        self.previews.clear();
        for entry in std::mem::take(&mut self.background) {
            entry.into_task().abort();
        }
        // MOD-7 D27: the box probe is aborted like the agent probe; each version child dies with
        // its `ChildGuard`, and a probe cut short recorded nothing, so the next launch retries.
        if let Some(task) = self.box_probe.take() {
            task.abort();
        }
        // MOD-44 M3 P39: an aborted target probe's docker children die with their guards, and its
        // probe container is removed from a task of its own (`probe_target_within` step 8).
        if let Some(task) = self.target_probe.take() {
            task.abort();
        }
    }
}
