//! Chat bindings and modes, running a chat and a turn, records and follow-up frames.

use super::*;

impl AgentRuntime {
    /// The `ChatStart` path: identity, registry row, driver, the two rows, the session future.
    /// MOD-55: `EditHelp` takes it too, as [`Opening::Help`]; where help differs is spelled at
    /// each point (plan P2-P4). MOD-118 M3: `RequirementRewrite` is a help turn too, as
    /// [`Opening::Rewrite`].
    #[expect(
        clippy::too_many_arguments,
        reason = "the request's own fields plus the three the worker supplies; a struct would \
                  rename the arity"
    )]
    pub(super) async fn start(
        &mut self,
        backend: &Backend,
        replies: &mpsc::UnboundedSender<ReplyEnvelope>,
        addr: ReplyAddr,
        project_id: ProjectId,
        agent_id: AgentId,
        model: Option<String>,
        opening: Opening,
    ) -> Result<Served, StoreError> {
        // `htui` is online-only since MOD-25: an offline backend hands out no writer, and a chat
        // it cannot record is refused here. This is the one place the unreachable-database
        // sentence is answered — `R-STO-4`'s "No item creation, no runs", rendered by the status
        // line as `chat_start: <sentence>` and by the Chat body.
        // The milestone-4 behaviour it replaced (`Writer::Buffered` into `<cache_dir>/pending/`,
        // plan D34) has since been removed.
        let writer = backend
            .writer()
            .ok_or_else(|| StoreError::Unreachable(htui_store::DATABASE_UNREACHABLE.to_owned()))?;
        // MOD-10 fills this from the secret provider; until then a session carries none, and the
        // scrubber built over it therefore masks the credential prefixes only. Read here, ahead
        // of everything else, because a help's prompt (MOD-55 P2) and a chat's opening (MOD-86
        // D6) are scrubbed with it before anything exists; a provider project's values are only
        // known in `run_chat`, which scrubs the opening again (D7). A test seeds it (MOD-55
        // review M2) to give the scrub a value to mask.
        #[cfg(not(test))]
        let env: BTreeMap<String, String> = BTreeMap::new();
        #[cfg(test)]
        let env = self.session_env.clone();
        let (prompt, mode) = match opening {
            Opening::Chat(text) => {
                // MOD-86 D6: help's MOD-55 P2 shape for a chat's opening, before the box, the
                // registry row, the lease and the run: a refusal leaves nothing and reaches no
                // driver. The chat's own construction (`run_chat`), so its second pass over the
                // same env is deterministic; the short keys are `run_chat`'s to log.
                let (scrubber, _short) = MinimalScrubber::from_resolved(&env);
                match scrub_section(&scrubber, &text, "prompt") {
                    Ok(masked) => (masked, ChatMode::Conversation),
                    Err(refused) => {
                        return Ok(Served::Reply(StoreReply::Failed {
                            request: "chat_start",
                            message: format!("not sent: {refused}"),
                        }));
                    }
                }
            }
            Opening::Help(help) => {
                // MOD-55 P2: the session's own scrubber, before the box, the registry row, the
                // lease or the run: a refusal leaves nothing behind and reaches no driver. It is a
                // reply, not a `StoreError` (A-9): every error's `Display` carries a prefix that
                // would misdescribe it. The refusal names the section and the rule, never the text.
                let scrubber = MinimalScrubber::new(env.values().cloned());
                match help.scrubbed(&scrubber) {
                    Ok(clean) => (
                        edit_help::assemble(&clean),
                        ChatMode::Help {
                            sections: edit_help::sections(&clean.target),
                            purpose: HelpPurpose::EditHelp,
                        },
                    ),
                    Err(refused) => {
                        return Ok(Served::Reply(StoreReply::Failed {
                            request: HelpPurpose::EditHelp.request(),
                            message: format!("not sent: {refused}"),
                        }));
                    }
                }
            }
            Opening::Rewrite(rewrite) => {
                // MOD-118 M3 D8: help's P2 shape, scrubbed as one prompt before anything exists.
                let scrubber = MinimalScrubber::new(env.values().cloned());
                match rewrite.scrubbed(&scrubber) {
                    Ok(clean) => (
                        requirement_rewrite::assemble(&clean),
                        ChatMode::Help {
                            sections: requirement_rewrite::sections(),
                            purpose: HelpPurpose::RequirementRewrite,
                        },
                    ),
                    Err(refused) => {
                        return Ok(Served::Reply(StoreReply::Failed {
                            request: HelpPurpose::RequirementRewrite.request(),
                            message: format!("not sent: {refused}"),
                        }));
                    }
                }
            }
        };
        let box_id = backend
            .box_info()
            .await?
            .ok_or_else(|| StoreError::NotFound {
                entity: "box",
                id: "this box is not registered".to_owned(),
            })?
            .box_id;
        let user = backend.this_user().await?;
        let cwd = std::env::current_dir().map_err(|err| {
            StoreError::Backend(format!("this process has no working directory: {err}"))
        })?;

        let summary = backend
            .agents()
            .await?
            .into_iter()
            .find(|summary| summary.agent.id == agent_id)
            .ok_or_else(|| StoreError::NotFound {
                entity: "agent",
                id: agent_id.to_string(),
            })?;
        if !summary.agent.enabled {
            return Err(StoreError::Constraint(format!(
                "agent `{}` is disabled",
                summary.agent.name
            )));
        }
        // MOD-23 review L-3: the per-box switch gates a chat started on this box. Offline,
        // `CacheStore::agents` answers `user_off: false` because `agent_box` is not mirrored — but
        // an offline backend has no writer and was refused above.
        refuse_switched_off(&summary)?;
        let driver = self
            .factory
            .driver_for(&summary.agent, summary.on_box.as_ref())
            .map_err(|err| StoreError::Backend(err.to_string()))?;
        // The registry's own rule: settings that do not parse are settings that are not set
        // (`htui_agent::registry`), because the column is `JSONB NOT NULL DEFAULT '{}'` and
        // hand-editable.
        let settings: AgentSettings =
            serde_json::from_value(summary.agent.settings.clone()).unwrap_or_default();
        let model = model.or_else(|| summary.agent.default_model.clone());

        // Plan D70: the caps are the **project's**, read once here — beside the three registry
        // reads above, on the worker's task and not the UI's (`R-NF-3`) — and carried into the
        // chat's own task on `ChatArgs`. `run_chat` holds a `Writer`, not the `Backend`, so this
        // is the last place that can ask.
        //
        // A cap that does not parse **refuses the chat**, which is the opposite of `AgentSettings`
        // above and deliberately so: settings that do not parse are settings that are not set, but
        // a cap an operator wrote and `htui` ignored is the risk table's "wrong by a factor of a
        // million" pointing the other way — a run that was supposed to be bounded and was not. An
        // absent *row* is [`project_caps_for`]'s question.
        let project_settings = backend.project_settings(project_id).await?;
        let project_caps = project_caps_for(project_id, project_settings.clone())?;
        if project_caps.batch_micros.is_some() {
            // Plan D71: read and reported, never compared. A batch spans runs MOD-4 does not yet
            // create, so enforcing it here would mean inventing the batch identity
            // (`docs/ANA-4.md`:1283 assigns it to MOD-12).
            tracing::info!(
                project = %project_id,
                key = PER_TOKEN_CAP_BATCH,
                "a batch cap is set; a chat does not enforce it (ANA-4 §9: MOD-12 does)"
            );
        }
        let quota_latch = quota_latch_for(&summary.agent, box_id, settings.quota.source);
        // MOD-10 D12: a column fault refuses here, before anything is written or opened.
        let secrets = match self.chat_secrets(backend, project_id).await? {
            Ok(secrets) => secrets,
            Err(refusal) => {
                return Ok(Served::Reply(StoreReply::Failed {
                    request: match mode {
                        ChatMode::Help { purpose, .. } => purpose.request(),
                        ChatMode::Conversation => "chat_start",
                    },
                    message: refusal,
                }));
            }
        };

        let chat = ChatRunSpec::mint(project_id, box_id, user, Some(agent_id), model.clone());
        // MOD-55 P5: a help run is still `kind = 'chat'`; its step says what it was for.
        let chat = match mode {
            ChatMode::Help { purpose, .. } => purpose.mark(chat),
            ChatMode::Conversation => chat,
        };
        // MOD-11 D11, OQ-8: a fresh chat has no item, so no item tool is advertised; opened
        // before the run is written, so a host that refuses leaves no run behind. MOD-55 P3: a
        // help turn proposes text and never acts, so it opens none: no server, no prompt port.
        let lease = match &self.tools {
            Some(_) if mode.is_help() => None,
            Some(tools) => Some(open_chat_lease(
                tools.as_ref(),
                ToolScope {
                    run_id: chat.run_id,
                    step_id: chat.step_id,
                    project_id,
                    // MOD-112 M1 D1: chats read every workspace of their project (PRD).
                    workspace_id: None,
                    item_id: None,
                    box_id,
                    work_box_id: box_id,
                    user,
                    fence: htui_core::store::StepFence::Unleased,
                    output_kind: None,
                    hostname: hostname_line(project_settings.as_ref()),
                    command_queue: false,
                    cwd: cwd.clone(),
                    extra_dirs: Vec::new(),
                    transport: summary.agent.transport,
                    toolbox_writes: false,
                    coordinator: None,
                },
            )?),
            None => None,
        };
        // MOD-55 P3: the row's own policy defaults to `ask`, which would park a request on a user
        // who is looking at an editor, not at a permission prompt.
        let policy = if mode.is_help() {
            help_policy()
        } else {
            chat_policy(settings.permission, lease.as_ref())
        };
        // MOD-10 D13 (blueprint A-12): a provider project's run is written by the chat task, once
        // its secrets resolved, so a refusal leaves no run behind; any other chat's is written
        // here, as before MOD-10.
        if secrets.is_none() {
            writer.start_chat_run(&chat).await?;
        }
        #[cfg(test)]
        tests::minted(&chat);

        let spec = SessionSpec {
            agent_id,
            step_id: chat.step_id,
            // The chat's working directory is this process's own until MOD-13 and MOD-7 give a
            // project a repo path per box (`docs/ANA-2.md` §4.7); the header shows the project's
            // name, never a path it does not have.
            //
            // A failure here **refuses the chat**: the path guard admits a file only under an
            // absolute session directory, and `"."` as a fallback would be a session with no scope
            // at all rather than a session scoped to somewhere unexpected.
            cwd,
            extra_dirs: Vec::new(),
            // Read above, before the help's scrub (MOD-55 P2). MOD-10 D12: a provider project's
            // chat task fills this with the resolved map (`run_chat`'s prelude); any other chat
            // carries none (or `session_env` under test).
            env,
            model: model.clone(),
            // MOD-55 P3, A-6: a help turn uses no tool at all.
            tools: if mode.is_help() {
                help_exposure()
            } else {
                ToolExposure::default()
            },
            mcp: lease.iter().map(|lease| lease.spec.clone()).collect(),
            permission: policy.clone(),
            retain_raw: std::env::var(KEEP_RAW_ENV).is_ok_and(|value| value == "1"),
            resume: None,
            // Plan D83/D90: the per-run cap the recorder enforces client-side, handed to the
            // transport as well so one that has a server-side budget knob bounds the same run by
            // the same number. `project_caps` is read once, above, and both readers take it from
            // there — two reads of the setting would be two chances to convert it differently.
            budget_micros: project_caps.run_micros,
            prompt: lease.as_ref().and_then(|lease| lease.prompt.clone()),
            place: None,
        };

        let (commands_tx, commands_rx) = mpsc::unbounded_channel();
        let caps = driver.caps();
        let frames = Frames::new(replies.clone(), addr);
        self.live.insert(
            chat.step_id,
            LiveChat {
                commands: commands_tx,
                caps,
                task: None,
                stream: frames.stream.clone(),
                coordinator: false,
            },
        );
        self.started.push(chat.step_id);

        // Plan D55, and everything about it is in what this is *not*: the chat is already
        // started, the future below is already decided, and the re-probe shares no channel with
        // either. It refreshes the row for the next chat; this one proceeds on what
        // `tools::resolve` gave it, because coupling a chat's start to a 60-second handshake
        // timeout would make a stale row a minute of waiting.
        //
        // Two conditions, each for its own reason. `acp`, because tier 2 *is* `initialize` and a
        // `cli` row has none (milestone 8's problem). And stale, or there is nothing to learn.
        //
        // The first is a property of the *row* and holds for D60's trigger too, so it is what
        // builds the arguments; staleness is the third trigger's own condition and is applied to
        // the spawn alone.
        let reprobe = (summary.agent.transport == Transport::Acp).then(|| ReprobeArgs {
            writer: writer.clone(),
            box_id,
            agent: summary.agent.clone(),
            existing: summary.on_box.clone(),
            cwd: spec.cwd.clone(),
            claims: self.reprobe_claims.clone(),
        });
        // A chat whose row is already being re-probed carries none: two re-probes for one
        // `(agent_id, box_id)` would race each other for the same row (blueprint H-9). The
        // arguments **move** into whichever trigger gets them — the staleness one consumes them
        // here, and D60's arm below is the only other place they can go, so neither path clones
        // what the other threw away.
        //
        // MOD-7 blueprint D27: nor while a box probe runs, which ends by re-probing every agent
        // row on this box anyway; a staleness re-probe beside it would race it for this row.
        let stale = needs_reprobe(&summary.agent, summary.on_box.as_ref(), Utc::now())
            && !self.box_probe_running();
        let reprobe = match (stale, reprobe) {
            (true, Some(args)) => {
                self.background
                    .push(Background::writing(tokio::spawn(answering(
                        "re-probe",
                        run_reprobe(args),
                        None,
                    ))));
                None
            }
            (_, held) => held,
        };

        let step_id = chat.step_id;
        // MOD-24 D4: copies of the pair and the writer, because the panicked task is dropped with
        // the originals before its answer is sent. Review L3: one closed flag between the two, so
        // a panic after the session's own close never closes the run a second time.
        //
        // MOD-10 (blueprint H-11): raised from the start while the run is not written yet, so
        // neither the session's close nor the panic answer touches a run that does not exist;
        // `run_chat` lowers it once its deferred `start_chat_run` landed.
        let closed = Arc::new(AtomicBool::new(secrets.is_some()));
        let answer =
            frames
                .answer(chat_failed)
                .closing(writer.clone(), chat.clone(), Arc::clone(&closed));
        let args = ChatArgs {
            driver,
            writer,
            binding: ChatBinding::Fresh(chat, closed),
            spec,
            prompt,
            policy,
            caps,
            commands: commands_rx,
            frames,
            grace: self.grace,
            reprobe,
            project_caps,
            quota_latch,
            lease,
            mode,
            secrets,
        };
        Ok(Served::Start {
            step_id,
            task: Box::pin(answering(mode.label(), run_chat(args), Some(answer))),
        })
    }
}

