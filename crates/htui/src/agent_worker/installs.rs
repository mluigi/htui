//! Tool paths, plans, installs, target installs, tool plans, the catalogue update, tool versions
//! and bundle readiness.

use super::*;

/// A `SetToolPaths` field refusal (MOD-66 D9): `Failed` with its own sentence, answered on the
/// arm.
pub(super) fn refuse_tool_paths(message: String) -> Result<Served, StoreError> {
    Ok(Served::Reply(StoreReply::Failed {
        request: SET_TOOL_PATHS,
        message,
    }))
}

/// First D9's `is_file` check of every path: a path that is not a file is the task's one answer,
/// `Failed` with the tool-naming sentence the arm's refusals use, and nothing is written.
///
/// Then one probe of one row over the requested map, written whatever it found (MOD-66 D9):
/// [`probe_snapshot`], never `probe_agent`, so D51's `Kept` cannot swallow the edit (B1). Exactly
/// one reply at the request's address: `AgentWritten { agents, ToolPaths { id, name, status } }`,
/// or `Failed { "set_tool_paths" }` when the write fails. A re-read that fails after an applied
/// write also answers `Failed` (`agent_settings::serve`'s known residue, B15).
///
/// `upsert_agent_box` applies `enabled AND NOT user_off`, so a row switched off on this box stays
/// off with no code here (MOD-23 D243).
pub(super) async fn run_tool_paths(args: ToolPathsArgs) {
    let ToolPathsArgs {
        backend,
        writer,
        box_id,
        agent,
        paths,
        env,
        frames,
        claim,
    } = args;
    // D9's last check, here rather than on the arm: `metadata` on a hung mount would stall every
    // tab's store requests (review L1). `BTreeMap` order, so the first refusal is the same one
    // every time.
    for (tool, path) in &paths {
        if !htui_agent::probe::is_file(std::path::Path::new(path)).await {
            drop(claim);
            frames.reply(
                &frames.addr(),
                StoreReply::Failed {
                    request: SET_TOOL_PATHS,
                    message: format!("`{tool}`: `{path}` is not a file on this box"),
                },
            );
            return;
        }
    }
    let ctx = ProbeContext {
        env,
        now: Utc::now(),
    };
    let snapshot = probe_snapshot(&agent, &paths, &ctx, &SpawnTier2::default()).await;
    let row = agent_box_row(&agent, box_id, &snapshot, ctx.now);
    let reply = match writer.upsert_agent_box(&row).await {
        Err(err) => failed(SET_TOOL_PATHS, &err),
        Ok(_) => match backend.agents().await {
            Ok(agents) => {
                let name = agents
                    .iter()
                    .find(|summary| summary.agent.id == agent.id)
                    .map_or_else(|| agent.name.clone(), |summary| summary.agent.name.clone());
                StoreReply::AgentWritten {
                    agents,
                    outcome: AgentWrite::ToolPaths {
                        id: agent.id,
                        name,
                        status: snapshot.status,
                    },
                }
            }
            Err(err) => failed(SET_TOOL_PATHS, &err),
        },
    };
    // Before the answer: a request the reply prompts finds the row's claim free.
    drop(claim);
    frames.reply(&frames.addr(), reply);
}

/// The writer of a backend that can hold an `agent_box` row, or the refusal that names why not.
///
/// An offline backend hands out no writer (MOD-25), which this answers with
/// `REGISTRY_ON_SERVER_ONLY` (plan D52): the whole point of asking here is to hear that sentence
/// before the work rather than after it.
pub(super) fn recording_writer(backend: &Backend) -> Result<Writer, StoreError> {
    let writer = backend
        .writer()
        .ok_or_else(|| StoreError::Unreachable(htui_store::REGISTRY_ON_SERVER_ONLY.to_owned()))?;
    Ok(writer)
}

/// This box's id, or the refusal that says it has never been registered.
pub(super) async fn registered_box(backend: &Backend) -> Result<BoxId, StoreError> {
    Ok(backend
        .box_info()
        .await?
        .ok_or_else(|| StoreError::NotFound {
            entity: "box",
            id: "this box is not registered".to_owned(),
        })?
        .box_id)
}

/// One registry row with this box's `agent_box` for it, or a `NotFound` naming the id.
pub(super) async fn row_for(
    backend: &Backend,
    agent_id: AgentId,
) -> Result<htui_core::model::AgentSummary, StoreError> {
    backend
        .agents()
        .await?
        .into_iter()
        .find(|summary| summary.agent.id == agent_id)
        .ok_or_else(|| StoreError::NotFound {
            entity: "agent",
            id: agent_id.to_string(),
        })
}

/// `Ok` when the row says where its adapter comes from (MOD-20 D12).
///
/// Read off the document the loop already holds, so `Settings > i` on a `NodePackage`-served row
/// costs no request at all. A `launch` that does not parse declares nothing, source included —
/// the pre-flight reaches the same conclusion from the same document, and this is its sentence.
pub(super) fn declares_a_source(agent: &Agent) -> Result<(), StoreError> {
    // MOD-7 blueprint F-E: the one reading the Settings section and the box probe share.
    if htui_agent::launch::declares_install(&agent.launch) {
        return Ok(());
    }
    Err(StoreError::Backend(
        PlanError::NoSource {
            agent: agent.name.clone(),
        }
        .to_string(),
    ))
}

