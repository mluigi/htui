//! The request verbs: probes, tool paths, preview, checks, installs, auth, tool versions,
//! readiness, catalogue and components.

use super::*;

impl AgentRuntime {
    /// The [`StoreRequest::ProbeAgents`] path (MOD-2 D52, D53).
    ///
    /// In this order, and **before anything is spawned**: the writer, because probing costs
    /// process spawns and a probe with nowhere to write its result would pay them to throw the
    /// answer away; then the box, because `agent_box` has no primary key without one; then the
    /// registry and the working directory the probe resolves relative to. Only then does the task
    /// start, and from that point on it answers the request itself.
    pub(super) async fn probe(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
    ) -> Result<Served, StoreError> {
        // MOD-21 D19, the third holder of one claim: a login ends by re-probing its row, and a
        // probe writes one for every row — including that one. The sentence names the row so the
        // status line says what to wait for.
        if let Some(live) = &self.auth {
            return Err(StoreError::Backend(format!(
                "a login is running for agent {}; probe once it has finished",
                live.agent_id
            )));
        }
        // The other half of `claim_is_free`'s rule: an install's re-probe writes `agent_box` for
        // its row, and a probe writes one for every row. Whichever started first, running them
        // together races on the same row, so each refuses while the other holds the box.
        if let Some(live) = &self.install {
            return Err(StoreError::Backend(format!(
                "an install is running for {}; probe once it has finished",
                live.subject
            )));
        }
        // MOD-66 D8: a tool-paths write is probing and writing one row, and this probe writes
        // every row. It is the one background writer consulted here: `r` beside a chat's
        // staleness re-probe stays allowed, as before.
        if let Some(agent_id) = self.background.iter().find_map(Background::tool_paths) {
            return Err(StoreError::Backend(tool_paths_running(agent_id)));
        }
        // MOD-7 D27: a box probe is already probing every row on this box.
        if self.box_probe_running() {
            return Err(StoreError::Backend(BOX_PROBE_RUNNING.to_owned()));
        }
        // An offline backend hands out no writer (MOD-25), so a probe off the server is refused
        // with plan D52's sentence. It is checked here rather than discovered on the write,
        // because by then the spawns have happened.
        let writer = backend.writer().ok_or_else(|| {
            StoreError::Unreachable(htui_store::REGISTRY_ON_SERVER_ONLY.to_owned())
        })?;
        let box_id = backend
            .box_info()
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "box",
                id: "this box is not registered".to_owned(),
            })?
            .box_id;
        let agents = backend.agents().await?;
        // Blueprint D35: the injected env when a test gave one, else this process's own.
        let (env, _) = self.probe_env()?;

        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(probe_agents_failed);
        self.background
            .push(Background::writing(tokio::spawn(answering(
                "agent probe",
                run_probe(ProbeArgs {
                    writer,
                    box_id,
                    agents,
                    env,
                    frames,
                }),
                Some(answer),
            ))));
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::SetToolPaths`] path (MOD-66 D7–D9). Every refusal but one comes
    /// **before anything is spawned**, in `auth_start`'s order (B6): writer (offline:
    /// `REGISTRY_ON_SERVER_ONLY`), registered box, the box claim, this row's re-probe claim, the
    /// row exists, it is `enabled`, its `launch` parses and declares a tool ([`LITERAL_LAUNCH`],
    /// the form's sentence), every key is a tool its `discovery.tools` declares, and every value
    /// passes [`parse_tool_path`]. A store refusal is
    /// an `Err`. A refused field is `Ok(Served::Reply(Failed))` carrying its own sentence, never
    /// behind a `StoreError` prefix (MOD-23 D250's precedent).
    ///
    /// Awaited on the loop's arm: `box_info()` and `agents()`, the same class of cost the probe's
    /// and the login's arms already pay (`R-NF-3`). The one refusal that is not here is `is_file`:
    /// it is filesystem I/O that a hung mount can stall, so [`run_tool_paths`] makes it, with the
    /// claims already held, and answers the same `Failed` (review L1). The probe runs in that
    /// task too, which holds the row's re-probe claim to its end (D8, H-10).
    pub(super) async fn set_tool_paths(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        agent_id: AgentId,
        paths: &BTreeMap<String, String>,
    ) -> Result<Served, StoreError> {
        let writer = recording_writer(backend)?;
        let box_id = registered_box(backend).await?;
        self.claim_is_free()?;
        // D8: `claim_is_free` cannot see a chat's D60 re-probe, which runs inside the chat task.
        // The row's claim can, and it is moved into the task so it is held until the write lands.
        let claim = self
            .reprobe_claims
            .claim((agent_id, box_id))
            .ok_or_else(|| {
                StoreError::Backend(format!(
                    "a re-probe is running for agent {agent_id}; try again in a moment"
                ))
            })?;
        let agent = row_for(backend, agent_id).await?.agent;
        if !agent.enabled {
            return refuse_tool_paths(format!(
                "`{}` is disabled in the registry; nothing to set a path for",
                agent.name
            ));
        }
        // No serde text: it can quote an `env` value (`R-SEC-2`, the `checked_launch` rule).
        let Ok(launch) = AgentLaunch::deserialize(&agent.launch) else {
            return refuse_tool_paths(format!(
                "`{}`'s launch does not parse; nothing declares a tool",
                agent.name
            ));
        };
        let declared = launch
            .discovery
            .map(|discovery| discovery.tools)
            .unwrap_or_default();
        // D10: no `${tool}` to give a path, so not even an empty map is written (review N4).
        if declared.is_empty() {
            return refuse_tool_paths(LITERAL_LAUNCH.to_owned());
        }
        // `BTreeMap` order, so the first refusal is the same one every time.
        let mut checked = BTreeMap::new();
        for (tool, text) in paths {
            if !declared.contains_key(tool) {
                return refuse_tool_paths(format!(
                    "`{tool}` is not a tool `{}` declares",
                    agent.name
                ));
            }
            let path = match parse_tool_path(tool, text) {
                Ok(path) => path,
                Err(sentence) => return refuse_tool_paths(sentence),
            };
            checked.insert(tool.clone(), path);
        }
        // Blueprint D35: the injected env when a test gave one, else this process's own.
        let (env, _) = self.probe_env()?;

        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(tool_paths_failed);
        self.background.push(Background::writing_tool_paths(
            tokio::spawn(answering(
                "tool paths",
                run_tool_paths(ToolPathsArgs {
                    backend: backend.clone(),
                    writer,
                    box_id,
                    agent,
                    paths: checked,
                    env,
                    frames,
                    claim,
                }),
                Some(answer),
            )),
            agent_id,
        ));
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::ProbeBox`] path (MOD-7 D11): the registration probe without the
    /// "needs a probe" decision.
    ///
    /// Every refusal is here, **before anything is spawned**, and answered as a `Failed` at the
    /// requester's own address (blueprint D25): no writer (offline), no box row, a claim held, no
    /// env. From the spawn on, the task answers once with [`StoreReply::BoxProbed`].
    pub(super) async fn probe_box(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
    ) -> Result<Served, StoreError> {
        // Since MOD-25 an offline backend answers `None` here: the registry is on the server.
        let writer = backend.writer().ok_or_else(|| {
            StoreError::Unreachable(htui_store::REGISTRY_ON_SERVER_ONLY.to_owned())
        })?;
        registered_box(backend).await?;
        self.claim_is_free()?;
        let (env, hardware) = self.probe_env()?;

        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(box_probe_failed);
        self.box_probe = Some(tokio::spawn(answering(
            "box probe",
            run_box_probe(BoxProbeArgs {
                backend: backend.clone(),
                writer,
                env,
                hardware,
                decide: false,
                frames,
            }),
            Some(answer),
        )));
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::ProbeTarget`] path (MOD-44 M3, P39).
    ///
    /// Every refusal is here, **before anything is spawned**, in this order: no writer (offline,
    /// `REGISTRY_ON_SERVER_ONLY`), an unregistered box, another target probe running
    /// ([`TARGET_PROBE_RUNNING`]), an unknown or retired target (the store's sentence), a kind
    /// other than docker, ssh or ssh_docker ([`probe_kind_refused`], or for `enrolled` the sentence that its own
    /// worker probes it), a docker target whose
    /// machine is another box ([`target_elsewhere`](crate::target_settings::target_elsewhere)).
    /// An ssh or ssh_docker target is probed from any box (MOD-131 D1). From the spawn on, the
    /// task answers once with [`StoreReply::TargetProbed`].
    pub(super) async fn probe_target(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        id: htui_core::model::TargetId,
    ) -> Result<Served, StoreError> {
        use htui_agent::docker::container::DockerProgram;
        use htui_core::model::TargetKind;

        let writer = backend.writer().ok_or_else(|| {
            StoreError::Unreachable(htui_store::REGISTRY_ON_SERVER_ONLY.to_owned())
        })?;
        let here = registered_box(backend).await?;
        if self.target_probe_running() {
            return Err(StoreError::Backend(TARGET_PROBE_RUNNING.to_owned()));
        }
        // MOD-131 M4 P58: a target install ends with this very probe of its target.
        if self.target_install_running() {
            return Err(StoreError::Backend(TARGET_INSTALL_RUNNING.to_owned()));
        }
        let target = writer.target(id).await?;
        if target.retired_at.is_some() {
            return Err(StoreError::Constraint(
                htui_core::store::traits::target_retired(&target.name),
            ));
        }
        let program = match target.kind {
            TargetKind::Docker => {
                let boxes = box_rows(&writer).await?;
                if let Some(host) = target_place(&target, &boxes)
                    .1
                    .filter(|host| host.id != here)
                {
                    return Err(StoreError::Constraint(
                        crate::target_settings::target_elsewhere(&target.name, &host.hostname),
                    ));
                }
                TargetProgram::Docker(match &self.docker_cli {
                    Some(cli) => DockerProgram::At(cli.clone()),
                    None => DockerProgram::OnPath(self.probe_env()?.0),
                })
            }
            // MOD-131 D1: any box drives an ssh or ssh_docker target, so its binding is not
            // asked.
            TargetKind::Ssh | TargetKind::SshDocker => self.ssh_target_program(target.kind)?,
            TargetKind::Local => {
                return Err(StoreError::Constraint(probe_kind_refused(&target.name)));
            }
            // MOD-47 M3 D5: the TUI cannot reach the box; its own worker probes it.
            TargetKind::Enrolled => {
                return Err(StoreError::Constraint(
                    htui_core::model::target::enrolled_probes_itself(&target.name),
                ));
            }
        };

        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(target_probe_failed);
        self.target_probe = Some(tokio::spawn(answering(
            "target probe",
            run_target_probe(TargetProbeArgs {
                backend: backend.clone(),
                writer,
                here,
                target: id,
                program,
                frames,
            }),
            Some(answer),
        )));
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::PromptPreview`] path (MOD-2 D102, D103, D109).
    ///
    /// The probe's shape with one refusal instead of four, and **before anything is spawned**: an
    /// offline backend has no `prompt_template` row to render — `prompt_template`, `skill*` and
    /// `box_tool` are all outside the mirror — so the task could only fail on its first read
    /// (blueprint H-16). Plan D109 makes that the product's direction rather than a milestone
    /// expedient: `htui` is an online-only program, and the sentence names the real reason.
    ///
    /// **One preview per origin runs at a time** (review finding M3). A selection change issues six
    /// reads and this is the expensive one, so holding `j` used to leave a task per row alive to the
    /// end — eight store reads and an assembly each, against an eight-connection pool — for replies
    /// the shell's staleness index had already decided to drop. The newest request from an origin
    /// aborts that origin's previous one instead. Keyed per origin because two origins can each be
    /// waiting on a preview and neither supersedes the other.
    ///
    /// Not `async` and not fallible: the two things it does are a `match` and a `tokio::spawn`, so
    /// the worker's `select!` arm returns having awaited nothing at all (`R-NF-3`). The clone is a
    /// snapshot of the backend, not the backend: it cannot perform the swap the worker owns
    /// (blueprint E-10), and one that outlives a swap fails on its own arm and exits (H-17).
    pub(super) fn preview(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        item: ItemId,
        template_name: Option<String>,
        scope: Scope,
    ) -> Served {
        if matches!(backend, Backend::Offline { .. }) {
            return Served::Reply(failed(
                crate::store_worker::PROMPT_PREVIEW,
                &StoreError::Unreachable(crate::preview::offline_refusal().to_owned()),
            ));
        }
        let origin = addr.origin.clone();
        let answer = Answer::at(replies.clone(), addr.clone(), preview_failed);
        let task = tokio::spawn(answering(
            "prompt preview",
            crate::preview::run_preview(
                backend.clone(),
                item,
                template_name,
                scope,
                replies.clone(),
                addr,
            ),
            Some(answer),
        ));
        // The previous preview for this origin, if it is still running, is work whose answer the
        // staleness index is already committed to dropping (review finding M3). Aborting is safe at
        // any await point the task is parked on: `run_preview` only reads — plan D102's "the preview
        // writes nothing" — so there is no half-finished row to leave behind, and the reply it would
        // have sent is one nobody would have rendered.
        if let Some(superseded) = self.previews.insert(origin, task.abort_handle()) {
            superseded.abort();
        }
        self.background.push(Background::reading(task));
        Served::Deferred
    }

    /// The [`StoreRequest::CheckSecretProvider`] path (MOD-10 M4 D5): the preview's shape.
    ///
    /// With no source (`--demo`, blueprint A-5; a runtime never given one) it answers `Failed`
    /// with [`NO_SOURCE_TO_CHECK`] at once. Otherwise a spawned task asks the shared source for its
    /// provider and the provider for its health — a status GET and a **fresh login**, which can
    /// latch the shared provider exactly as a refused walk does (M2 D5) — and answers once with
    /// [`SecretCheck::Provider`], carrying the keyring-write generation that provider was built at
    /// (R1 L-1). The task writes no `agent_box` row, so it is a
    /// [`Background::reading`]: swept, awaited by `finish_background`, aborted by `shutdown`.
    pub(super) fn check_provider(
        &mut self,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
    ) -> Served {
        let Some(source) = self.secrets.clone() else {
            return Served::Reply(StoreReply::Failed {
                request: CHECK_SECRET_PROVIDER,
                message: NO_SOURCE_TO_CHECK.to_owned(),
            });
        };
        let answer = Answer::at(replies.clone(), addr.clone(), provider_check_failed);
        let tx = replies.clone();
        let task = tokio::spawn(answering(
            "secret provider check",
            async move {
                let (generation, provider) =
                    crate::secrets::provider_with_generation(source.as_ref()).await;
                let outcome = match provider {
                    Ok(provider) => provider.health().await,
                    Err(err) => Err(err),
                };
                // A UI that has gone away is not an error, as in `Frames::send`.
                let _ = tx.send(ReplyEnvelope {
                    seq: addr.seq,
                    origin: addr.origin,
                    reply: StoreReply::SecretCheck(SecretCheck::Provider {
                        at: Utc::now(),
                        generation,
                        outcome,
                    }),
                });
            },
            Some(answer),
        ));
        self.background.push(Background::reading(task));
        Served::Deferred
    }

    /// The [`StoreRequest::CheckSecretScope`] path (MOD-10 M4 D8): [`Self::check_provider`]'s
    /// shape, answering a **count** of the keys `project`'s scope shows and never a name.
    ///
    /// In this order: no source answers `Failed` with [`NO_SOURCE_TO_CHECK`]; the project row is
    /// read (`chat_secrets`'s read); a project with no provider, or with a column
    /// [`project_scope`] refuses, is answered at once with [`SecretCheck::Scope`] carrying
    /// [`NO_PROVIDER_TO_CHECK`] or the column's refusal, **without asking the source**. Otherwise
    /// a spawned task asks the source for its provider and the provider for the scope's key list,
    /// and answers with its length; the list is dropped inside the task. A [`Background::reading`]
    /// like the provider check.
    ///
    /// # Errors
    ///
    /// The project read's [`StoreError`], or [`StoreError::NotFound`] when there is no such
    /// project; the caller answers either as `check_secret_scope`'s `Failed`.
    pub(super) async fn check_scope(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        project: ProjectId,
    ) -> Result<Served, StoreError> {
        let Some(source) = self.secrets.clone() else {
            return Ok(Served::Reply(StoreReply::Failed {
                request: CHECK_SECRET_SCOPE,
                message: NO_SOURCE_TO_CHECK.to_owned(),
            }));
        };
        let row = backend
            .project(project)
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "project",
                id: project.to_string(),
            })?;
        let refused = |outcome: SecretError| {
            Served::Reply(StoreReply::SecretCheck(SecretCheck::Scope {
                project,
                at: Utc::now(),
                outcome: Err(outcome),
            }))
        };
        let scope = match project_scope(&row) {
            Ok(Some(scope)) => scope,
            Ok(None) => {
                return Ok(refused(SecretError::Config(
                    NO_PROVIDER_TO_CHECK.to_owned(),
                )));
            }
            Err(err) => return Ok(refused(err)),
        };
        let answer = Answer::at(replies.clone(), addr.clone(), scope_check_failed);
        let tx = replies.clone();
        let task = tokio::spawn(answering(
            "secret scope check",
            async move {
                let outcome = match source.provider().await {
                    // Only the length leaves this block: the names are dropped here.
                    Ok(provider) => provider.list_keys(&scope).await.map(|keys| keys.len()),
                    Err(err) => Err(err),
                };
                // A UI that has gone away is not an error, as in `Frames::send`.
                let _ = tx.send(ReplyEnvelope {
                    seq: addr.seq,
                    origin: addr.origin,
                    reply: StoreReply::SecretCheck(SecretCheck::Scope {
                        project,
                        at: Utc::now(),
                        outcome,
                    }),
                });
            },
            Some(answer),
        ));
        self.background.push(Background::reading(task));
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::InstallPlan`] path (MOD-20 D13, D18).
    ///
    /// Every refusal is here, **before anything is spawned**, in the probe's own order and for the
    /// probe's own reasons: no installer, because a runtime that was never given one must not
    /// reach the network by accident; no writer, or one that refuses `agent_box`, because a plan
    /// is the last free moment to notice that the install it leads to could never be recorded — a
    /// registry read spent on it would be spent for nothing; no box row, because `agent_box` has
    /// no primary key without one; an install already running, because two of them for one id
    /// race on `.staging/` (hazard H-10); no such row; and a row that declares no source, which is
    /// a fact about a document the loop is already holding.
    ///
    /// What is **awaited** here is the whole of `R-NF-3` for this request: `box_info()` and
    /// `agents()`, the same two the probe awaits on this arm. The registry read, the `HEAD` and
    /// even the construction of the HTTP client happen in the task (blueprint P-13, hazard H-9).
    pub(super) async fn install_plan(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        agent_id: AgentId,
    ) -> Result<Served, StoreError> {
        let config = self.install_config()?;
        // Taken and dropped: planning writes nothing, but the install it exists to authorise
        // does, and refusing costs nothing only while nothing has been fetched.
        drop(recording_writer(backend)?);
        registered_box(backend).await?;
        self.claim_is_free()?;
        let agent = row_for(backend, agent_id).await?.agent;
        declares_a_source(&agent)?;
        let cwd = std::env::current_dir().map_err(|err| {
            StoreError::Backend(format!("this process has no working directory: {err}"))
        })?;

        let cancel = CancellationToken::new();
        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(install_failed);
        let task = tokio::spawn(answering(
            "install plan",
            run_plan(
                PlanArgs {
                    config,
                    agent,
                    cwd,
                    frames,
                },
                cancel.clone(),
            ),
            Some(answer),
        ));
        self.install = Some(LiveInstall {
            subject: InstallSubject::Agent(agent_id),
            phase: LivePhase::Planning,
            cancel,
            task,
        });
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::InstallConfirm`] path (MOD-20 D12, D18).
    ///
    /// [`install_plan`](Self::install_plan)'s refusals minus the last: the plan in hand is the
    /// evidence that a source was declared, and the pipeline re-checks every path in it at run
    /// time anyway (hazard H-16). The [`Writer`] is **taken** here rather than checked, because
    /// the task is what writes the row the probe produces and the loop replaces its own `Backend`
    /// wholesale whenever the server comes or goes.
    pub(super) async fn install_confirm(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        plan: Box<InstallPlan>,
    ) -> Result<Served, StoreError> {
        let config = self.install_config()?;
        let writer = recording_writer(backend)?;
        let box_id = registered_box(backend).await?;
        self.claim_is_free()?;
        let summary = row_for(backend, plan.agent_id).await?;
        let cwd = std::env::current_dir().map_err(|err| {
            StoreError::Backend(format!("this process has no working directory: {err}"))
        })?;

        let agent_id = summary.agent.id;
        let cancel = CancellationToken::new();
        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(install_failed);
        let task = tokio::spawn(answering(
            "install",
            run_install(InstallArgs {
                config,
                plan,
                writer,
                box_id,
                agent: summary.agent,
                existing: summary.on_box,
                cwd,
                cancel: cancel.clone(),
                frames,
            }),
            Some(answer),
        ));
        self.install = Some(LiveInstall {
            subject: InstallSubject::Agent(agent_id),
            phase: LivePhase::Installing,
            cancel,
            task,
        });
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::InstallCancel`] path (MOD-20 D18).
    ///
    /// Answered at once, and the claim is **not** released here: the task is still running, still
    /// owns the staging entry it has to sweep, and still owes its stream a last frame. It ends
    /// itself, and the sweep at the top of [`serve`](Self::serve) is what forgets it.
    pub(super) fn install_cancel(&mut self) -> Served {
        let Some(live) = self.install.as_ref() else {
            return Served::Reply(StoreReply::Failed {
                request: "install_cancel",
                message: "no install is running".to_owned(),
            });
        };
        live.cancel.cancel();
        Served::Reply(StoreReply::Install(InstallFrame::Cancelling))
    }

    /// The [`StoreRequest::ToolInstallPlan`] path (MOD-179 D7–D9, D11).
    ///
    /// [`install_plan`](Self::install_plan)'s refusals in its order, for its reasons: no
    /// installer; no writer that could record the re-probe the install ends with; no box row; the
    /// claim held (a tool install writes `box_tool`, so it excludes the box probe exactly as an
    /// agent install does); then the key, read off the seed this runtime holds. Nothing is
    /// spawned before the last of them.
    ///
    /// The effective probe spec is read **in the task**, as the box probe reads it: the arm awaits
    /// only `box_info()` (`R-NF-3`).
    pub(super) async fn tool_install_plan(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        key: String,
    ) -> Result<Served, StoreError> {
        let config = self.install_config()?;
        // Taken and dropped, for `install_plan`'s reason: planning writes nothing, the install
        // it authorises does.
        drop(recording_writer(backend)?);
        registered_box(backend).await?;
        self.claim_is_free()?;
        let entry = self.tool_entry(&key)?;
        let (env, _hardware) = self.probe_env()?;

        let cancel = CancellationToken::new();
        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(install_failed);
        let task = tokio::spawn(answering(
            "tool install plan",
            run_tool_plan(
                ToolPlanArgs {
                    config,
                    backend: backend.clone(),
                    key: key.clone(),
                    entry,
                    env,
                    cache: Arc::clone(&self.tool_latest),
                    frames,
                },
                cancel.clone(),
            ),
            Some(answer),
        ));
        self.install = Some(LiveInstall {
            subject: InstallSubject::Tool(key),
            phase: LivePhase::Planning,
            cancel,
            task,
        });
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::ToolInstallConfirm`] path (MOD-179 D10, D11).
    ///
    /// [`tool_install_plan`](Self::tool_install_plan)'s refusals, the [`Writer`] **taken** as
    /// [`install_confirm`](Self::install_confirm) takes it: the task records the box probe the
    /// install ends with. The seed entry is the one this runtime reads now, not the one the plan
    /// was built from; the run re-checks the plan against it (hazard H-16).
    pub(super) async fn tool_install_confirm(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        plan: Box<ToolPlan>,
    ) -> Result<Served, StoreError> {
        let config = self.install_config()?;
        let writer = recording_writer(backend)?;
        let box_id = registered_box(backend).await?;
        self.claim_is_free()?;
        let entry = self.tool_entry(&plan.key)?;
        let (env, hardware) = self.probe_env()?;

        let key = plan.key.clone();
        let cancel = CancellationToken::new();
        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(install_failed);
        let task = tokio::spawn(answering(
            "tool install",
            run_tool_install(ToolInstallArgs {
                config,
                backend: backend.clone(),
                plan,
                entry,
                writer,
                box_id,
                env,
                hardware,
                cancel: cancel.clone(),
                frames,
            }),
            Some(answer),
        ));
        self.install = Some(LiveInstall {
            subject: InstallSubject::Tool(key),
            phase: LivePhase::Installing,
            cancel,
            task,
        });
        Ok(Served::Deferred)
    }

    /// How this runtime reaches an ssh or ssh_docker target (MOD-131 P12, M3 P43): its ssh
    /// client (the injected one, else `ssh` on the probe env's `PATH`) and the helper to upload.
    /// A target probe and a target install build it alike (M4 A9).
    pub(super) fn ssh_target_program(
        &self,
        kind: htui_core::model::TargetKind,
    ) -> Result<TargetProgram, StoreError> {
        use htui_agent::ssh::host::SshProgram;

        let program = match &self.ssh_cli {
            Some(cli) => SshProgram::At(cli.clone()),
            None => SshProgram::OnPath(self.probe_env()?.0),
        };
        let helper = self.ssh_helper.clone();
        Ok(if kind == htui_core::model::TargetKind::SshDocker {
            TargetProgram::SshDocker { program, helper }
        } else {
            TargetProgram::Ssh { program, helper }
        })
    }

    /// The refusals a target install's two requests share (MOD-131 M4 P58, P52), in this order
    /// and **before anything is spawned**: no installer; no writer, or one that refuses
    /// `agent_box` (`recording_writer`: the install ends by recording the re-probe); an
    /// unregistered box; the install claim held ([`claim_is_free`](Self::claim_is_free)); a
    /// target probe running ([`TARGET_PROBE_RUNNING`]); then the target as stored: retired
    /// ([`target_retired`](htui_core::store::traits::target_retired)), of a kind other than ssh
    /// and ssh_docker
    /// ([`target_install_kind_refused`](htui_agent::install::target::target_install_kind_refused)),
    /// unbound ([`target_not_bound`](htui_core::model::target_not_bound): probe it first). Any
    /// box installs on an ssh or ssh_docker target (D1): its binding's box is not asked.
    pub(super) async fn target_install_start(
        &self,
        backend: &Backend,
        id: htui_core::model::TargetId,
    ) -> Result<TargetInstallStart, StoreError> {
        use htui_core::model::TargetKind;

        let config = self.install_config()?;
        let writer = recording_writer(backend)?;
        let here = registered_box(backend).await?;
        self.claim_is_free()?;
        if self.target_probe_running() {
            return Err(StoreError::Backend(TARGET_PROBE_RUNNING.to_owned()));
        }
        let target = writer.target(id).await?;
        if target.retired_at.is_some() {
            return Err(StoreError::Constraint(
                htui_core::store::traits::target_retired(&target.name),
            ));
        }
        if !matches!(target.kind, TargetKind::Ssh | TargetKind::SshDocker) {
            return Err(StoreError::Constraint(
                htui_agent::install::target::target_install_kind_refused(&target.name, target.kind),
            ));
        }
        if target.box_id.is_none() {
            return Err(StoreError::Constraint(htui_core::model::target_not_bound(
                &target.name,
            )));
        }
        Ok(TargetInstallStart {
            config,
            writer,
            here,
            target,
        })
    }

    /// The [`StoreRequest::TargetInstallPlan`] path (MOD-131 M4 P58).
    ///
    /// [`target_install_start`](Self::target_install_start)'s refusals, then the row: no such
    /// row, or one that declares no source. Nothing is spawned before the last of them; the
    /// host, the install site, the facts and the registry are the task's
    /// ([`run_target_install_plan`]).
    pub(super) async fn target_install_plan(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        target: htui_core::model::TargetId,
        agent_id: AgentId,
    ) -> Result<Served, StoreError> {
        let start = self.target_install_start(backend, target).await?;
        let agent = row_for(backend, agent_id).await?.agent;
        declares_a_source(&agent)?;
        let program = self.ssh_target_program(start.target.kind)?;
        let cwd = std::env::current_dir().map_err(|err| {
            StoreError::Backend(format!("this process has no working directory: {err}"))
        })?;

        let cancel = CancellationToken::new();
        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(install_failed);
        let task = tokio::spawn(answering(
            "target install plan",
            run_target_install_plan(
                TargetPlanArgs {
                    start,
                    agent,
                    program,
                    cwd,
                    frames,
                },
                cancel.clone(),
            ),
            Some(answer),
        ));
        self.install = Some(LiveInstall {
            subject: InstallSubject::Target {
                target,
                agent: agent_id,
            },
            phase: LivePhase::Planning,
            cancel,
            task,
        });
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::TargetInstallConfirm`] path (MOD-131 M4 P58).
    ///
    /// [`target_install_start`](Self::target_install_start)'s refusals for the plan's target, then
    /// the plan's row; as [`install_confirm`](Self::install_confirm), the plan in hand is the
    /// evidence of a source, and the verb re-checks its paths (MOD-20 H-16). The [`Writer`] is
    /// **taken**: the task records the target's re-probe (P59).
    pub(super) async fn target_install_confirm(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        plan: Box<htui_agent::install::target::TargetInstallPlan>,
    ) -> Result<Served, StoreError> {
        let target = plan.target;
        let start = self.target_install_start(backend, target).await?;
        let summary = row_for(backend, plan.plan.agent_id).await?;
        let program = self.ssh_target_program(start.target.kind)?;

        let agent_id = summary.agent.id;
        let cancel = CancellationToken::new();
        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(install_failed);
        let task = tokio::spawn(answering(
            "target install",
            run_target_install(TargetInstallArgs {
                backend: backend.clone(),
                start,
                plan,
                agent: summary.agent,
                program,
                cancel: cancel.clone(),
                frames,
            }),
            Some(answer),
        ));
        self.install = Some(LiveInstall {
            subject: InstallSubject::Target {
                target,
                agent: agent_id,
            },
            phase: LivePhase::Installing,
            cancel,
            task,
        });
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::AuthStart`] path (MOD-21 D18, D19).
    ///
    /// Every refusal is here, **before anything is spawned**, in the probe's and the install's own
    /// order and for their own reasons. No writer, or one that refuses `agent_box`: the flow ends
    /// by re-probing the row, and a login whose verdict could never be recorded would cost a
    /// process spawn and a human's minutes to throw the answer away. No box row: `agent_box` has
    /// no primary key without one. The claim held: a login, an install and a probe all write that
    /// row (D19). The row's own re-probe claim held: a chat's staleness probe is already asking
    /// the same question of the same box. No such row. Then two facts read off documents the loop
    /// is already holding — the transport has no `authenticate` call at all (D10), or the stored
    /// snapshot says the agent advertises no method to choose from.
    ///
    /// The [`Writer`] is **taken** rather than checked, as [`install_confirm`](Self::install_confirm)
    /// takes it: the task is what writes the row the re-probe produces, and the loop replaces its
    /// own `Backend` wholesale whenever the server comes or goes.
    ///
    /// What is **awaited** here is the whole of `R-NF-3` for this request: `box_info()` and
    /// `agents()`, the same two the probe and the pre-flight await on their arms. The spawn, the
    /// handshake, the human and the re-probe all happen in the task.
    pub(super) async fn auth_start(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        agent_id: AgentId,
    ) -> Result<Served, StoreError> {
        let writer = recording_writer(backend)?;
        let box_id = registered_box(backend).await?;
        self.claim_is_free()?;
        let claim = self
            .reprobe_claims
            .claim((agent_id, box_id))
            .ok_or_else(|| {
                StoreError::Backend(format!(
                    "a re-probe is running for agent {agent_id}; try again in a moment"
                ))
            })?;
        let summary = row_for(backend, agent_id).await?;
        if !caps_for(&summary.agent).authenticate {
            return Err(StoreError::Backend(
                DriverError::Unsupported("authenticate").to_string(),
            ));
        }
        // The snapshot decides whether a login is *offered*; the chooser is fed by the live
        // `initialize` answer the flow itself gets (MOD-21 D7). A row nobody has probed and a row
        // whose agent demands nothing are the same refusal: there is no method to choose.
        let advertises = summary
            .on_box
            .as_ref()
            .and_then(ProbeSnapshot::from_row)
            .and_then(|snapshot| snapshot.handshake)
            .is_some_and(|handshake| !handshake.auth_methods.is_empty());
        if !advertises {
            return Err(StoreError::Backend(format!(
                "`{}` advertises no authentication methods",
                summary.agent.name
            )));
        }
        let driver = self
            .factory
            .driver_for(&summary.agent, summary.on_box.as_ref())
            .map_err(|err| StoreError::Backend(err.to_string()))?;
        let cwd = std::env::current_dir().map_err(|err| {
            StoreError::Backend(format!("this process has no working directory: {err}"))
        })?;

        let cancel = CancellationToken::new();
        let (commands_tx, commands_rx) = mpsc::unbounded_channel();
        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(auth_failed);
        let task = tokio::spawn(answering(
            "login",
            run_auth(AuthArgs {
                driver,
                agent: summary.agent,
                existing: summary.on_box,
                box_id,
                writer,
                cwd,
                cancel: cancel.clone(),
                commands: commands_rx,
                opener: self.opener.clone(),
                deliver_limits: self.deliver_limits,
                frames,
            }),
            Some(answer),
        ));
        self.auth = Some(LiveAuth {
            agent_id,
            cancel,
            commands: commands_tx,
            task,
            _claim: claim,
        });
        Ok(Served::Deferred)
    }

    /// Forwards a command to the live login (MOD-21 D18).
    ///
    /// [`command`](Self::command)'s shape, and its two refusals: nothing running, and a channel
    /// the task has closed on its way out or already dropped. Both are refusals *of the request*
    /// ([`StoreReply::Failed`]), never frames of a stream that has ended — the section keeps its
    /// pane on the second one for `auth_open` and clears it on the flow's own terminal frame
    /// (blueprint H-22).
    ///
    /// A closed channel is **not** on its own a finished task (review L-1: [`run_auth`] closes it
    /// before its re-probe), so the value is let go of only once the task is, exactly as the sweep
    /// at the top of [`serve`](Self::serve) does it. Dropping it any earlier would release the
    /// re-probe claim while the flow's own probe is still writing the row (blueprint H-16).
    pub(super) fn auth_command(&mut self, request: &'static str, command: AuthCommand) -> Served {
        let Some(live) = self.auth.as_ref() else {
            return Served::Reply(StoreReply::Failed {
                request,
                message: NO_LOGIN_RUNNING.to_owned(),
            });
        };
        if live.commands.send(command).is_err() {
            self.auth.take_if(|live| live.task.is_finished());
            return Served::Reply(StoreReply::Failed {
                request,
                message: LOGIN_ENDED.to_owned(),
            });
        }
        Served::Deferred
    }

    /// The [`StoreRequest::AuthCancel`] path (MOD-21 D3, D18).
    ///
    /// [`install_cancel`](Self::install_cancel)'s shape: answered at once, and the claim is **not**
    /// released here. The task still owns a child with an open loopback listener that it has to
    /// kill and reap, and still owes its stream a last frame; it ends itself, and the sweep at the
    /// top of [`serve`](Self::serve) is what forgets it.
    pub(super) fn auth_cancel(&mut self) -> Served {
        let Some(live) = self.auth.as_ref() else {
            return Served::Reply(StoreReply::Failed {
                request: "auth_cancel",
                message: NO_LOGIN_RUNNING.to_owned(),
            });
        };
        live.cancel.cancel();
        Served::Reply(StoreReply::Auth(AuthFrame::Cancelling))
    }

    /// The [`StoreRequest::ToolVersions`] path (MOD-179 M2-D2): every seed key's latest version.
    ///
    /// Refused only when the runtime has no installer (the bases the read goes to). When
    /// `refresh` is false and every key has a [`fresh`] cache entry, the rows are answered at once.
    /// Otherwise the request waits on a read of every stale key: one already in flight is joined
    /// (review L1, `refresh` too), and the rest are read by a task of its own, concurrently. Each
    /// waiting request is answered once, from the cache, when the last read it waits on lands.
    ///
    /// No claim is taken and none is consulted: the task writes nothing but this runtime's cache,
    /// so it is a [`Background::reading`] beside an install, a probe or a login. Its panic last
    /// word is [`tool_versions_failed`] at every request joined to it (see [`ToolRead`]), so a view
    /// waiting on it is never left reading for ever.
    pub(super) fn tool_versions(
        &mut self,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        refresh: bool,
    ) -> Result<Served, StoreError> {
        let config = self.install_config()?;
        let entries: Vec<(String, ToolEntry)> = self
            .tool_seed()
            .tools
            .iter()
            .map(|(key, entry)| (key.clone(), entry.clone()))
            .collect();
        let read = match ask_tool_versions(
            &self.tool_reads,
            &self.tool_latest,
            replies,
            addr,
            &entries,
            refresh,
            Utc::now(),
        ) {
            ToolAsk::Cached(rows) => return Ok(Served::Reply(StoreReply::ToolVersions(rows))),
            ToolAsk::Joined => return Ok(Served::Deferred),
            ToolAsk::Read(read) => read,
        };

        // The last word goes out through `read`, which knows every joined address.
        let task = tokio::spawn(answering(
            "tool versions",
            run_tool_versions(ToolVersionsArgs {
                config,
                entries,
                read,
            }),
            None,
        ));
        self.background.push(Background::reading(task));
        Ok(Served::Deferred)
    }

    /// The [`StoreRequest::BundleReadiness`] path (MOD-128 M2 D5): whether each tools-catalogue
    /// entry works on this box.
    ///
    /// Needs no installer and no backend table: the read runs [`probe_entries`] over the bundled
    /// catalogue and the box's effective probe spec, locally, on demand. When `refresh` is false
    /// and the last read is younger than [`READY_TTL`], the rows are answered at once. Otherwise
    /// the request waits on a read: one already in flight is joined, else a task of its own makes
    /// it. A `refresh` that finds one in flight is not answered by it, for it may predate what
    /// the refresh follows: the same task reads again when the first lands, and every refresh
    /// that asked meanwhile is answered from that second read. Each waiting request is answered
    /// once, when its read lands.
    ///
    /// No claim is taken and none is consulted: the task runs one read-only command per entry and
    /// writes nothing but this runtime's cache, so it is a [`Background::reading`] beside an
    /// install, a probe or a login. Its panic last word is [`bundle_readiness_failed`] at every
    /// request joined to it (see [`ReadyRead`]), so a view waiting on it is never left reading
    /// for ever.
    ///
    /// [`probe_entries`]: htui_agent::bundle_ready::probe_entries
    pub(super) fn bundle_readiness(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        refresh: bool,
    ) -> Result<Served, StoreError> {
        let (env, _) = self.probe_env()?;
        let read =
            match ask_bundle_readiness(&self.bundle_ready, replies, addr, refresh, Utc::now()) {
                ReadyAsk::Cached(rows) => {
                    return Ok(Served::Reply(StoreReply::BundleReadiness(rows)));
                }
                ReadyAsk::Joined => return Ok(Served::Deferred),
                ReadyAsk::Read(read) => read,
            };

        // The last word goes out through `read`, which knows every joined address.
        let task = tokio::spawn(answering(
            "bundle readiness",
            run_bundle_readiness(BundleReadinessArgs {
                backend: backend.clone(),
                env,
                read,
            }),
            None,
        ));
        self.background.push(Background::reading(task));
        Ok(Served::Deferred)
    }

    /// Moves the cached readiness read `by` into the past, so a case can cross [`READY_TTL`]
    /// without waiting for it.
    #[cfg(test)]
    pub(super) fn backdate_bundle_ready(&self, by: chrono::Duration) {
        if let Some(cached) = lock_ready(&self.bundle_ready).cached.as_mut() {
            cached.read_at -= by;
        }
    }

    /// Moves every cached latest read `by` into the past, so a case can cross a TTL without
    /// waiting for it.
    #[cfg(test)]
    pub(super) fn backdate_tool_latest(&self, by: chrono::Duration) {
        for row in lock_tool_latest(&self.tool_latest).values_mut() {
            row.read_at -= by;
        }
    }

    /// The [`StoreRequest::UpdateComponentCatalogue`] path (MOD-117 M1 D12): `htui_agent`'s
    /// update over the writer, in a task of its own, one at a time.
    ///
    /// Refused, before anything is spawned, without an installer (the registries the tags are
    /// read from), offline (neither table is mirrored), and while another update runs. The task
    /// is a [`Background::reading`]: it reads the network and writes the component catalogue,
    /// never `agent_box`, so it neither takes nor consults the install claim. It answers once:
    /// its report, the store's sentence, or [`catalogue_update_failed`] if it panics.
    pub(super) fn catalogue_update(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
    ) -> Result<Served, StoreError> {
        let config = self.install_config()?;
        let writer = backend
            .writer()
            .ok_or_else(|| StoreError::Unreachable(htui_store::DATABASE_UNREACHABLE.to_owned()))?;
        if self.catalogue_update.swap(true, Ordering::AcqRel) {
            return Ok(Served::Reply(StoreReply::Failed {
                request: component_kind_settings::UPDATE_NAME,
                message: CATALOGUE_UPDATE_RUNNING.to_owned(),
            }));
        }
        let running = CatalogueUpdateRunning(Arc::clone(&self.catalogue_update));

        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(catalogue_update_failed);
        self.background
            .push(Background::reading(tokio::spawn(answering(
                "catalogue update",
                run_catalogue_update(config, writer, frames, running),
                Some(answer),
            ))));
        Ok(Served::Deferred)
    }

    /// The component request `component_host::REQUEST_NAMES[N]` (MOD-117 M3 D10) that reads the
    /// store, served as the catalogue update is. Refused before anything is spawned without a
    /// host ([`COMPONENTS_OFF`]) and offline (`components_need_database`, before any docker or
    /// keyring call). Else `work` runs over the host, the writer and this box in a task of its
    /// own ([`Self::spawn_component`]). What is awaited here is `box_info()` alone (`R-NF-3`).
    pub(super) async fn component_task<const N: usize, F>(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        work: F,
    ) -> Served
    where
        F: FnOnce(Arc<ComponentHost>, Writer, Option<BoxId>) -> ComponentWork,
    {
        let name = crate::component_host::REQUEST_NAMES[N];
        let Some(host) = self.components.clone() else {
            return components_off(name);
        };
        let Some(writer) = backend.writer() else {
            return Served::Reply(failed(
                name,
                &StoreError::Unreachable(htui_orch::components::components_need_database()),
            ));
        };
        let this_box = match backend.box_info().await {
            Ok(info) => info.map(|info| info.box_id),
            Err(err) => return Served::Reply(failed(name, &err)),
        };
        self.spawn_component::<N>(replies, addr, work(host, writer, this_box))
    }

    /// The component request `component_host::REQUEST_NAMES[N]` that needs no store (a retire,
    /// by label: served offline too). Refused without a host ([`COMPONENTS_OFF`]); else `work`
    /// runs over the host in a task of its own ([`Self::spawn_component`]).
    pub(super) fn offline_component_task<const N: usize, F>(
        &mut self,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        work: F,
    ) -> Served
    where
        F: FnOnce(Arc<ComponentHost>) -> ComponentWork,
    {
        let Some(host) = self.components.clone() else {
            return components_off(crate::component_host::REQUEST_NAMES[N]);
        };
        self.spawn_component::<N>(replies, addr, work(host))
    }

    /// Runs `work` in a [`Background::reading`] task that answers once: its reply, a refusal's
    /// sentence bare (B-11), the store's error, or [`component_failed`] if it panics.
    pub(super) fn spawn_component<const N: usize>(
        &mut self,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        work: ComponentWork,
    ) -> Served {
        let name = crate::component_host::REQUEST_NAMES[N];
        let frames = Frames::new(replies.clone(), addr);
        let answer = frames.answer(component_failed::<N>);
        self.background
            .push(Background::reading(tokio::spawn(answering(
                "component request",
                async move {
                    let reply = match work.await {
                        Ok(reply) => reply,
                        Err(StoreError::Constraint(sentence)) => StoreReply::Failed {
                            request: name,
                            message: sentence,
                        },
                        Err(err) => failed(name, &err),
                    };
                    frames.to_stream(reply);
                },
                Some(answer),
            ))));
        Served::Deferred
    }

    /// Where this runtime would install from, or the refusal that says it cannot.
    pub(super) fn install_config(&self) -> Result<InstallConfig, StoreError> {
        self.installer
            .clone()
            .ok_or_else(|| StoreError::Backend("this runtime has no installer".to_owned()))
    }

    /// The tool seed this runtime offers: the injected one, else the compiled
    /// [`seed`](htui_agent::install::tool::seed) (MOD-179).
    pub(super) fn tool_seed(&self) -> &ToolSeed {
        self.tool_seed
            .as_deref()
            .unwrap_or_else(|| htui_agent::install::tool::seed())
    }

    /// The seed entry for `key`, or the pre-flight's own refusal naming it (MOD-179).
    pub(super) fn tool_entry(&self, key: &str) -> Result<ToolEntry, StoreError> {
        self.tool_seed().tools.get(key).cloned().ok_or_else(|| {
            StoreError::Backend(
                PlanError::UnknownTool {
                    key: key.to_owned(),
                }
                .to_string(),
            )
        })
    }

    /// `Ok` when no box probe, install, probe, login or tool-paths write holds the claim (hazard
    /// H-10, MOD-21 D19, MOD-7 D27, MOD-66 D8).
    pub(super) fn claim_is_free(&self) -> Result<(), StoreError> {
        // MOD-7 D27, the fourth holder: a box probe ends by probing every agent row on this box,
        // so it writes `agent_box` for every row, exactly as `ProbeAgents` does.
        if self.box_probe_running() {
            return Err(StoreError::Backend(BOX_PROBE_RUNNING.to_owned()));
        }
        // MOD-21 D19: one claim, three holders. A login writes `agent_box` for its row at the end
        // of the flow, exactly as an install does, so the two exclude each other in both
        // directions and a second login is refused by the same line.
        if let Some(live) = &self.auth {
            return Err(StoreError::Backend(format!(
                "a login is already running for agent {}",
                live.agent_id
            )));
        }
        if let Some(live) = &self.install {
            return Err(StoreError::Backend(format!(
                "an install is already running for {}",
                live.subject
            )));
        }
        // A probe writes `agent_box` for every enabled row, and an install's re-probe writes one of
        // them — and so does a chat's staleness re-probe, which is why the sentence names both.
        // Run together, they race on the same row and the last write wins, so the claim covers a
        // writing background task while it is in flight.
        //
        // A prompt preview is in the same collection and holds **no** claim: `run_preview` reaches
        // no write method (plan D102), so there is no row for an install to race. Before the split
        // this arm tested the whole collection, and holding `j` in the Backlog detail refused `i`
        // here — plus a login, a `ProbeBox` and a connect's registration probe — with a sentence
        // about a probe that was not running (MOD-31 D5).
        //
        // The Settings section's own `probing` flag is not enough either way: **any**
        // `StoreReply::Agents` clears it (`ui/tabs/settings/agents.rs`, module doc), and
        // `wants_requests` re-issues `Agents` on every activation, so `r` → switch tab → back → `i`
        // reaches here with `run_probe` still running.
        //
        // MOD-66 D8, the fifth holder: a `SetToolPaths` task writes its row and is a writing
        // background entry, so the check below would refuse beside it too, but with a sentence
        // about a probe and an install. It names itself first (B5).
        if let Some(agent_id) = self.background.iter().find_map(Background::tool_paths) {
            return Err(StoreError::Backend(tool_paths_running(agent_id)));
        }
        if self.background.iter().any(Background::writes_agent_box) {
            return Err(StoreError::Backend(BOX_WRITE_RUNNING.to_owned()));
        }
        Ok(())
    }

    /// [`StoreRequest::ChatFollow`]: the live chat on `step_id` streams at `addr` from now on
    /// (blueprint D185).
    ///
    /// Nothing is answered: the stream is the answer, and a chat that is already over has sent its
    /// last frame to the address it had. A follow for a step with no entry yet is kept for the
    /// bind that is about to open it (T7), in the runtime's one slot.
    pub(super) fn follow(&mut self, step_id: StepId, addr: ReplyAddr) {
        match self.live.get(&step_id) {
            Some(chat) if !chat.commands.is_closed() => chat.stream.follow(addr),
            Some(_) => {}
            None => self.pending_follow = Some((step_id, addr)),
        }
    }

    /// Forwards a command to a live chat.
    pub(super) fn command(
        &mut self,
        step_id: StepId,
        request: &'static str,
        command: ChatCommand,
    ) -> Served {
        let Some(chat) = self.live.get(&step_id) else {
            return Served::Reply(StoreReply::Failed {
                request,
                message: format!("no live chat for step {step_id}"),
            });
        };
        if chat.commands.send(command).is_err() {
            self.live.remove(&step_id);
            return Served::Reply(StoreReply::Failed {
                request,
                message: "this chat has ended".to_owned(),
            });
        }
        Served::Deferred
    }
}