/// MOD-11 R1 M2: the agent row's policy with htui's own advertised tools pre-approved after its
/// rules, as the engine's `drive_once` does (`htui_orch::tools::pre_approve`); unchanged without a
/// lease.
pub(super) fn chat_policy(
    mut policy: PermissionPolicy,
    lease: Option<&ToolLease>,
) -> PermissionPolicy {
    if let Some(lease) = lease {
        htui_orch::tools::pre_approve(&mut policy, lease);
    }
    policy
}

/// MOD-55 P3: a help session answers every permission request "no" by policy (stage 3 is
/// never reached, so nothing parks on a user who is not looking at a permission prompt).
pub(super) fn help_policy() -> PermissionPolicy {
    PermissionPolicy {
        default: PermissionDefault::Deny,
        rules: Vec::new(),
        remembered: Vec::new(),
    }
}

/// MOD-55 P3, A-6: every tool kind denied. `claude-cli` inverts it to `--disallowedTools`; the ACP
/// `fs/*` handlers refuse `read` and `edit`. `read` and `search` would read under the process cwd
/// into a transcript that goes to the provider, `fetch` is egress, and `switch_mode` could leave
/// the deny-all policy behind.
///
/// MOD-55 review M1: and `no_tools`, because the kinds do not reach every tool on `claude-cli`
/// (`Task`, `TodoWrite`, the operator's MCP servers) and with no lease the deny-all policy is
/// never asked there. The driver turns it into its own flags (`R-AGT-5`).
pub(super) fn help_exposure() -> ToolExposure {
    ToolExposure {
        deny_kinds: ToolKind::ALL.to_vec(),
        no_tools: true,
        ..ToolExposure::default()
    }
}