/// The pre-flight, in its own task: one registry read, one `HEAD`, no archive byte (MOD-20 D13).
///
/// A plain `async fn` over an owned argument struct, like [`run_chat`]: production spawns it and a
/// harness can poll it, and neither has to know which.
///
/// Three shapes of answer, because the section renders three things. A plan is a consent pane. A
/// network failure is the by-hand steps, which is the one failure the user can route around
/// (MOD-20 D20). Everything else is a sentence on the status line, addressed as an ordinary
/// request failure — a refusal is not an install stream that has begun.
pub(super) async fn run_plan(args: PlanArgs, cancel: CancellationToken) {
    let PlanArgs {
        config,
        agent,
        cwd,
        frames,
    } = args;
    let addr = frames.addr();

    // Here and not on the loop: `Client::build` can fail, and a failure inside a `select!` arm
    // would be a panic that takes the worker with it (blueprint P-13).
    let installer = match Installer::new(config.clone()) {
        Ok(installer) => installer,
        Err(err) => {
            frames.reply(
                &addr,
                StoreReply::Install(InstallFrame::Failed {
                    message: err.to_string(),
                    manual: None,
                }),
            );
            return;
        }
    };
    let env = config.apply_to(ProbeEnv::host(cwd));

    let planned = tokio::select! {
        // The pre-flight has no cancellation of its own — it is one `GET` and one `HEAD`, both
        // already bounded by the registry timeout — so `x` during it is served here, by dropping
        // the future.
        () = cancel.cancelled() => {
            frames.reply(&addr, StoreReply::Install(InstallFrame::Cancelled));
            return;
        }
        planned = plan_install(&installer, &agent, &env, Utc::now()) => planned,
    };

    let reply = match planned {
        Ok(plan) => StoreReply::Install(InstallFrame::Plan(Box::new(plan))),
        Err(PlanError::Network { message, manual }) => StoreReply::Install(InstallFrame::Failed {
            message,
            manual: Some(manual),
        }),
        Err(err) => StoreReply::Failed {
            request: "install_plan",
            message: err.to_string(),
        },
    };
    frames.reply(&addr, reply);
}

/// The confirmed install, in its own task: fetch, verify, unpack, promote, re-probe (MOD-20 D16).
///
/// Every frame goes to the `InstallConfirm`'s own address, which is what makes one request many
/// replies (plan D18) and what `App::is_fresh` passes until the section confirms another install.
///
/// **The row is written before the terminal frame.** The section issues a
/// [`StoreRequest::Agents`] the moment it sees [`InstallFrame::Done`], and a read that overtook
/// the write would show the box as it was before the install — the one ordering this task is
/// responsible for. A write that fails is a failure *of the install*: the tree is on disk and
/// nothing records it, which is exactly what the user needs to be told.
///
/// The status is never this task's. `R-AGT-6`: whatever the pipeline achieved, what the row says
/// is what `probe_agent` decided, and the outcome carries it through unread.
pub(super) async fn run_install(args: InstallArgs) {
    let InstallArgs {
        config,
        plan,
        writer,
        box_id,
        agent,
        existing,
        cwd,
        cancel,
        frames,
    } = args;
    let addr = frames.addr();

    let installer = match Installer::new(config.clone()) {
        Ok(installer) => installer,
        Err(err) => {
            frames.reply(
                &addr,
                StoreReply::Install(InstallFrame::Failed {
                    message: err.to_string(),
                    manual: None,
                }),
            );
            return;
        }
    };
    let ctx = ProbeContext {
        env: config.apply_to(ProbeEnv::host(cwd)),
        now: Utc::now(),
    };
    let tier2 = SpawnTier2::default();
    let job = InstallJob {
        plan: &plan,
        agent: &agent,
        box_id,
        existing: existing.as_ref(),
        ctx: &ctx,
        tier2: &tier2,
    };
    let mut progress = |frame: InstallProgress| {
        frames.reply(
            &addr,
            StoreReply::Install(InstallFrame::Progress {
                phase: frame.phase,
                done: frame.done,
                total: frame.total,
            }),
        );
    };

    let reply = match install(&installer, job, &mut progress, &cancel).await {
        Ok(outcome) => {
            // Plan D51 travels through untouched: a `Kept` is a hand-written row the probe could
            // not confirm, and writing anything for it would be the installer overruling the user.
            let row = match &outcome {
                InstallOutcome::Installed { row, .. } => Some(row.clone()),
                InstallOutcome::Failed {
                    probe: ProbeOutcome::Row(row),
                    ..
                } => Some(row.clone()),
                InstallOutcome::Failed { .. } => None,
            };
            match row {
                Some(row) => match writer.upsert_agent_box(&row).await {
                    Ok(()) => StoreReply::Install(InstallFrame::Done(Box::new(outcome))),
                    Err(err) => StoreReply::Install(InstallFrame::Failed {
                        message: err.to_string(),
                        manual: None,
                    }),
                },
                None => StoreReply::Install(InstallFrame::Done(Box::new(outcome))),
            }
        }
        Err(InstallError::Cancelled) => StoreReply::Install(InstallFrame::Cancelled),
        Err(InstallError::Network { message, manual }) => {
            StoreReply::Install(InstallFrame::Failed {
                message,
                manual: Some(manual),
            })
        }
        Err(err) => StoreReply::Install(InstallFrame::Failed {
            message: err.to_string(),
            manual: None,
        }),
    };
    frames.reply(&addr, reply);
}

/// The ssh client and the helper of an ssh or ssh_docker target's program.
pub(super) fn ssh_parts(
    program: &TargetProgram,
) -> Option<(&htui_agent::ssh::host::SshProgram, Option<&std::path::Path>)> {
    match program {
        TargetProgram::Ssh { program, helper } | TargetProgram::SshDocker { program, helper } => {
            Some((program, helper.as_deref()))
        }
        TargetProgram::Docker(_) => None,
    }
}

/// `target`'s binding as stored now: its bound box and the machine that box runs on.
pub(super) async fn target_binding(
    writer: &Writer,
    id: htui_core::model::TargetId,
) -> Result<htui_core::model::TargetBinding, String> {
    let text = |err: StoreError| err.to_string();
    let target = writer.target(id).await.map_err(text)?;
    let boxes = box_rows(writer).await.map_err(text)?;
    let (bound, host) = target_place(&target, &boxes);
    Ok(htui_core::model::TargetBinding {
        target,
        bound,
        host,
    })
}