/// The `sections[]` of a help turn's `prompt` row: [`prompt_sections`]' shape, one entry per name
/// (MOD-55 P6).
pub(super) fn help_sections(names: &[&str]) -> Value {
    Value::Array(
        names
            .iter()
            .map(|name| json!({ "name": name, "tokens": Value::Null, "trimmed": false }))
            .collect(),
    )
}

/// MOD-11 D11: `scope`'s lease on `tools`. A host that cannot serve refuses the chat, as the
/// engine fails a step (never a session silently without its server).
pub(super) fn open_chat_lease(
    tools: &dyn ToolHost,
    scope: ToolScope,
) -> Result<ToolLease, StoreError> {
    tools
        .open(scope)
        .map_err(|err| StoreError::Backend(err.to_string()))
}

/// PRD OQ-3: the project's `box_hostname` switch, as the tool scope carries it.
pub(super) fn hostname_line(
    project_settings: Option<&Value>,
) -> htui_core::prompt::render::HostnameLine {
    if htui_core::prompt::settings::resolve_box_hostname(project_settings) {
        htui_core::prompt::render::HostnameLine::Shown
    } else {
        htui_core::prompt::render::HostnameLine::Omitted
    }
}

/// MOD-11 D11, OQ-8: a promoted step's item and the output kind its run's snapshot names at the
/// step's position, as `Engine::promote` resolves the phase. Any read that fails, or a snapshot
/// that does not decode, withholds the kind (and so `document_write`) with a `debug!` — it never
/// fails the chat.
pub(super) async fn promoted_output(
    writer: &Writer,
    run: htui_core::model::RunId,
    step: StepId,
) -> (Option<ItemId>, Option<String>) {
    let row = match writer.run(run).await {
        Ok(Some(row)) => row,
        Ok(None) => {
            tracing::debug!(%run, "a promoted chat's run is gone; no item tools");
            return (None, None);
        }
        Err(err) => {
            tracing::debug!(%run, %err, "a promoted chat's run did not read; no item tools");
            return (None, None);
        }
    };
    let snapshot = match htui_orch::snapshot_of(&row) {
        Ok(snapshot) => snapshot,
        Err(err) => {
            tracing::debug!(%run, %err, "a promoted chat withholds `document_write`");
            return (row.item_id, None);
        }
    };
    let position = match writer.run_steps(run).await {
        Ok(steps) => steps
            .iter()
            .find(|row| row.id == step)
            .map(|row| row.position),
        Err(err) => {
            tracing::debug!(%run, %err, "a promoted chat's steps did not read");
            None
        }
    };
    let kind = position
        .and_then(
            |position| match htui_orch::phase_at(run, &snapshot, position) {
                Ok(phase) => Some(phase.output_kind),
                Err(err) => {
                    tracing::debug!(%run, %err, "a promoted chat withholds `document_write`");
                    None
                }
            },
        )
        .filter(|kind| !kind.is_empty());
    (row.item_id, kind)
}

/// Blueprint D205: what a chat session records against.
#[derive(Debug)]
pub(super) enum ChatBinding {
    /// MOD-2's own chat: a `run(kind='chat')` minted at start, closed at the end. The flag is
    /// raised once that close has landed, and shared with the task's panic answer (MOD-24 review
    /// L3), which then leaves the run alone.
    Fresh(ChatRunSpec, Arc<AtomicBool>),
    /// MOD-4 plan D165: a promoted graph step. No run is minted and none is closed: the step's
    /// status is the engine's (`awaiting_approval`, promoted) and stays so when the session ends.
    Promoted {
        /// The promoted step, which keeps its id.
        step_id: StepId,
        /// The step's persisted rows, read through the writer (blueprint H-9): where the
        /// continuing recorder starts (plan D164).
        tail: Vec<SessionEvent>,
        /// MOD-37 M5: what the chat opens with if resuming the step's session fails. `Some`
        /// exactly when the opening is [`OpeningPath::Resume`] and the engine built its handoff
        /// (review M-1); `None` on a resume makes a failed start fail the chat, as before M5.
        fallback: Option<ResumeFallback>,
    },
}

impl ChatBinding {
    /// The step every row of the session is recorded against.
    pub(super) const fn step_id(&self) -> StepId {
        match self {
            Self::Fresh(chat, _) => chat.step_id,
            Self::Promoted { step_id, .. } => *step_id,
        }
    }

    /// The request a failed start is answered as: the one that opened the session.
    pub(super) const fn request(&self) -> &'static str {
        match self {
            Self::Fresh(..) => "chat_start",
            Self::Promoted { .. } => PROMOTE_STEP,
        }
    }

    /// Closes what the session opened when it ends with `status`. A promoted step's session
    /// opened nothing: `finish_chat_run` is never called for a graph step. A fresh chat's close
    /// that landed raises its closed flag (MOD-24 review L3); one that failed leaves it down, so a
    /// later panic's answer still tries.
    pub(super) async fn close(&self, writer: &Writer, status: RunStatus) {
        match self {
            Self::Fresh(chat, closed) => {
                if close_run(writer, chat, status).await {
                    closed.store(true, Ordering::Release);
                }
            }
            Self::Promoted { .. } => {}
        }
    }

    /// MOD-10 D6: writes `failure` onto a fresh chat's run **before** [`Self::close`].
    /// `fail_run` refuses a terminal run, and `finish_chat_run` neither guards the status nor
    /// touches `failure`, so this order is the one in which both writes land. A promoted step's
    /// run is the engine's (blueprint D205) and is never failed from here. A refused write is
    /// logged and the close still lands `failed` with no text, which is the behaviour before
    /// MOD-10.
    pub(super) async fn record_failure(&self, writer: &Writer, failure: &str) {
        if let Self::Fresh(chat, _) = self
            && let Err(err) = writer.fail_run(chat.run_id, failure, Utc::now()).await
        {
            tracing::error!(%err, run = %chat.run_id, "the chat run's failure could not be written");
        }
    }
}

/// MOD-55 P1: what `start` sends first.
#[derive(Debug)]
pub(super) enum Opening {
    /// `ChatStart`'s text, scrubbed in `start` before anything is minted, then again with the
    /// resolved scrubber in `run_chat` before the driver starts (MOD-86 D6, D7).
    Chat(String),
    /// `EditHelp`'s prompt: assembled and scrubbed before anything is minted (P2).
    Help(HelpPrompt),
    /// `RequirementRewrite`'s prompt (MOD-118 M3 D4): a help turn, assembled and scrubbed the
    /// same way.
    Rewrite(RewritePrompt),
}

/// MOD-118 M3 D4: what a help turn is for. Picks the request name its refusals are answered as
/// and its step's phase; everything else of help mode is shared.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum HelpPurpose {
    /// MOD-55: an editor's help.
    EditHelp,
    /// MOD-118 M3: the new-requirement modal's rewrite.
    RequirementRewrite,
}

impl HelpPurpose {
    /// The request a refusal is answered as: [`EDIT_HELP`] or [`REQUIREMENT_REWRITE`].
    pub(super) const fn request(self) -> &'static str {
        match self {
            Self::EditHelp => EDIT_HELP,
            Self::RequirementRewrite => REQUIREMENT_REWRITE,
        }
    }

    /// `chat` marked with this purpose's phase.
    pub(super) fn mark(self, chat: ChatRunSpec) -> ChatRunSpec {
        match self {
            Self::EditHelp => chat.for_edit_help(),
            Self::RequirementRewrite => chat.for_requirement_rewrite(),
        }
    }
}

/// MOD-55 P1: what a session `start` opened is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ChatMode {
    /// MOD-2's chat: turns until the user ends it.
    Conversation,
    /// A help turn (an editor's, or MOD-118's rewrite): one turn, then the session ends itself
    /// (P4).
    Help {
        /// The `prompt` row's section names ([`edit_help::sections`],
        /// [`requirement_rewrite::sections`]).
        sections: &'static [&'static str],
        /// What the turn is for.
        purpose: HelpPurpose,
    },
}

impl ChatMode {
    /// Whether this is a help turn.
    pub(super) const fn is_help(self) -> bool {
        matches!(self, Self::Help { .. })
    }

    /// The request a failed start is answered as: the purpose's for help, else the binding's.
    pub(super) const fn request(self, binding: &ChatBinding) -> &'static str {
        match self {
            Self::Help { purpose, .. } => purpose.request(),
            Self::Conversation => binding.request(),
        }
    }

    /// [`answering`]'s label: the help purpose's request name, or `"chat"`.
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Help { purpose, .. } => purpose.request(),
            Self::Conversation => "chat",
        }
    }
}

/// [`StoreRequest::name`] of a promotion (blueprint D209): what a promoted chat's refusals are
/// answered as, since the promotion is the request that opened it.
pub(super) const PROMOTE_STEP: &str = crate::run_worker::ORCH_NAMES[5];

/// How one turn ended.
pub(super) enum TurnEnd {
    /// The agent finished it.
    Done(StopReason),
    /// The user cancelled it, and the session is over.
    Cancelled,
    /// The per-run token cap was reached: the session is cancelled and the run **fails**
    /// (`docs/ANA-4.md` §7 `:1143-1150`, §11 criterion 8).
    ///
    /// Distinct from [`TurnEnd::Cancelled`] because the two close the run differently — a user's
    /// cancel is `RunStatus::Cancelled` and a breached cap is `Failed`, which is §7's own word for
    /// it ("marks the step failed"). The rows are already written by then: the `error` row the cap
    /// authored is what the chat tab shows (plan D73).
    CapExceeded,
}

/// MOD-86 D7: why a chat's session did not start: the transport refused it, or the text it was to
/// open with did not scrub clean and was never sent.
///
/// An enum rather than a `DriverError`. `DriverError::Scrub(Unmasked)` carries the rule but no
/// section name, so its message could not say "not sent: the handoff matches …" (D9); and a
/// `Transport("not sent …")` would claim a wire fault where nothing reached a wire, while
/// `falls_back` and D60's `Spawn` re-probe both read the error.
pub(super) enum StartFailure {
    Driver(DriverError),
    Refused(SectionRefused),
}

impl StartFailure {
    /// The sentence the `Failed` reply and the stream's `Failed` carry.
    pub(super) fn message(&self) -> String {
        match self {
            Self::Driver(err) => err.to_string(),
            Self::Refused(refused) => format!("not sent: {refused}"),
        }
    }
}