/// The registry entry a row installs from (`discovery.install.id`), or MOD-20's `NoSource`.
pub(super) fn registry_entry(agent: &Agent) -> Result<String, PlanError> {
    serde_json::from_value::<AgentLaunch>(agent.launch.clone())
        .ok()
        .and_then(|launch| launch.discovery)
        .and_then(|discovery| discovery.install)
        .map(|install| install.id)
        .ok_or_else(|| PlanError::NoSource {
            agent: agent.name.clone(),
        })
}

/// This box's ssh host for an install on a target: its failure (no ssh client, not Linux, no
/// helper) is this box's, never the target's, so it is never written (MOD-131 P12).
pub(super) async fn install_host(
    start: &TargetInstallStart,
    program: &TargetProgram,
) -> Result<htui_agent::ssh::host::SshHost, String> {
    let (program, helper) = ssh_parts(program).ok_or_else(|| {
        htui_agent::install::target::target_install_kind_refused(
            &start.target.name,
            start.target.kind,
        )
    })?;
    htui_agent::ssh::host::SshHost::on_this_box(
        start.here,
        start.writer.server_id(),
        program.clone(),
        helper.map(std::path::Path::to_path_buf),
    )
    .await
}

/// A target pre-flight, in its own task (MOD-131 M4 P58): this box's ssh host, the target's
/// install site and its root's facts (the verb's `Facts`), then MOD-20's steps 2–7 over them
/// ([`plan_from`](htui_agent::install::plan_from)) with the registry cache under this box's
/// root (A1). No archive byte.
///
/// [`run_plan`]'s three shapes of answer: a plan is a consent pane
/// ([`InstallFrame::TargetPlan`]), a network failure carries the by-hand steps, and every other
/// failure (the host's, the site's, the plan's) is an ordinary request failure. `x` drops the
/// future; a site dropped open removes its install container from a spawned task.
pub(super) async fn run_target_install_plan(args: TargetPlanArgs, cancel: CancellationToken) {
    let TargetPlanArgs {
        start,
        agent,
        program,
        cwd,
        frames,
    } = args;
    let addr = frames.addr();

    let installer = match Installer::new(start.config.clone()) {
        Ok(installer) => installer,
        Err(err) => {
            frames.reply(
                &addr,
                StoreReply::Install(InstallFrame::Failed {
                    message: err.to_string(),
                    manual: None,
                }),
            );
            return;
        }
    };
    let planned = tokio::select! {
        () = cancel.cancelled() => {
            frames.reply(&addr, StoreReply::Install(InstallFrame::Cancelled));
            return;
        }
        planned = plan_on_target(&installer, &start, &agent, &program, cwd) => planned,
    };
    let reply = match planned {
        Ok(plan) => StoreReply::Install(InstallFrame::TargetPlan(Box::new(plan))),
        Err(reply) => *reply,
    };
    frames.reply(&addr, reply);
}

/// [`run_target_install_plan`]'s work: the plan, or the reply that says why there is none.
pub(super) async fn plan_on_target(
    installer: &Installer,
    start: &TargetInstallStart,
    agent: &Agent,
    program: &TargetProgram,
    cwd: std::path::PathBuf,
) -> Result<htui_agent::install::target::TargetInstallPlan, Box<StoreReply>> {
    let refused = |message: String| {
        Box::new(StoreReply::Failed {
            request: "target_install_plan",
            message,
        })
    };
    // A1: the registry cache is this box's, under this box's root.
    let cache_root = htui_agent::probe::install_root(&start.config.apply_to(ProbeEnv::host(cwd)))
        .ok_or_else(|| {
        refused(
            PlanError::NoRoot {
                var: htui_agent::probe::INSTALL_ROOT_VAR,
            }
            .to_string(),
        )
    })?;
    let id = registry_entry(agent).map_err(|err| refused(err.to_string()))?;
    let binding = target_binding(&start.writer, start.target.id)
        .await
        .map_err(refused)?;
    let host = install_host(start, program).await.map_err(refused)?;
    let scratch = tempfile::tempdir().map_err(|err| {
        refused(format!(
            "the install's scratch directory could not be made: {err}"
        ))
    })?;
    let site = htui_agent::ssh::install::open(&host, &binding, &id, scratch.path())
        .await
        .map_err(refused)?;
    // The site's part is done once its facts are read: an ssh_docker site's install container
    // is removed before the registry is read, never kept alive through the registry calls.
    let place = site.place().to_owned();
    let facts = site.facts().clone();
    site.close().await;
    let planned =
        htui_agent::install::plan_from(installer, agent, &facts, &cache_root, Utc::now()).await;
    match planned {
        Ok(plan) => Ok(htui_agent::install::target::TargetInstallPlan {
            target: binding.target.id,
            target_name: binding.target.name,
            place,
            home: facts.home,
            plan,
        }),
        Err(PlanError::Network { message, manual }) => {
            Err(Box::new(StoreReply::Install(InstallFrame::Failed {
                message,
                manual: Some(manual),
            })))
        }
        Err(err) => Err(refused(err.to_string())),
    }
}

/// A confirmed target install, in its own task (MOD-131 M4 P58, P59): this box's host, the
/// install site, P51's steps ([`install_through`](htui_agent::install::target::install_through):
/// download and verify here, upload, the verb there), the site closed, then the target's
/// **whole** re-probe, exactly `ProbeTarget`'s body, whose rows and record (by this box) are the
/// only writes. The verdict is the agent's row on the bound box read back (`R-AGT-6`); the
/// remote pipeline's own probe only decided keep or roll back.
///
/// Every frame goes to the request's own address, and every [`InstallFrame::Failed`] names the
/// target (`on <target>: …`). Cancel is observed through the download and the upload; once the
/// verb runs it finishes. A failure before the verb started (the host, the site, the download,
/// the upload) re-probes nothing: nothing reached the target's install root. Once the verb
/// started, the target may have changed whatever it answered (a `Failed` answer, a timeout, a
/// lost connection or report), so the re-probe runs as after a success, and the request ends
/// after it was recorded: [`InstallFrame::TargetDone`] with the verb's report, or
/// [`InstallFrame::Failed`] with the failure and the re-probe's verdict ([`after_the_verb`]),
/// since there is no report for `TargetDone` to carry.
pub(super) async fn run_target_install(args: TargetInstallArgs) {
    use htui_agent::install::target::{
        TargetInstallDone, TargetInstallFailure, TargetInstallJob, install_through,
    };

    let TargetInstallArgs {
        backend,
        start,
        plan,
        agent,
        program,
        cancel,
        frames,
    } = args;
    let addr = frames.addr();
    let failed = |message: String| {
        StoreReply::Install(InstallFrame::Failed {
            message: on_target(&start.target.name, &message),
            manual: None,
        })
    };

    let installer = match Installer::new(start.config.clone()) {
        Ok(installer) => installer,
        Err(err) => {
            frames.reply(&addr, failed(err.to_string()));
            return;
        }
    };
    let mut progress = |frame: InstallProgress| {
        frames.reply(
            &addr,
            StoreReply::Install(InstallFrame::Progress {
                phase: frame.phase,
                done: frame.done,
                total: frame.total,
            }),
        );
    };

    let not_started = |error| TargetInstallFailure {
        verb_started: false,
        error,
    };
    let remote = tokio::select! {
        () = cancel.cancelled() => Err(not_started(InstallError::Cancelled)),
        prepared = prepare_target_install(&backend, &start, &plan, &agent, &program) => {
            match prepared {
                Err(message) => Err(not_started(InstallError::Transport { message })),
                Ok((site, scratch, existing)) => {
                    let job = TargetInstallJob {
                        plan: &plan,
                        agent: &agent,
                        box_id: existing.0,
                        existing: existing.1.as_ref(),
                    };
                    let outcome = install_through(
                        site.site(),
                        &installer,
                        job,
                        scratch.path(),
                        &mut progress,
                        &cancel,
                    )
                    .await;
                    site.close().await;
                    outcome
                }
            }
        }
    };
    // Once the verb started, its failure waits for the re-probe; before, it ends the request.
    let remote = match remote {
        Ok(remote) => Ok(remote),
        Err(TargetInstallFailure {
            verb_started: true,
            error,
        }) => Err(error.to_string()),
        Err(TargetInstallFailure {
            error: InstallError::Cancelled,
            ..
        }) => {
            frames.reply(&addr, StoreReply::Install(InstallFrame::Cancelled));
            return;
        }
        Err(TargetInstallFailure {
            error: InstallError::Network { message, manual },
            ..
        }) => {
            frames.reply(
                &addr,
                StoreReply::Install(InstallFrame::Failed {
                    message: on_target(&start.target.name, &message),
                    manual: Some(manual),
                }),
            );
            return;
        }
        Err(TargetInstallFailure { error, .. }) => {
            frames.reply(&addr, failed(error.to_string()));
            return;
        }
    };

    // P59: the whole target probe, as `ProbeTarget` runs it, its frames this request's.
    progress(InstallProgress {
        phase: htui_agent::install::InstallPhase::Probing,
        done: 0,
        total: None,
    });
    let probe = TargetProbeArgs {
        backend: backend.clone(),
        writer: start.writer.clone(),
        here: start.here,
        target: start.target.id,
        program,
        frames: Frames::new(frames.tx.clone(), addr.clone()),
    };
    let mut name = start.target.name.clone();
    let mut login = Vec::new();
    let probed = match ssh_parts(&probe.program) {
        Some((ssh, helper)) if matches!(probe.program, TargetProgram::SshDocker { .. }) => {
            probe_one_ssh_docker_target(&probe, ssh, helper, &mut name, &mut login).await
        }
        Some((ssh, helper)) => {
            probe_one_ssh_target(&probe, ssh, helper, &mut name, &mut login).await
        }
        None => Err(htui_agent::install::target::target_install_kind_refused(
            &start.target.name,
            start.target.kind,
        )),
    };
    let verdict = match probed {
        Ok(_) => installed_status(&backend, &start.writer, start.target.id, agent.id).await,
        Err(why) => Err(why),
    };
    let reply = match remote {
        Ok(remote) => InstallFrame::TargetDone(Box::new(TargetInstallDone {
            target: start.target.id,
            target_name: name,
            agent_name: agent.name.clone(),
            remote,
            verdict,
        })),
        Err(why) => InstallFrame::Failed {
            message: after_the_verb(&on_target(&name, &why), &agent.name, &verdict),
            manual: None,
        },
    };
    frames.reply(&addr, StoreReply::Install(reply));
}

/// A target install's failure as its request's [`InstallFrame::Failed`] says it (MOD-131 M4
/// P59): `on <target>: <why>`.
pub(super) fn on_target(target: &str, why: &str) -> String {
    format!("on {}: {why}", htui_agent::docker::escape_controls(target))
}

/// A failure once the verb had started, followed by the re-probe's verdict on `agent` (R-AGT-6):
/// what the target holds now is the probe's to say, never the failure's.
pub(super) fn after_the_verb(
    failure: &str,
    agent: &str,
    verdict: &Result<Option<ProbeStatus>, String>,
) -> String {
    let escape = htui_agent::docker::escape_controls;
    match verdict {
        Ok(Some(status)) => format!(
            "{failure} \u{b7} the re-probe reads {} {}",
            escape(agent),
            status.as_str()
        ),
        Ok(None) => format!("{failure} \u{b7} the re-probe wrote no row for it"),
        Err(why) => format!("{failure} \u{b7} the re-probe failed: {}", escape(why)),
    }
}

/// The install site of a confirmed target install, the scratch directory its files go through,
/// and the bound box with its stored row for the agent (the verb's probe honours a `manual`
/// source). A failure is the sentence: nothing was sent.
pub(super) async fn prepare_target_install(
    backend: &Backend,
    start: &TargetInstallStart,
    plan: &htui_agent::install::target::TargetInstallPlan,
    agent: &Agent,
    program: &TargetProgram,
) -> Result<
    (
        htui_agent::ssh::install::InstallSite,
        tempfile::TempDir,
        (BoxId, Option<AgentBox>),
    ),
    String,