/// One chat session, start to finish.
///
/// Owns the driver, the writer, the recorder and the session handle; answers the `ChatStart`
/// request once the handshake is through (a spawn plus `initialize` plus `session/new` takes
/// seconds, and the store worker must not be blocked behind them).
pub async fn run_chat(args: ChatArgs) {
    let ChatArgs {
        driver,
        writer,
        binding,
        mut spec,
        prompt,
        policy,
        caps,
        mut commands,
        frames,
        grace,
        reprobe,
        project_caps,
        quota_latch,
        // Bound, not `_`: the lease lives until this task returns (MOD-11 D11, I-6).
        lease: _lease,
        mode,
        secrets,
    } = args;

    // MOD-10 D12/D13 (blueprint A-12): a provider project's secrets resolve here, in the chat's
    // own task, and a fresh chat's run is written only once they did. MOD-86 D7: read before
    // `secrets` is consumed, and the run is written only once the opening scrubbed clean too.
    let run_deferred = secrets.is_some() && matches!(binding, ChatBinding::Fresh(..));
    if let Some(ChatSecrets { source, project }) = secrets {
        match resolve_project(source.as_deref(), &project).await {
            Ok(resolved) => {
                // The `ResolvedSecrets` drops (zeroized) at the end of this arm; the copy in the
                // spec is OQ-C's documented residual.
                spec.env = resolved
                    .as_ref()
                    .map(|resolved| resolved.as_map().clone())
                    .unwrap_or_default();
            }
            Err(cause) => {
                // D13: the sentence a run fails with; nothing was written, nothing started. The
                // frames are the start-failure arm's below, with no run to close.
                let message = cause.refusal();
                frames.to_stream(StoreReply::Failed {
                    request: mode.request(&binding),
                    message: message.clone(),
                });
                frames.failed(message);
                return;
            }
        }
    }
    // MOD-10 D11 for chats: the scrubber is built from the very map the env holds.
    let (scrubber, short) = MinimalScrubber::from_resolved(&spec.env);
    if !short.is_empty() {
        tracing::warn!(
            step = %binding.step_id(),
            keys = ?short,
            "these secrets are shorter than the masking floor: injected, not masked"
        );
    }
    // MOD-86 D7, D9: the text the driver opens with, scrubbed with the resolved scrubber before
    // anything starts: a provider project's values are known only here. Every mode (blueprint
    // A-4): a help on a provider project was scrubbed in `start` without them. Idempotent over a
    // masked text, but masking can expose a credential prefix glued to a value (H-9), so this pass
    // can refuse what `start`'s accepted. A refusal precedes `frames.accept`: the tab holds no
    // session to send on, and the receiver drops with nothing in it.
    let section = match &binding {
        ChatBinding::Fresh(..) => "prompt",
        ChatBinding::Promoted { .. } => "opening",
    };
    let prompt = match scrub_section(&scrubber, &prompt, section) {
        Ok(masked) => masked,
        Err(refused) => {
            let message = format!("not sent: {refused}");
            frames.to_stream(StoreReply::Failed {
                request: mode.request(&binding),
                message: message.clone(),
            });
            // A provider chat's run is not written yet (D13's shape); any other fresh chat's is,
            // and closes `failed` as a start failure's does; a promoted step's is the engine's
            // (`close` is a no-op, D205).
            if !run_deferred {
                binding.close(&writer, RunStatus::Failed).await;
            }
            frames.failed(message);
            return;
        }
    };
    if run_deferred && let ChatBinding::Fresh(chat, closed) = &binding {
        if let Err(err) = writer.start_chat_run(chat).await {
            let message = err.to_string();
            frames.to_stream(StoreReply::Failed {
                request: mode.request(&binding),
                message: message.clone(),
            });
            frames.failed(message);
            return;
        }
        closed.store(false, Ordering::Release);
    }
    let step_id = binding.step_id();
    // Read before the spec moves into the driver: the tab's banner needs it (MOD-11 D18).
    let prompts = spec.prompt.is_some();

    // MOD-37 M5 (blueprint D5, H-6): one recorder, built before the first start, so a
    // `resume_failed` row and the handoff's `follow_up` after it come from the same continuing
    // recorder: a second one over the stale tail would reuse its `seq`. A start that fails drops a
    // recorder that wrote nothing (`Recorder` has no `Drop` side effect).
    let (ui_tx, mut ui_rx) = mpsc::channel(UI_FRAMES);
    let retain_raw = std::env::var(KEEP_RAW_ENV).is_ok_and(|value| value == "1");
    let mut recorder = match &binding {
        ChatBinding::Fresh(..) => {
            Recorder::new(&writer, &scrubber, step_id, retain_raw, Some(ui_tx))
        }
        // Plan D164: the step's log goes on past its last row, at its next turn, with its
        // pre-promotion spend in the running total and its prompt digest left alone.
        ChatBinding::Promoted { tail, .. } => {
            Recorder::continuing(&writer, &scrubber, step_id, retain_raw, Some(ui_tx), tail)
        }
    };
    // Two opt-in builders rather than two more `new` parameters, because most recorders in this
    // tree have neither (plan D66-D68, D70). The grace the cap's cancel takes is this runtime's
    // own `CANCEL_GRACE`, riding on `RunCap` so `htui_agent::record::pump` keeps its signature.
    recorder = recorder.with_quota_latch(quota_latch);
    if let Some(micros) = project_caps.run_micros {
        recorder = recorder.with_run_cap(RunCap {
            micros,
            grace,
            basis: CapBasis::Run,
        });
    }

    // The opening is a resume exactly when the spec resumes; a fallback is optional (review M-1).
    let resuming = spec.resume.is_some();
    let first = driver.start(spec.clone(), prompt.clone()).await;
    let fallback = match &binding {
        ChatBinding::Promoted { fallback, .. } => fallback.clone(),
        ChatBinding::Fresh(..) => None,
    };
    // MOD-37 M5: a promoted resume that fails is reported, then the chat opens with the handoff
    // in the same bind. `Ok` carries the session, the text recorded as its opening, how it opened
    // and the notice owed the tab; `Err` the refusal (the transport's, or MOD-86's scrub of the
    // handoff) and that notice.
    let started = match (first, fallback) {
        (Ok(session), _) => {
            let opening = if resuming {
                StepOpening::Resumed
            } else {
                StepOpening::Handoff
            };
            Ok((session, prompt, opening, None))
        }
        (Err(err), Some(fallback)) if falls_back(&err) => {
            let at = Utc::now();
            let notice = resume_failed_notice(&fallback.session_ref, &err.to_string());
            // The column first, so the Runs pane is truthful even if the row write fails.
            record_opening(&writer, step_id, StepOpening::ResumeFailed).await;
            // The row, at the step's current turn, before a second session can write. The tab is
            // sent what was written, scrubbed (review L-1); a row that could not be written has
            // no frame either, so the live view and a replay agree.
            let envelope = match recorder.record_notice(&notice, at).await {
                Ok(written) => Some(written),
                Err(record_err) => {
                    tracing::error!(%record_err, "the resume_failed row could not be written");
                    None
                }
            };
            // The second start: no resume, the handoff text.
            let handoff_spec = SessionSpec {
                resume: None,
                ..spec
            };
            // MOD-86 D7, D9: the handoff is scrubbed at its point of use, after the notice
            // (H-7: the resume did fail), before the second start.
            match scrub_section(&scrubber, &fallback.handoff, "handoff") {
                Err(refused) => Err((StartFailure::Refused(refused), envelope)),
                Ok(handoff) => match driver.start(handoff_spec, handoff.clone()).await {
                    Ok(session) => Ok((session, handoff, StepOpening::ResumeFailed, envelope)),
                    Err(err) => Err((StartFailure::Driver(err), envelope)),
                },
            }
        }
        (Err(err), _) => Err((StartFailure::Driver(err), None)),
    };

    let (mut session, opening_text, opening, notice) = match started {
        Ok(started) => started,
        Err((failure, notice)) => {
            // MOD-37 M5 (H-7): the report reaches the tab before the refusal.
            if let Some(notice) = notice {
                frames.event(notice);
            }
            let message = failure.message();
            frames.to_stream(StoreReply::Failed {
                request: mode.request(&binding),
                message: message.clone(),
            });
            binding.close(&writer, RunStatus::Failed).await;
            frames.failed(message);
            // Plan D60. A failure to *spawn* is a fact about this box's row, not about the
            // conversation: the adapter it names is gone, moved by a self-update, or no longer
            // executable, and the row still says otherwise. It is refreshed here, in what is left
            // of this task's life — `run_chat` is spawned in production and awaited inline by the
            // harness, so this is off the worker's `select!` arm either way (`R-NF-3`) and
            // deterministic in a test. The command receiver goes first, so a command that arrives
            // meanwhile is refused as "this chat has ended" rather than queued for nobody.
            //
            // `Spawn` alone (blueprint H-8): `Unresolved` names the tool in its own message and
            // `Transport` is about the wire, not the row. And no transport fallback of any kind —
            // a CLI agent is its own registry row, never a degraded mode of an ACP one.
            if let (StartFailure::Driver(DriverError::Spawn(_)), Some(reprobe)) =
                (&failure, reprobe)
            {
                drop(commands);
                run_reprobe(reprobe).await;
            }
            return;
        }
    };

    frames.accept(StoreReply::ChatAccepted {
        step_id,
        session_ref: session.session_ref().cloned(),
        caps,
        prompts,
    });
    // MOD-37 M5 (H-8): a promoted chat's opening, written only once its start succeeded.
    // `resume_failed` was written before the fallback start; a fresh chat records none.
    if matches!(binding, ChatBinding::Promoted { .. }) && opening != StepOpening::ResumeFailed {
        record_opening(&writer, step_id, opening).await;
    }
    // H-7: after the acceptance, before the opening.
    if let Some(envelope) = notice {
        frames.event(envelope);
    }

    let now = Utc::now();
    match &binding {
        ChatBinding::Fresh(..) => {
            let sections = match mode {
                ChatMode::Help { sections, .. } => help_sections(sections),
                ChatMode::Conversation => prompt_sections(),
            };
            if let Err(err) = recorder.record_prompt(&opening_text, sections, now).await {
                tracing::error!(%err, "the prompt row could not be written");
            }
            frames.local("prompt", json!({ "text": opening_text }), now);
        }
        // ANA-5 criterion 18: the opening — the handoff prompt, or the resume sentence — is the
        // step's next `follow_up`, never a second `prompt` (which would rewrite the digest).
        ChatBinding::Promoted { .. } => {
            if let Err(err) = recorder.record_follow_up(&opening_text, now).await {
                tracing::error!(%err, "the opening's follow-up row could not be written");
            }
            frames.event(follow_up_frame(&opening_text, now));
        }
    }

    // Every call this session has seen, so a permission request can be evaluated against the tool
    // call it gates (`htui_agent::permission`).
    let mut calls: HashMap<String, ToolCallEvent> = HashMap::new();
    let mut status = RunStatus::Done;
    let mut last_stop = StopReason::EndTurn;
    // MOD-87 D1: the follow-ups a conversation was sent mid-turn, served between turns in order.
    let mut deferred: VecDeque<ChatCommand> = VecDeque::new();

    'chat: loop {
        match run_turn(
            session.as_mut(),
            &mut recorder,
            &mut ui_rx,
            &mut commands,
            &mut deferred,
            &policy,
            &mut calls,
            &frames,
            grace,
            mode.is_help(),
        )
        .await
        {
            Ok(TurnEnd::Done(stop)) => last_stop = stop,
            Ok(TurnEnd::Cancelled) => {
                status = RunStatus::Cancelled;
                last_stop = StopReason::Cancelled;
                break;
            }
            // The cap: the session is already cancelled and its two closing rows are already
            // written, so all that is left is how the *run* closes. `Failed` is §7's own word
            // ("marks the step failed"), and no `frames.failed` goes with it — plan D73 rules that
            // the `error` row the cap authored is the visibility, and it reached the tab through
            // the recorder's channel a moment ago.
            Ok(TurnEnd::CapExceeded) => {
                status = RunStatus::Failed;
                last_stop = StopReason::Cancelled;
                break;
            }
            Err(err) => {
                tracing::warn!(%err, "the chat session ended with a transport error");
                status = RunStatus::Failed;
                // The stop reason follows the **log**, not the error (review L-1). A turn that
                // failed *after* the cap fired has `error{cap_exceeded}` and `done{cancelled}` as
                // its last two rows — the H-2 path writes them from `finish` even when the flush
                // that was supposed to fails — so `Ended{EndTurn}` here would leave the tab's
                // closing frame contradicting the row underneath it. Every other failure keeps the
                // last turn's own reason, which is what it always was.
                if recorder.cap_breach().is_some() {
                    last_stop = StopReason::Cancelled;
                }
                frames.failed(err.to_string());
                break;
            }
        }

        // MOD-55 P4: a help session is one turn, ended exactly as a cancel between turns ends a
        // chat: nothing was cut, so the run closes `done` with the turn's own stop reason, and the
        // `Ended` below is the stream's last frame. A `ChatCancel` that raced the turn's end is
        // answered after the loop (MOD-55 review H1).
        if mode.is_help() {
            if let Err(err) = session.cancel(grace).await {
                tracing::debug!(%err, "the help session did not close gracefully");
            }
            drain(session.as_mut(), &mut recorder, &mut ui_rx, &frames).await;
            break;
        }

        // Between turns the session idles on the user, not on the wire: a closed transport is
        // noticed by the next command rather than here (a `next_event` here would end every chat
        // the moment its first turn closed). MOD-87 blueprint A-1: the wait leaves only to start
        // a turn or to end the chat. A refused command keeps it waiting; falling through to the
        // next turn with nothing sent would pull an idle session (`Closed` on the fake, a wedge
        // on a real transport). D2: the follow-ups deferred mid-turn go first, in order.
        let (text, reply) = loop {
            let command = match deferred.pop_front() {
                Some(command) => Some(command),
                None => commands.recv().await,
            };
            match command {
                // MOD-86 D8: scrubbed before it is sent. D5: a refusal is answered at the send's
                // own address, naming the section and the rule; nothing is sent, recorded or
                // framed, and the chat goes on waiting on the user.
                Some(ChatCommand::Send { text, reply }) => {
                    match scrub_section(&scrubber, &text, "follow-up") {
                        Ok(masked) => break (masked, reply),
                        Err(refused) => frames.reply(
                            &reply,
                            StoreReply::Failed {
                                request: "chat_send",
                                message: format!("not sent: {refused}"),
                            },
                        ),
                    }
                }
                Some(ChatCommand::Answer { reply, .. }) => {
                    frames.reply(
                        &reply,
                        StoreReply::Failed {
                            request: "chat_answer",
                            message: "no permission request is waiting".to_owned(),
                        },
                    );
                }
                // Ending a chat **between** turns is not a cancellation: nothing was cut, the user
                // is simply finished, and the run closes `done` with the last turn's own stop
                // reason (a turn cut mid-flight is the `TurnEnd::Cancelled` arm above, which
                // closes `cancelled`).
                Some(ChatCommand::Cancel { reply }) => {
                    let _ = session.cancel(grace).await;
                    drain(session.as_mut(), &mut recorder, &mut ui_rx, &frames).await;
                    if let Some(reply) = reply {
                        frames.reply(
                            &reply,
                            StoreReply::Chat(ChatFrame::Ended {
                                stop_reason: last_stop,
                            }),
                        );
                    }
                    break 'chat;
                }
                // The runtime is gone: end the session rather than leave a child running. Same
                // rule — no turn was open, so the run is done rather than cancelled.
                None => {
                    let _ = session.cancel(grace).await;
                    drain(session.as_mut(), &mut recorder, &mut ui_rx, &frames).await;
                    break 'chat;
                }
            }
        };
        if let Err(err) = session.send_follow_up(text.clone()).await {
            frames.reply(
                &reply,
                StoreReply::Failed {
                    request: "chat_send",
                    message: err.to_string(),
                },
            );
            status = RunStatus::Failed;
            frames.failed(err.to_string());
            break;
        }
        let at = Utc::now();
        if let Err(err) = recorder.record_follow_up(&text, at).await {
            tracing::error!(%err, "the follow-up row could not be written");
        }
        // **Once**, at the request's own address: the frame passes `App::is_fresh` from either
        // address, so sending it to the stream as well would render the same follow-up twice.
        // Every request is answered exactly once, including the ones that succeed
        // (`ChatCommand`'s contract).
        frames.reply(
            &reply,
            StoreReply::Chat(ChatFrame::Event(Box::new(follow_up_frame(&text, at)))),
        );
    }

    // MOD-55 review H1: every command is answered exactly once, so a help answers what is still
    // queued as it ends rather than dropping it with the receiver, and before its recorder closes
    // (its pinned frame order). A conversation answers its own at the very end (MOD-87 D3).
    if mode.is_help() {
        answer_queued(&mut deferred, &mut commands, &frames, last_stop).await;
    }

    if let Err(err) = recorder.finish().await {
        tracing::error!(%err, "the recorder did not close cleanly");
        status = RunStatus::Failed;
        let failure = chat_failure(&err);
        if let Some(failure) = &failure {
            binding.record_failure(&writer, failure).await;
        }
        // MOD-55 A-7: a refused row reached the tab as no frame (`Recorder::refuse` tells the UI
        // nothing), so a help's reply as the tab assembled it may be missing text. Saying so
        // before the `Ended` is what keeps a partial reply from being offered as a proposal. A
        // chat keeps its behaviour: its transcript shows the `scrub_residue` row on replay.
        if mode.is_help() {
            frames.failed(failure.unwrap_or_else(|| "the reply could not be recorded".to_owned()));
        }
    }
    binding.close(&writer, status).await;
    frames.ended(last_stop);
    // MOD-87 D3: a conversation answers what is still queued **last**. Blueprint D206 reads a
    // closed receiver as a returned task (`live_steps`, `bind_promoted`'s guard and sweep), so it
    // may close only once the run is closed and the stream has ended: closing earlier would let a
    // promotion bind this step while this chat still writes rows.
    if !mode.is_help() {
        answer_queued(&mut deferred, &mut commands, &frames, last_stop).await;
    }
}