> {
    let text = |err: StoreError| err.to_string();
    let binding = target_binding(&start.writer, start.target.id).await?;
    let bound = binding
        .target
        .box_id
        .ok_or_else(|| htui_core::model::target_not_bound(&binding.target.name))?;
    let existing = backend
        .agent_boxes(bound)
        .await
        .map_err(text)?
        .into_iter()
        .find(|row| row.agent_id == agent.id);
    let host = install_host(start, program).await?;
    let scratch = tempfile::tempdir()
        .map_err(|err| format!("the install's scratch directory could not be made: {err}"))?;
    let site =
        htui_agent::ssh::install::open(&host, &binding, &plan.plan.registry_id, scratch.path())
            .await?;
    Ok((site, scratch, (bound, existing)))
}

/// The agent's status on `target`'s bound box as the re-probe recorded it: `None` when it wrote
/// no row (or one with no status) for the agent (MOD-131 M4 P59).
pub(super) async fn installed_status(
    backend: &Backend,
    writer: &Writer,
    target: htui_core::model::TargetId,
    agent: AgentId,
) -> Result<Option<ProbeStatus>, String> {
    let text = |err: StoreError| err.to_string();
    let target = writer.target(target).await.map_err(text)?;
    let Some(bound) = target.box_id else {
        return Err(htui_core::model::target_not_bound(&target.name));
    };
    Ok(backend
        .agent_boxes(bound)
        .await
        .map_err(text)?
        .into_iter()
        .find(|row| row.agent_id == agent)
        .and_then(|row| row.probe?.get("status").cloned())
        .and_then(|status| serde_json::from_value::<ProbeStatus>(status).ok()))
}

/// The box's effective probe spec, as [`run_box_probe`] computes it (MOD-179 D4): the seed under
/// the stored `box_probe_spec` overlay.
pub(super) async fn effective_spec(
    backend: &Backend,
) -> Result<box_probe::spec::EffectiveSpec, StoreError> {
    let settings = backend.app_settings().await?;
    Ok(box_probe::spec::effective(
        box_probe::spec::seed(),
        settings.get(box_probe::spec::SETTING_KEY),
    ))
}

/// The tool pre-flight, in its own task (MOD-179 D7–D9): the latest read and, on an archive
/// route, one checksums `GET` and one `HEAD`.
///
/// [`run_plan`]'s three shapes of answer: a plan is a consent pane, a network failure carries
/// the by-hand steps, and every other refusal is an ordinary request failure.
pub(super) async fn run_tool_plan(args: ToolPlanArgs, cancel: CancellationToken) {
    let ToolPlanArgs {
        config,
        backend,
        key,
        entry,
        env,
        cache,
        frames,
    } = args;
    let addr = frames.addr();

    let installer = match Installer::new(config.clone()) {
        Ok(installer) => installer,
        Err(err) => {
            frames.reply(
                &addr,
                StoreReply::Install(InstallFrame::Failed {
                    message: err.to_string(),
                    manual: None,
                }),
            );
            return;
        }
    };
    let spec = match effective_spec(&backend).await {
        Ok(spec) => spec,
        Err(err) => {
            frames.reply(
                &addr,
                StoreReply::Failed {
                    request: "tool_install_plan",
                    message: err.to_string(),
                },
            );
            return;
        }
    };
    let env = config.apply_to(env);
    let request = ToolPlanRequest {
        key: &key,
        entry: &entry,
        spec: &spec,
        env: &env,
        now: Utc::now(),
    };

    let planned = tokio::select! {
        // As in `run_plan`: the pre-flight's requests are bounded by the short client, and `x`
        // during them is served by dropping the future.
        () = cancel.cancelled() => {
            frames.reply(&addr, StoreReply::Install(InstallFrame::Cancelled));
            return;
        }
        planned = plan_tool_install(&installer, request) => planned,
    };

    let reply = match planned {
        Ok(plan) => {
            // The same read, at the same moment, as a `ToolVersions` would make (M2-D2): the
            // re-read after the install's `ToolDone` is answered from here.
            lock_tool_latest(&cache).insert(
                plan.key.clone(),
                ToolLatest {
                    key: plan.key.clone(),
                    probe: plan.probe.clone(),
                    latest: Ok(plan.latest.clone()),
                    read_at: Utc::now(),
                },
            );
            StoreReply::Install(InstallFrame::ToolPlan(Box::new(plan)))
        }
        Err(PlanError::Network { message, manual }) => StoreReply::Install(InstallFrame::Failed {
            message,
            manual: Some(manual),
        }),
        Err(err) => StoreReply::Failed {
            request: "tool_install_plan",
            message: err.to_string(),
        },
    };
    frames.reply(&addr, reply);
}

/// The catalogue update, in its own task (MOD-117 M1 D12): T3's
/// [`update_component_catalogue`](htui_agent::install::component_catalogue::update_component_catalogue)
/// over `writer`, answered once at the request's address. A store `Constraint` is its sentence,
/// bare (B-11). The flag is lowered before the answer, so an update the answer prompts is
/// accepted.
pub(super) async fn run_catalogue_update(
    config: InstallConfig,
    writer: Writer,
    frames: Frames,
    running: CatalogueUpdateRunning,
) {
    let reply = match Installer::new(config) {
        Ok(installer) => {
            match htui_agent::install::component_catalogue::update_component_catalogue(
                &installer, &writer,
            )
            .await
            {
                Ok(report) => StoreReply::ComponentCatalogueUpdated(Box::new(report)),
                Err(StoreError::Constraint(sentence)) => StoreReply::Failed {
                    request: component_kind_settings::UPDATE_NAME,
                    message: sentence,
                },
                Err(err) => failed(component_kind_settings::UPDATE_NAME, &err),
            }
        }
        Err(err) => StoreReply::Failed {
            request: component_kind_settings::UPDATE_NAME,
            message: err.to_string(),
        },
    };
    drop(running);
    frames.to_stream(reply);
}

/// The latest-version read, in its own task (MOD-179 M2-D2): one read per key of `read`,
/// concurrently, each stored in the cache, then one [`StoreReply::ToolVersions`] for every
/// request that no longer waits on any read (review L1).
///
/// A read that fails is an `Err` row, never a failed request: the view says which tool and why.
/// An installer that cannot be built fails every row read with its own message.
pub(super) async fn run_tool_versions(args: ToolVersionsArgs) {
    let ToolVersionsArgs {
        config,
        entries,
        mut read,
    } = args;
    let stale = &read.keys;

    let latest: Vec<(String, Result<String, String>)> = match Installer::new(config) {
        Ok(installer) => {
            let installer = &installer;
            futures::future::join_all(entries.iter().filter(|(key, _)| stale.contains(key)).map(
                |(key, entry)| async move {
                    let latest = htui_agent::install::tool::latest::read(installer, &entry.latest)
                        .await
                        .map(|latest| latest.version);
                    (key.clone(), latest)
                },
            ))
            .await
        }
        Err(err) => {
            let message = err.to_string();
            stale
                .iter()
                .map(|key| (key.clone(), Err(message.clone())))
                .collect()
        }
    };

    let read_at = Utc::now();
    let rows = latest
        .into_iter()
        .map(|(key, latest)| {
            let probe = entries
                .iter()
                .find(|(entry_key, _)| *entry_key == key)
                .map_or_else(|| key.clone(), |(_, entry)| entry.probe.clone());
            ToolLatest {
                key,
                probe,
                latest,
                read_at,
            }
        })
        .collect();
    read.land(rows, read_at);
}

/// Where a [`StoreRequest::ToolVersions`] at `addr` stands (MOD-179 M2-D2, review L1), decided
/// under one lock of `reads` (and, inside it, of `cache`), so a read cannot land between the
/// look at the cache and the look at what is in flight.
///
/// A key is stale when `refresh` is set or its cache entry is not [`fresh`] at `now`. No stale
/// key: the rows, at once. Otherwise the request waits on every stale key; the ones nobody reads
/// yet are marked in flight and handed back as a [`ToolRead`], the rest are joined.
pub(super) fn ask_tool_versions(
    reads: &ToolReadsShared,
    cache: &ToolLatestCache,
    replies: &mpsc::UnboundedSender<ReplyEnvelope>,
    addr: ReplyAddr,
    entries: &[(String, ToolEntry)],
    refresh: bool,
    now: DateTime<Utc>,
) -> ToolAsk {
    let mut in_flight = lock_tool_reads(reads);
    let stale: BTreeSet<String> = {
        let cached = lock_tool_latest(cache);
        let stale: BTreeSet<String> = entries
            .iter()
            .filter(|(key, _)| refresh || !cached.get(key).is_some_and(|row| fresh(row, now)))
            .map(|(key, _)| key.clone())
            .collect();
        if stale.is_empty() {
            return ToolAsk::Cached(tool_rows(entries, &cached, now));
        }
        stale
    };
    let unread: BTreeSet<String> = stale.difference(&in_flight.reading).cloned().collect();
    in_flight.waiting.push(ToolWaiter {
        addr,
        entries: entries.to_vec(),
        keys: stale,
    });
    if unread.is_empty() {
        return ToolAsk::Joined;
    }
    in_flight.reading.extend(unread.iter().cloned());
    ToolAsk::Read(ToolRead {
        keys: unread,
        reads: Arc::clone(reads),
        cache: Arc::clone(cache),
        tx: replies.clone(),
        landed: false,
    })
}

impl ToolRead {
    /// Stores `rows` (one per key of this read) in the cache, frees the keys, and answers every
    /// request that waits on no read any more with its rows off the cache.
    ///
    /// `&mut self`, not `self`: a panic in here unwinds through this frame's locks first, so the
    /// drop that follows finds them free.
    pub(super) fn land(&mut self, rows: Vec<ToolLatest>, read_at: DateTime<Utc>) {
        let answers: Vec<(ReplyAddr, Vec<ToolLatest>)> = {
            let mut in_flight = lock_tool_reads(&self.reads);
            let mut cached = lock_tool_latest(&self.cache);
            for row in rows {
                cached.insert(row.key.clone(), row);
            }
            let keys = &self.keys;
            in_flight.reading.retain(|key| !keys.contains(key));
            let mut answers = Vec::new();
            in_flight.waiting.retain_mut(|waiter| {
                waiter.keys.retain(|key| !keys.contains(key));
                if !waiter.keys.is_empty() {
                    return true;
                }
                answers.push((
                    waiter.addr.clone(),
                    tool_rows(&waiter.entries, &cached, read_at),
                ));
                false
            });
            answers
        };
        self.landed = true;
        for (addr, rows) in answers {
            self.send(addr, StoreReply::ToolVersions(rows));
        }
    }

    pub(super) fn send(&self, addr: ReplyAddr, reply: StoreReply) {
        // A UI that has gone away is not an error, as in `Frames::send`.
        let _ = self.tx.send(ReplyEnvelope {
            seq: addr.seq,
            origin: addr.origin,
            reply,
        });
    }
}

impl Drop for ToolRead {
    fn drop(&mut self) {
        if self.landed {
            return;
        }
        let orphans: Vec<ReplyAddr> = {
            let mut in_flight = lock_tool_reads(&self.reads);
            let keys = &self.keys;
            in_flight.reading.retain(|key| !keys.contains(key));
            let mut orphans = Vec::new();
            in_flight.waiting.retain(|waiter| {
                if waiter.keys.is_disjoint(keys) {
                    return true;
                }
                orphans.push(waiter.addr.clone());
                false
            });
            orphans
        };
        // The task's own panic text is logged by `answering`; a drop cannot see the payload.
        if std::thread::panicking() {
            for addr in orphans {
                for reply in tool_versions_failed("the tool versions task panicked".to_owned()) {
                    self.send(addr.clone(), reply);
                }
            }
        }
    }
}