/// Drives one turn: pulls events, records them, and serves commands throughout: while a request
/// is parked, and ahead of every pull.
///
/// This is [`htui_agent::record::pump`]'s shape with one difference the plan's D28 did not have:
/// `pump` cannot cross a parked permission request — `next_event` refuses while one is
/// outstanding, on every transport — so the pull and the command channel have to be served by the
/// same loop.
///
/// Commands are served **while pulling** too, ahead of the pull, in every mode (MOD-55 review H1
/// for a help, MOD-87 D1 for a chat), so an `Esc` mid-reply cancels the session at once rather
/// than after the agent's `Done`. Both transports' `next_event` is cancel-safe (an mpsc `recv`),
/// so a command that wins drops no event. `help` only decides what a mid-turn `Send` gets: a help
/// refuses it, a chat pushes it onto `deferred` for `run_chat` to send after the turn (the tab's
/// type-ahead).
#[expect(
    clippy::too_many_arguments,
    reason = "one turn's collaborators; a struct would rename the arity without reducing it"
)]
pub(super) async fn run_turn(
    session: &mut dyn AgentSession,
    recorder: &mut Recorder<'_, Writer>,
    ui: &mut mpsc::Receiver<DriverEnvelope>,
    commands: &mut mpsc::UnboundedReceiver<ChatCommand>,
    deferred: &mut VecDeque<ChatCommand>,
    policy: &PermissionPolicy,
    calls: &mut HashMap<String, ToolCallEvent>,
    frames: &Frames,
    grace: Duration,
    help: bool,
) -> Result<TurnEnd, DriverError> {
    let mut parked: Option<PermissionRequestId> = None;

    loop {
        if parked.is_some() {
            // Nothing may be pulled until the agent has its answer.
            match commands.recv().await {
                Some(ChatCommand::Answer {
                    request_id,
                    answer,
                    reply,
                }) => {
                    // A second tap on the same digit, or an answer that raced the frame saying it
                    // was already answered, is a stale request — **not** a reason to end the
                    // conversation. It is refused at its own address and the turn goes on.
                    if parked.as_ref() != Some(&request_id) {
                        frames.reply(
                            &reply,
                            StoreReply::Failed {
                                request: "chat_answer",
                                message: format!("no permission request `{request_id}` is waiting"),
                            },
                        );
                        continue;
                    }
                    session
                        .answer_permission(request_id.clone(), answer.clone())
                        .await?;
                    // **One** frame, addressed to the request that caused it: it passes
                    // `App::is_fresh` either way, and a second copy at the stream's address would
                    // render the same answer twice.
                    record_answer(
                        recorder,
                        &request_id,
                        &answer,
                        AnsweredBy::User,
                        frames,
                        Some(&reply),
                    )
                    .await;
                    parked = None;
                }
                Some(ChatCommand::Cancel { reply }) => {
                    session.cancel(grace).await?;
                    if let Some(request_id) = parked.take() {
                        record_answer(
                            recorder,
                            &request_id,
                            &PermissionAnswer::Cancelled,
                            AnsweredBy::Policy,
                            frames,
                            None,
                        )
                        .await;
                    }
                    drain(session, recorder, ui, frames).await;
                    if let Some(reply) = reply {
                        frames.reply(
                            &reply,
                            StoreReply::Chat(ChatFrame::Ended {
                                stop_reason: StopReason::Cancelled,
                            }),
                        );
                    }
                    return Ok(TurnEnd::Cancelled);
                }
                Some(ChatCommand::Send { reply, .. }) => {
                    frames.reply(
                        &reply,
                        StoreReply::Failed {
                            request: "chat_send",
                            message: "answer the permission request first".to_owned(),
                        },
                    );
                }
                None => return Ok(TurnEnd::Cancelled),
            }
            continue;
        }

        // The branches' futures are dropped before a handler runs, so the command arm may use
        // the session the pull borrowed.
        let pulled = tokio::select! {
            biased;
            command = commands.recv() => {
                match turn_command(help, deferred, session, recorder, ui, frames, grace, command)
                    .await
                {
                    Some(end) => return Ok(end),
                    None => continue,
                }
            }
            pulled = session.next_event() => pulled,
        };
        let Some(envelope) = pulled? else {
            // The stream ended without a `done`. That is a transport that died mid-turn, not a
            // turn that finished: reporting it as `EndTurn` would close the run `done`, leave no
            // `done` row in the log, and tell the tab nothing.
            return Err(DriverError::Closed);
        };
        let event = envelope.event.clone();
        // Plan D69 as amended (blueprint P-1): the recorder **detects** the per-run cap and this
        // loop — the one that holds the session in production — performs the cancel, through the
        // same `enforce_breach` `htui_agent::record::pump` calls. `pump` cannot be reused here
        // (`next_event` refuses while a permission request is parked, which is this function's
        // whole reason for existing), so the sequence is shared and the loops are not.
        if let Some(breach) = record(recorder, envelope, ui, frames).await {
            enforce_cap_breach(session, recorder, breach).await?;
            // The two closing rows the sequence just wrote, as frames: `enforce_breach` records
            // through the recorder's channel like everything else, and nothing else drains it.
            forward(ui, frames);
            return Ok(TurnEnd::CapExceeded);
        }

        match event {
            DriverEvent::ToolCall(call) => {
                calls.insert(call.tool_call_id.clone(), call);
            }
            DriverEvent::PermissionRequest(request) => {
                let call = request.tool_call_id.as_ref().and_then(|id| calls.get(id));
                // Stages 1 and 2 of ANA-4 §4.3 decide here, where the recorder is; stage 3 parks
                // the request and the user decides.
                match htui_agent::permission::evaluate(policy, call, &request.options) {
                    Some(answered) => {
                        let answer = PermissionAnswer::Selected(answered.option_id.clone());
                        session
                            .answer_permission(request.request_id.clone(), answer.clone())
                            .await?;
                        tracing::info!(
                            stage = ?answered.stage,
                            reason = %answered.reason,
                            "a permission request was answered by policy"
                        );
                        record_answer(
                            recorder,
                            &request.request_id,
                            &answer,
                            AnsweredBy::Policy,
                            frames,
                            None,
                        )
                        .await;
                    }
                    None => parked = Some(request.request_id.clone()),
                }
            }
            DriverEvent::Done(done) => return Ok(TurnEnd::Done(done.stop_reason)),
            _ => {}
        }
    }
}