/// The reads in flight, locked. A poisoned lock is taken over: every write is one `retain`, one
/// `push` or one `extend` of whole entries, so no panic can leave the list half-written.
pub(super) fn lock_tool_reads(reads: &Mutex<ToolReads>) -> std::sync::MutexGuard<'_, ToolReads> {
    reads.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a cached read still answers a request (MOD-179 M2-D2): an `Ok` for
/// [`TOOL_LATEST_TTL`], an `Err` for [`TOOL_LATEST_RETRY`]. A read stamped after `now` is fresh.
pub(super) fn fresh(row: &ToolLatest, now: DateTime<Utc>) -> bool {
    let ttl = if row.latest.is_ok() {
        TOOL_LATEST_TTL
    } else {
        TOOL_LATEST_RETRY
    };
    match (now - row.read_at).to_std() {
        Ok(age) => age < ttl,
        Err(_) => true,
    }
}

/// One row per seed key, in seed order, off `cache`. The probe key is the entry's own, so the
/// rows follow the seed the runtime holds. A key with no entry yet (none is left unread by the
/// paths that call this) is an `Err` row stamped `now`.
pub(super) fn tool_rows(
    entries: &[(String, ToolEntry)],
    cache: &BTreeMap<String, ToolLatest>,
    now: DateTime<Utc>,
) -> Vec<ToolLatest> {
    entries
        .iter()
        .map(|(key, entry)| {
            let (latest, read_at) = cache.get(key).map_or_else(
                || (Err("the latest version was not read".to_owned()), now),
                |row| (row.latest.clone(), row.read_at),
            );
            ToolLatest {
                key: key.clone(),
                probe: entry.probe.clone(),
                latest,
                read_at,
            }
        })
        .collect()
}

/// The cache, locked. A poisoned lock is taken over: every write is one `insert` or one field
/// assignment, so no panic can leave a row half-written.
pub(super) fn lock_tool_latest(
    cache: &Mutex<BTreeMap<String, ToolLatest>>,
) -> std::sync::MutexGuard<'_, BTreeMap<String, ToolLatest>> {
    cache.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The runtime's readiness state (MOD-128 M2 D5): shared with the task that reads, as the latest
/// cache is, the lock taken briefly and never across an await.
pub(super) type ReadyShared = Arc<Mutex<ReadyState>>;

/// What a [`StoreRequest::BundleReadiness`] is owed, as [`ask_bundle_readiness`] finds it.
#[derive(Debug)]
pub(super) enum ReadyAsk {
    /// The last read is fresh and no `refresh` was asked: the rows, answered at once.
    Cached(Vec<EntryStatus>),
    /// A read is in flight already: the request waits on it, or, for a `refresh`, on the one that
    /// follows it.
    Joined,
    /// Nobody reads: the right to read, for a task to make.
    Read(ReadyRead),
}

/// Where a [`StoreRequest::BundleReadiness`] at `addr` stands, decided under one lock of `state`,
/// so a read cannot land between the look at the cache and the look at what is in flight.
///
/// A fresh cache answers unless `refresh` is set. Otherwise the request waits: it joins the read
/// in flight (a `refresh` the read after it, see [`ReadyState::after`]), or, when there is none,
/// marks one in flight and is handed the right to make it.
pub(super) fn ask_bundle_readiness(
    state: &ReadyShared,
    replies: &mpsc::UnboundedSender<ReplyEnvelope>,
    addr: ReplyAddr,
    refresh: bool,
    now: DateTime<Utc>,
) -> ReadyAsk {
    let mut shared = lock_ready(state);
    let fresh = shared
        .cached
        .as_ref()
        .filter(|cached| !refresh && ready_fresh(cached.read_at, now));
    if let Some(cached) = fresh {
        return ReadyAsk::Cached(cached.rows.clone());
    }
    if shared.reading {
        if refresh {
            shared.after.push(addr);
        } else {
            shared.waiting.push(addr);
        }
        return ReadyAsk::Joined;
    }
    shared.waiting.push(addr);
    shared.reading = true;
    ReadyAsk::Read(ReadyRead {
        state: Arc::clone(state),
        tx: replies.clone(),
        landed: false,
    })
}

impl ReadyRead {
    /// Answers every waiting request with `rows`. With no `refresh` owed a later read it stores
    /// the rows and frees the read, and answers `false`. With one, the read stays this task's:
    /// the refreshes become the waiting requests of the next read, `rows` are not cached (the
    /// next read replaces them), and the answer is `true`: read again, then land again.
    ///
    /// `&mut self`, not `self`: a panic in here unwinds through this frame's lock first, so the
    /// drop that follows finds it free.
    pub(super) fn land(&mut self, rows: Vec<EntryStatus>, read_at: DateTime<Utc>) -> bool {
        let (answers, again) = {
            let mut shared = lock_ready(&self.state);
            let answers = std::mem::take(&mut shared.waiting);
            let again = !shared.after.is_empty();
            if again {
                shared.waiting = std::mem::take(&mut shared.after);
            } else {
                shared.reading = false;
                shared.cached = Some(ReadyCached {
                    rows: rows.clone(),
                    read_at,
                });
            }
            (answers, again)
        };
        self.landed = !again;
        for addr in answers {
            self.send(addr, StoreReply::BundleReadiness(rows.clone()));
        }
        again
    }

    /// Frees the read without a result and answers every waiting request with `message`, as the
    /// request's own failure. Nothing is cached.
    pub(super) fn fail(&mut self, message: &str) {
        let answers = self.release();
        self.landed = true;
        for addr in answers {
            self.send(
                addr,
                StoreReply::Failed {
                    request: BUNDLE_READINESS,
                    message: message.to_owned(),
                },
            );
        }
    }