/// A command a turn read while pulling, nothing parked: a help's (MOD-55 review H1) or a chat's
/// (MOD-87 D1). `Some` ends the turn; every command is answered at its own address, once.
///
/// A cancel ends the session now, as the parked path's does: the run closes `cancelled` and the
/// cancel is answered `Ended{Cancelled}`. A runtime that let go of the channel ends it the same
/// way, with nobody to answer. Nothing is parked, so `Answer` is refused and the turn goes on. A
/// help has no follow-up, so its `Send` is refused too; a chat's is pushed onto `deferred` and
/// sent once the turn is done, in order (the tab's type-ahead, `chat/mod.rs`'s `submit`).
#[expect(
    clippy::too_many_arguments,
    reason = "one turn's collaborators plus the command"
)]
pub(super) async fn turn_command(
    help: bool,
    deferred: &mut VecDeque<ChatCommand>,
    session: &mut dyn AgentSession,
    recorder: &mut Recorder<'_, Writer>,
    ui: &mut mpsc::Receiver<DriverEnvelope>,
    frames: &Frames,
    grace: Duration,
    command: Option<ChatCommand>,
) -> Option<TurnEnd> {
    let reply = match command {
        Some(ChatCommand::Cancel { reply }) => reply,
        None => None,
        Some(ChatCommand::Send { reply, .. }) if help => {
            frames.reply(
                &reply,
                StoreReply::Failed {
                    request: "chat_send",
                    message: "a help turn takes no follow-up".to_owned(),
                },
            );
            return None;
        }
        Some(command @ ChatCommand::Send { .. }) => {
            deferred.push_back(command);
            return None;
        }
        Some(ChatCommand::Answer {
            request_id, reply, ..
        }) => {
            frames.reply(
                &reply,
                StoreReply::Failed {
                    request: "chat_answer",
                    message: format!("no permission request `{request_id}` is waiting"),
                },
            );
            return None;
        }
    };
    // Logged and not returned: the kill that follows a failed graceful cancel still ends the
    // session, and the cancel is owed its answer either way.
    if let Err(err) = session.cancel(grace).await {
        tracing::debug!(%err, "the session did not cancel gracefully");
    }
    drain(session, recorder, ui, frames).await;
    if let Some(reply) = reply {
        frames.reply(
            &reply,
            StoreReply::Chat(ChatFrame::Ended {
                stop_reason: StopReason::Cancelled,
            }),
        );
    }
    Some(TurnEnd::Cancelled)
}

/// What is still queued when a chat ends, each answered once at its own address: a help's
/// (MOD-55 review H1) and a conversation's (MOD-87 D3).
///
/// The receiver is closed first, so a command sent from now on is refused by the runtime as "this
/// chat has ended" and none can slip in behind this drain. The follow-ups deferred mid-turn go
/// first: they arrived before anything still in the channel. A cancel is answered as a chat
/// answers a cancel between turns — `Ended` with the last stop reason, which is the stream's own
/// closing frame too, so the tab's `Cancelling` closes on either; a send or an answer has nothing
/// left to reach and is refused with the runtime's sentence.
///
/// Placement: a help calls this before its recorder closes; a conversation as the very last thing
/// it does, because closing the receiver is what tells `live_steps` and `bind_promoted` the task
/// has returned (blueprint D206).
pub(super) async fn answer_queued(
    deferred: &mut VecDeque<ChatCommand>,
    commands: &mut mpsc::UnboundedReceiver<ChatCommand>,
    frames: &Frames,
    last_stop: StopReason,
) {
    commands.close();
    for command in deferred.drain(..) {
        answer_ended(frames, command, last_stop);
    }
    while let Some(command) = commands.recv().await {
        answer_ended(frames, command, last_stop);
    }
}