    /// Marks no read in flight and takes every waiting request, and every `refresh` owed a later
    /// read, off the lists.
    pub(super) fn release(&self) -> Vec<ReplyAddr> {
        let mut shared = lock_ready(&self.state);
        shared.reading = false;
        let mut orphans = std::mem::take(&mut shared.waiting);
        orphans.append(&mut shared.after);
        orphans
    }

    pub(super) fn send(&self, addr: ReplyAddr, reply: StoreReply) {
        // A UI that has gone away is not an error, as in `Frames::send`.
        let _ = self.tx.send(ReplyEnvelope {
            seq: addr.seq,
            origin: addr.origin,
            reply,
        });
    }
}

impl Drop for ReadyRead {
    fn drop(&mut self) {
        if self.landed {
            return;
        }
        let orphans = self.release();
        // The task's own panic text is logged by `answering`; a drop cannot see the payload.
        if std::thread::panicking() {
            for addr in orphans {
                for reply in
                    bundle_readiness_failed("the bundle readiness task panicked".to_owned())
                {
                    self.send(addr.clone(), reply);
                }
            }
        }
    }
}

/// The readiness state, locked. A poisoned lock is taken over: every write is a field assignment,
/// a `take` or a `push` of whole values, so no panic can leave the state half-written.
pub(super) fn lock_ready(state: &Mutex<ReadyState>) -> std::sync::MutexGuard<'_, ReadyState> {
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a read that landed at `read_at` still answers a request at `now`: for [`READY_TTL`].
/// A read stamped after `now` is fresh.
pub(super) fn ready_fresh(read_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
    match (now - read_at).to_std() {
        Ok(age) => age < READY_TTL,
        Err(_) => true,
    }
}

/// A panicked readiness read's last word (MOD-128 M2 D5): the `bundle_readiness` failure a view
/// shows, so it is never left reading.
pub(super) fn bundle_readiness_failed(message: String) -> Vec<StoreReply> {
    vec![StoreReply::Failed {
        request: BUNDLE_READINESS,
        message,
    }]
}

/// The readiness read, in its own task (MOD-128 M2 D5): the bundled catalogue through
/// [`probe_entries`](htui_agent::bundle_ready::probe_entries) over the box's effective probe spec
/// (the seed under the stored overlay, as the box probe computes it), then one
/// [`StoreReply::BundleReadiness`] for every request waiting on it. A `refresh` that asked while
/// it ran waits for a second read, which this task makes when the first lands, and so on while
/// refreshes keep asking during one.
///
/// A tool that cannot be read is an `Unknown` row, never a failed request. Only a spec that
/// cannot be read fails the request, with the store's own sentence.
pub(super) async fn run_bundle_readiness(args: BundleReadinessArgs) {
    let BundleReadinessArgs {
        backend,
        env,
        mut read,
    } = args;
    loop {
        let spec = match effective_spec(&backend).await {
            Ok(spec) => spec,
            Err(err) => {
                read.fail(&err.to_string());
                return;
            }
        };
        let rows = htui_agent::bundle_ready::probe_entries(
            htui_core::model::bundle::bundled(),
            &spec,
            &env,
            Utc::now(),
        )
        .await;
        if !read.land(rows, Utc::now()) {
            return;
        }
    }
}

/// The confirmed tool install, in its own task (MOD-179 D2, D4, D10).
///
/// **The box probe is recorded before the terminal frame**, on both arms of the outcome:
/// `record_box_probe` replaces this box's tool set, so a read issued on
/// [`InstallFrame::ToolDone`] lists the box as the re-probe found it. A record that fails is a
/// failure of the install, as in [`run_install`]. The verdict is the probe's (`R-AGT-6`); this
/// task sets no status.
pub(super) async fn run_tool_install(args: ToolInstallArgs) {
    let ToolInstallArgs {
        config,
        backend,
        plan,
        entry,
        writer,
        box_id,
        env,
        hardware,
        cancel,
        frames,
    } = args;
    let addr = frames.addr();

    let installer = match Installer::new(config.clone()) {
        Ok(installer) => installer,
        Err(err) => {
            frames.reply(
                &addr,
                StoreReply::Install(InstallFrame::Failed {
                    message: err.to_string(),
                    manual: None,
                }),
            );
            return;
        }
    };
    let spec = match effective_spec(&backend).await {
        Ok(spec) => spec,
        Err(err) => {
            frames.reply(
                &addr,
                StoreReply::Install(InstallFrame::Failed {
                    message: err.to_string(),
                    manual: None,
                }),
            );
            return;
        }
    };
    let env = config.apply_to(env);
    let job = ToolJob {
        plan: &plan,
        entry: &entry,
        box_id,
        env: &env,
        spec: &spec,
        hardware: hardware.as_ref(),
        htui_version: htui_store::HTUI_VERSION,
        now: Utc::now(),
    };
    let mut progress = |frame: InstallProgress| {
        frames.reply(
            &addr,
            StoreReply::Install(InstallFrame::Progress {
                phase: frame.phase,
                done: frame.done,
                total: frame.total,
            }),
        );
    };

    let reply = match install_tool(&installer, job, &mut progress, &cancel).await {
        Ok(outcome) => {
            let probe = match &outcome {
                ToolOutcome::Installed { probe, .. } | ToolOutcome::Failed { probe, .. } => probe,
            };
            match writer.record_box_probe(probe).await {
                Ok(()) => StoreReply::Install(InstallFrame::ToolDone(Box::new(outcome))),
                Err(err) => StoreReply::Install(InstallFrame::Failed {
                    message: err.to_string(),
                    manual: None,
                }),
            }
        }
        Err(InstallError::Cancelled) => StoreReply::Install(InstallFrame::Cancelled),
        Err(InstallError::Network { message, manual }) => {
            StoreReply::Install(InstallFrame::Failed {
                message,
                manual: Some(manual),
            })
        }
        Err(err) => StoreReply::Install(InstallFrame::Failed {
            message: err.to_string(),
            manual: None,
        }),
    };
    frames.reply(&addr, reply);
}