/// One command [`answer_queued`] found, answered as an ended chat answers it.
pub(super) fn answer_ended(frames: &Frames, command: ChatCommand, last_stop: StopReason) {
    let (reply, answer) = match command {
        ChatCommand::Cancel { reply: None } => return,
        ChatCommand::Cancel { reply: Some(reply) } => (
            reply,
            StoreReply::Chat(ChatFrame::Ended {
                stop_reason: last_stop,
            }),
        ),
        ChatCommand::Send { reply, .. } => (reply, ended("chat_send")),
        ChatCommand::Answer { reply, .. } => (reply, ended("chat_answer")),
    };
    frames.reply(&reply, answer);
}

/// The runtime's "this chat has ended" refusal, as `request`.
pub(super) fn ended(request: &'static str) -> StoreReply {
    StoreReply::Failed {
        request,
        message: "this chat has ended".to_owned(),
    }
}

/// Records one envelope, forwards the scrubbed copy the recorder made of it, and hands back the
/// per-run cap verdict.
///
/// The frame comes from the recorder's own channel, never from the envelope this function was
/// handed: what reaches the screen must be masked exactly as what reached the store (`R-SEC-3`).
///
/// A recording failure is logged and **not** returned, as it always was: the turn goes on and
/// `finish` reports it, and there is no verdict to answer because the call that failed produced
/// none.
///
/// That last clause is the whole of it, and it used to read "a row the store never took spent
/// nothing" — which was wrong on one path (review M-1). A `usage` row is summed and compared
/// **before** the flush that persists it, so a store that refuses that flush leaves a session
/// whose spend is counted and whose cap is spent. The recorder therefore hands the verdict back on
/// that path rather than the error (`Recorder::record_unreadable`), and this arm's `None` means
/// only what it says: nothing to cancel over.
pub(super) async fn record(
    recorder: &mut Recorder<'_, Writer>,
    envelope: DriverEnvelope,
    ui: &mut mpsc::Receiver<DriverEnvelope>,
    frames: &Frames,
) -> Option<CapBreach> {
    let breach = match recorder.record(envelope).await {
        Ok(breach) => breach,
        Err(err) => {
            tracing::error!(%err, "an event could not be recorded");
            None
        }
    };
    forward(ui, frames);
    breach
}

/// Drains the recorder's render channel into the reply stream.
///
/// Extracted from [`record`] because the cap's closing sequence writes two rows without going
/// through it, and their frames have to reach the tab the same way every other row's does.
pub(super) fn forward(ui: &mut mpsc::Receiver<DriverEnvelope>, frames: &Frames) {
    while let Ok(frame) = ui.try_recv() {
        frames.event(frame);
    }
}

/// Pulls what is left of a cancelled session into the log.
pub(super) async fn drain(
    session: &mut dyn AgentSession,
    recorder: &mut Recorder<'_, Writer>,
    ui: &mut mpsc::Receiver<DriverEnvelope>,
    frames: &Frames,
) {
    while let Ok(Some(envelope)) = session.next_event().await {
        let done = matches!(envelope.event, DriverEvent::Done(_));
        // The cap verdict is discarded here on purpose: this session is already being cancelled,
        // and a second cancel over a row pulled *by* the first would be a cancel of a cancel.
        record(recorder, envelope, ui, frames).await;
        if done {
            break;
        }
    }
}

/// Writes the `permission_answer` row and its frame.
pub(super) async fn record_answer(
    recorder: &mut Recorder<'_, Writer>,
    request_id: &PermissionRequestId,
    answer: &PermissionAnswer,
    by: AnsweredBy,
    frames: &Frames,
    // Where the frame goes: the request that asked, when a user's answer caused it, else the
    // stream's own address (a policy answer nobody asked for).
    to: Option<&ReplyAddr>,
) {
    let (option_id, cancelled) = match answer {
        PermissionAnswer::Selected(option_id) => (Some(option_id.clone()), false),
        PermissionAnswer::Cancelled => (None, true),
    };
    let at = Utc::now();
    if let Err(err) = recorder
        .record_permission_answer(request_id, option_id.as_deref(), by, cancelled, at)
        .await
    {
        tracing::error!(%err, "the permission answer row could not be written");
    }
    let frame = DriverEnvelope {
        event: DriverEvent::Other(OtherEvent {
            update: "permission_answer".to_owned(),
            // The **same** key set the recorder writes, `denied` included (D94). A live frame and
            // the row it replays as are read by one function
            // (`chat/transcript.rs::resolve_permission`), so a key present in one and absent in the
            // other is a transcript that renders differently depending on whether you are watching
            // it or reopening it — which is the asymmetry D94 was raised to close, in its other
            // direction.
            //
            // The expression is `record_permission_answer`'s own: `htui` authors exactly two
            // answers, a picked option and a cancellation, so neither is ever a refusal. It is
            // written out rather than defaulted so that the day a third kind of answer exists, this
            // reads as a claim to re-check instead of as a `false` nobody chose.
            body: json!({
                "request_id": request_id.as_str(),
                "option_id": option_id,
                "by": by.as_str(),
                "cancelled": cancelled,
                "denied": option_id.is_none() && !cancelled,
            }),
        }),
        raw: None,
        at,
    };
    match to {
        Some(addr) => frames.reply(addr, StoreReply::Chat(ChatFrame::Event(Box::new(frame)))),
        None => frames.event(frame),
    }
}

/// The frame a follow-up produces, shaped as the `other` row the tab renders.
pub(super) fn follow_up_frame(text: &str, at: DateTime<Utc>) -> DriverEnvelope {
    DriverEnvelope {
        event: DriverEvent::Other(OtherEvent {
            update: "follow_up".to_owned(),
            body: json!({ "text": text }),
        }),
        raw: None,
        at,
    }
}

/// The `sections[]` of the `prompt` row.
///
/// A chat's prompt is what the user typed, so it is one section. ANA-5's assembler fills this with
/// the real section list in milestone 9, and the row's shape does not change when it does.
pub(super) fn prompt_sections() -> Value {
    json!([{ "name": "chat", "tokens": Value::Null, "trimmed": false }])
}

/// MOD-10 D6: the `run.failure` a chat records when its recorder refused a payload, or `None`
/// for any other recorder error (which closes `failed` with no text, as before). Names the rule,
/// never the text or the JSON pointer.
pub(super) fn chat_failure(err: &RecordError) -> Option<String> {
    match err {
        RecordError::Unmasked(unmasked) => {
            Some(htui_orch::RunFailure::scrub_refused("chat", unmasked).to_string())
        }
        RecordError::Store(_) | RecordError::Encode(_) => None,
    }
}

/// Closes the chat's `run` / `run_step` pair, so it stops counting as an active run. Whether the
/// close landed; a failure is logged here.
pub(super) async fn close_run(writer: &Writer, chat: &ChatRunSpec, status: RunStatus) -> bool {
    match writer
        .finish_chat_run(chat.run_id, chat.step_id, status, Utc::now())
        .await
    {
        Ok(()) => true,
        Err(err) => {
            tracing::error!(%err, "the chat run could not be closed");
            false
        }
    }
}

/// The `session_started` banner body, for a caller that wants the agent-side id out of a frame.
#[must_use]
pub fn session_ref_of(envelope: &DriverEnvelope) -> Option<&str> {
    match &envelope.event {
        DriverEvent::Other(other) if other.update == SESSION_STARTED => {
            other.body.get("session_id").and_then(Value::as_str)
        }
        _ => None,
    }
}

/// Renders a store error into the reply the asking view receives.
pub(super) fn failed(request: &'static str, err: &StoreError) -> StoreReply {
    StoreReply::Failed {
        request,
        message: err.to_string(),
    }
}
