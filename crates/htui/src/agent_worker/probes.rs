//! The agent, box and target probes and the reprobe claims.

use super::*;

/// The caps a chat enforces, out of `project.settings` (plan D70) — and what an **absent** row
/// means.
///
/// A `None` is a chat whose project is not in the database the chat is about to write to: the id
/// came from the tab's own scope, read from that same database, so the row went away under the
/// chat and refusing is the honest answer. Before MOD-25 an offline chat read the row from the
/// mirror and took an unmirrored project as `{}` (review M-3); a chat now starts only online.
///
/// A document that does not parse refuses too — that is `start_chat`'s own comment.
pub(super) fn project_caps_for(
    project_id: ProjectId,
    settings: Option<Value>,
) -> Result<ProjectCaps, StoreError> {
    let settings = match settings {
        Some(settings) => settings,
        None => {
            return Err(StoreError::NotFound {
                entity: "project",
                id: project_id.to_string(),
            });
        }
    };
    ProjectCaps::from_settings(&settings).map_err(|err| StoreError::Constraint(err.to_string()))
}

/// The `agent_box` row a chat latches its allowance into (plan D66-D68).
///
/// The decision is made **here**, at chat start, rather than discovered on the first `usage` row.
/// Every chat gets one: `Backend::writer` answers `None` offline (MOD-25), so a chat that gets this
/// far has a store with an `agent_box` table. The `None` an offline chat once got (the mirror has
/// none, plan D52) left with the offline path (CLEAN-7).
///
/// `source` is `agent.settings.quota.source` and `billing` is `agent.billing`, both read off the
/// row. Nothing here looks at `agent.name` (`R-AGT-5`) — the name is logged, and a log line is not
/// a dispatch.
pub(super) fn quota_latch_for(agent: &Agent, box_id: BoxId, source: QuotaSource) -> QuotaLatch {
    QuotaLatch {
        agent_id: agent.id,
        box_id,
        source,
        billing: agent.billing,
    }
}

/// One probe of every enabled registry row on this box, start to finish.
///
/// **One agent at a time**: two adapters spawning at once on a laptop buys nothing and blurs whose
/// stderr belongs to whom. A disabled registry row is skipped and its `on_box` left as it was
/// read — the probe answers what the box can run, and a row the user has turned off is not a
/// question about the box.
///
/// The reply is assembled from what this task itself wrote rather than re-read from the store, so
/// it states exactly what this probe did. Exactly one goes back, at the request's own address: the
/// row writes that fail end the run with a `Failed` at that same address, which is what clears the
/// section's in-flight state.
pub(super) async fn run_probe(args: ProbeArgs) {
    let ProbeArgs {
        writer,
        box_id,
        agents,
        env,
        frames,
    } = args;
    let reply = match probe_agents_on(&writer, box_id, agents, &env).await {
        Ok(agents) => StoreReply::Agents(agents),
        Err(err) => StoreReply::Failed {
            request: "probe_agents",
            message: err.to_string(),
        },
    };
    frames.reply(&frames.addr(), reply);
}

/// The per-box switch at a chat's start (MOD-23 review L-3): a row the human switched off on this
/// box (`agent_box.user_off`) is refused whatever the probe's verdict, by `ChatStart` and by a
/// promotion alike, with this one sentence.
///
/// Read off the [`AgentSummary`](htui_core::model::AgentSummary) both paths already hold, so it
/// costs no read. A row with no `agent_box` row is `user_off: false` and passes. Reads the switch,
/// never the name (`R-AGT-5`).
///
/// What a refusal leaves differs by path (MOD-23 re-review Low-3). For `ChatStart` it refuses
/// before this runtime writes any row. For a promotion it does **not**: the engine has already
/// written the promotion by the time `bind_promoted` runs, so a refused promotion leaves the step
/// `awaiting_approval` with `promoted_at` set and no chat, exactly as the `agent is disabled`
/// refusal beside it does. Promoting again once the switch is on opens the chat.
pub(super) fn refuse_switched_off(
    summary: &htui_core::model::AgentSummary,
) -> Result<(), StoreError> {
    if summary.user_off {
        return Err(StoreError::Constraint(switched_off(&summary.agent.name)));
    }
    Ok(())
}

/// The one sentence for an agent switched off on this box (MOD-23 review L-3, re-review Low-1):
/// [`refuse_switched_off`]'s, and `htui_worker`'s `Kit::driver`'s for a step admitted before the
/// switch. The name is only quoted, never branched on (`R-AGT-5`).
pub(crate) fn switched_off(name: &str) -> String {
    htui_worker::switched_off(name)
}

/// [`run_probe`]'s loop, shared with the box probe (MOD-7 D11): every enabled row of `agents`
/// probed on `box_id` through `env`, one at a time, each fresh row written through `writer`.
///
/// The rows come back as this probe left them: `on_box` replaced by what was written, with
/// `enabled` as the store kept it under the per-box switch (MOD-23 D243), and left as read for a
/// disabled row or a hand-written one the probe kept (plan D51). The first write that fails ends
/// the walk with its error.
pub(super) async fn probe_agents_on(
    writer: &Writer,
    box_id: BoxId,
    mut agents: Vec<htui_core::model::AgentSummary>,
    env: &ProbeEnv,
) -> Result<Vec<htui_core::model::AgentSummary>, StoreError> {
    let tier2 = SpawnTier2::default();

    for summary in &mut agents {
        if !summary.agent.enabled {
            continue;
        }
        let ctx = ProbeContext {
            env: env.clone(),
            now: Utc::now(),
        };
        match probe_agent(
            &summary.agent,
            box_id,
            summary.on_box.as_ref(),
            &ctx,
            &tier2,
        )
        .await
        {
            ProbeOutcome::Row(mut row) => {
                writer.upsert_agent_box(&row).await?;
                // MOD-23 D243: the store kept `enabled AND NOT user_off`; the reply says the same.
                //
                // Review L-1: `user_off` is the start-of-walk read's, so a switch flipped while
                // this walk runs shows on the next read, not in this reply. The store row is right
                // regardless (`upsert_agent_box` applies the rule against the row it writes), and
                // the section's `on this box` cell checks `user_off` before `enabled`.
                row.enabled &= !summary.user_off;
                summary.on_box = Some(row);
            }
            // Plan D51: a hand-written row the probe could not confirm is left exactly as it is,
            // `probed_at` included.
            ProbeOutcome::Kept { reason } => {
                tracing::info!(agent = %summary.agent.name, reason, "the probe left a row alone");
            }
        }
    }

    Ok(agents)
}

/// One box probe, then one probe of this box's agents (MOD-7 D11–D13, blueprint D25).
///
/// One [`EffectiveSpec`](box_probe::spec::EffectiveSpec) is computed from the stored
/// `box_probe_spec` and used for both the decision and the probe, so the digest compared and the
/// digest recorded cannot differ. With `decide`, a box probed by this `htui` under this spec is
/// left alone and a reconnect costs three reads; **nothing is sent** unless the stored spec was
/// ignored, which one [`unchanged`](BoxProbeReport::unchanged) report names at every reconnect
/// (plan D17). Otherwise exactly one [`StoreReply::BoxProbed`] goes back, failures included —
/// never a `Failed`, which the shell would drop at [`UNSOLICITED`] (blueprint F-D).
pub(super) async fn run_box_probe(args: BoxProbeArgs) {
    let BoxProbeArgs {
        backend,
        writer,
        env,
        hardware,
        decide,
        frames,
    } = args;
    let mut report = BoxProbeReport::default();
    let send = |report: BoxProbeReport| {
        frames.reply(&frames.addr(), StoreReply::BoxProbed(report));
    };

    let box_id = match backend.box_info().await {
        Ok(Some(info)) => info.box_id,
        Ok(None) => {
            report.box_failed = Some("this box is not registered".to_owned());
            return send(report);
        }
        Err(err) => {
            report.box_failed = Some(err.to_string());
            return send(report);
        }
    };
    let settings = match backend.app_settings().await {
        Ok(settings) => settings,
        Err(err) => {
            report.box_failed = Some(err.to_string());
            return send(report);
        }
    };
    let effective = box_probe::spec::effective(
        box_probe::spec::seed(),
        settings.get(box_probe::spec::SETTING_KEY),
    );
    report.spec_error.clone_from(&effective.error);

    if decide {
        match writer.boxes().await {
            Ok(records) => match records.iter().find(|record| record.row.id == box_id) {
                Some(record) if record.needs_probe(htui_store::HTUI_VERSION, &effective.digest) => {
                }
                // Probed already, but an ignored overlay is still worth saying: the maintainer
                // who stored it would otherwise never hear that it did not merge.
                Some(_) => {
                    if effective.error.is_some() {
                        report.unchanged = true;
                        send(report);
                    }
                    return;
                }
                None => {
                    tracing::warn!(%box_id, "this box is not among the user's boxes; no probe");
                    return;
                }
            },
            Err(err) => {
                tracing::warn!(%err, "the registration probe could not read the boxes");
                return;
            }
        }
    }

    let probe = box_probe::probe_box(
        box_id,
        &env,
        hardware.as_ref(),
        &effective,
        htui_store::HTUI_VERSION,
        Utc::now(),
    )
    .await;
    if let Err(err) = writer.record_box_probe(&probe).await {
        report.box_failed = Some(err.to_string());
        return send(report);
    }
    report.tools = probe.tools.len();
    report.probed_tags = probe.probed_tags;

    match backend.agents().await {
        Ok(agents) => match probe_agents_on(&writer, box_id, agents, &env).await {
            Ok(agents) => report.installable = installable(&agents),
            Err(err) => report.agents_failed = Some(err.to_string()),
        },
        Err(err) => report.agents_failed = Some(err.to_string()),
    }
    send(report);
}

/// How a target probe finds the program it drives, per kind (MOD-131 P12).
pub(super) enum TargetProgram {
    /// A docker target's: the docker CLI.
    Docker(htui_agent::docker::container::DockerProgram),
    /// An ssh target's: the ssh client, and the helper to upload (`None` is this process's
    /// executable).
    Ssh {
        program: htui_agent::ssh::host::SshProgram,
        helper: Option<std::path::PathBuf>,
    },
    /// An ssh_docker target's (MOD-131 M3 P43): an ssh target's, since every docker call goes
    /// through the ssh client to the remote's docker CLI.
    SshDocker {
        program: htui_agent::ssh::host::SshProgram,
        helper: Option<std::path::PathBuf>,
    },
}

/// Every `box` row of this user.
pub(super) async fn box_rows(writer: &Writer) -> Result<Vec<htui_core::model::BoxRow>, StoreError> {
    Ok(writer
        .boxes()
        .await?
        .into_iter()
        .map(|record| record.row)
        .collect())
}

/// `target`'s bound box among `boxes`, and the machine it runs on: its parent for a container,
/// else the bound row itself (`TargetBinding`'s rule).
pub(super) fn target_place(
    target: &htui_core::model::Target,
    boxes: &[htui_core::model::BoxRow],
) -> (
    Option<htui_core::model::BoxRow>,
    Option<htui_core::model::BoxRow>,
) {
    let find = |id: BoxId| boxes.iter().find(|row| row.id == id);
    let bound = target.box_id.and_then(find);
    let host = bound.and_then(|row| match row.parent_box_id {
        Some(parent) => find(parent),
        None => Some(row),
    });
    (bound.cloned(), host.cloned())
}

/// One target probe (MOD-44 M3, P39): exactly one [`StoreReply::TargetProbed`] goes back,
/// failures included.
pub(super) async fn run_target_probe(args: TargetProbeArgs) {
    let mut report = TargetProbeReport {
        target: args.target,
        name: args.target.to_string(),
        outcome: Err(String::new()),
        login: Vec::new(),
    };
    report.outcome = match &args.program {
        TargetProgram::Docker(docker) => {
            probe_one_target(&args, docker, &mut report.name, &mut report.login).await
        }
        TargetProgram::Ssh { program, helper } => {
            probe_one_ssh_target(
                &args,
                program,
                helper.as_deref(),
                &mut report.name,
                &mut report.login,
            )
            .await
        }
        TargetProgram::SshDocker { program, helper } => {
            probe_one_ssh_docker_target(
                &args,
                program,
                helper.as_deref(),
                &mut report.name,
                &mut report.login,
            )
            .await
        }
    };
    let frames = &args.frames;
    frames.reply(&frames.addr(), StoreReply::TargetProbed(Box::new(report)));
}

/// P39 steps 1 to 7: read, repair, bind, find the host, probe, record. `name` is set once the
/// target is read and `login` once the probe is recorded; the answer is the target as written,
/// or why the probe failed. A docker host that cannot be found (no CLI, not Linux) is recorded on
/// the target as its probe error, as a failed probe is.
pub(super) async fn probe_one_target(
    args: &TargetProbeArgs,
    docker: &htui_agent::docker::container::DockerProgram,
    name: &mut String,
    login: &mut Vec<htui_agent::docker::probe::LoginHint>,
) -> Result<ProbedTarget, String> {
    use htui_agent::docker::container::DockerHost;
    use htui_agent::docker::probe::{ProbeRequest, login_hints, probe_target, record_probe};
    use htui_core::model::{NewChildBox, TargetBinding, TargetProbe, TargetProbeOutcome};

    let TargetProbeArgs {
        backend,
        writer,
        here,
        target: id,
        ..
    } = args;
    let text = |err: StoreError| err.to_string();
    // 1. The target and the boxes.
    let mut target = writer.target(*id).await.map_err(text)?;
    name.clone_from(&target.name);
    let mut boxes = box_rows(writer).await.map_err(text)?;
    // 2. Repair: an unbound docker target is attached under this box first, as an add does.
    if target.box_id.is_none() {
        let parent = boxes
            .iter()
            .find(|row| row.id == *here)
            .ok_or_else(|| "this box is not registered".to_owned())?;
        let attached = writer
            .attach_child_box(NewChildBox {
                id: BoxId::new(),
                parent: *here,
                hostname: crate::target_settings::child_hostname(&target.name, &parent.hostname),
                target: *id,
            })
            .await
            .map_err(text)?;
        target = attached.target;
        boxes = box_rows(writer).await.map_err(text)?;
    }
    // 3. The binding.
    let (bound, host_row) = target_place(&target, &boxes);
    let child = bound
        .as_ref()
        .map(|row| row.id)
        .ok_or_else(|| htui_core::model::target_not_bound(&target.name))?;
    let binding = TargetBinding {
        target,
        bound,
        host: host_row,
    };
    // 4. The host: this box's user, docker CLI and helper.
    let host = DockerHost::on_this_box(*here, writer.server_id(), docker.clone()).await;
    // 5. The request.
    let settings = backend.app_settings().await.map_err(text)?;
    let agents: Vec<Agent> = backend
        .agents()
        .await
        .map_err(text)?
        .into_iter()
        .map(|summary| summary.agent)
        .filter(|agent| agent.enabled)
        .collect();
    let existing = backend.agent_boxes(child).await.map_err(text)?;
    let scratch = tempfile::tempdir()
        .map_err(|err| format!("the probe's scratch directory could not be made: {err}"))?;
    let request = ProbeRequest {
        binding: &binding,
        spec_overlay: settings.get(box_probe::spec::SETTING_KEY).cloned(),
        agents: agents.clone(),
        existing,
        scratch: scratch.path().to_path_buf(),
        now: Utc::now(),
    };
    // 6. The probe; a host that could not be found is the probe's failure.
    let outcome = match &host {
        Ok(host) => probe_target(host, &request).await,
        Err(why) => Err(why.clone()),
    };
    // 7. The record; a probe that failed keeps its own reason when the record fails too.
    let recorded = match &host {
        Ok(host) => record_probe(
            writer,
            host.box_id(),
            &binding,
            &outcome,
            Utc::now(),
            |rows| login_hints(host, &binding, rows, &agents),
        )
        .await
        .map(|summary| {
            *login = summary.login;
            (summary.target, summary.agents_written)
        }),
        Err(why) => writer
            .record_target_probe(&TargetProbe {
                target: *id,
                at: Utc::now(),
                by: *here,
                outcome: TargetProbeOutcome::Failed { error: why.clone() },
            })
            .await
            .map(|written| (written, 0)),
    };
    let (written, agents_written) =
        recorded.map_err(|err| unrecorded(outcome.as_ref().err(), &text(err)))?;
    outcome?;
    let boxes = box_rows(writer).await.map_err(text)?;
    let (bound, host_row) = target_place(&written, &boxes);
    Ok(ProbedTarget {
        status: written.status(bound.as_ref(), host_row.as_ref()),
        agents_written,
    })
}

/// The probe of an ssh target from this box (MOD-131 P12, D1): one probe answers once, whichever
/// box bound the target.
///
/// 1. The host: this box's ssh client and helper ([`SshHost::on_this_box`]). Its failure (no
///    ssh client, not Linux, no helper) is this box's, not the remote's, so it is answered and
///    **never** written: under D1 it would mark the shared target unreachable for every box.
/// 2. An unbound target's remote is asked what it is ([`platform`]), then bound to a new machine
///    box owned by this box's user and named by its `uname -n` (`bind_remote_box`). A refused
///    locator or platform is answered and **not** written while the target is unbound: there is
///    no box to record it against; on a bound target it is recorded as the probe's failure, by
///    this box. A bind refused because another box bound the target meanwhile goes on against
///    that box ([`bound_meanwhile`]).
/// 3. The probe ([`probe_target`]), then the record by this box ([`record_probe`]), its login
///    hints the ssh command a person types ([`login_hints_for`]).
///
/// [`SshHost::on_this_box`]: htui_agent::ssh::host::SshHost::on_this_box
/// [`platform`]: htui_agent::ssh::probe::platform
/// [`probe_target`]: htui_agent::ssh::probe::probe_target
/// [`record_probe`]: htui_agent::docker::probe::record_probe
/// [`login_hints_for`]: htui_agent::ssh::probe::login_hints_for
pub(super) async fn probe_one_ssh_target(
    args: &TargetProbeArgs,
    program: &htui_agent::ssh::host::SshProgram,
    helper: Option<&std::path::Path>,
    name: &mut String,
    login: &mut Vec<htui_agent::docker::probe::LoginHint>,
) -> Result<ProbedTarget, String> {
    use htui_agent::docker::probe::record_probe;
    use htui_agent::ssh::SshLocator;
    use htui_agent::ssh::host::SshHost;
    use htui_agent::ssh::probe::{login_hints_for, platform, probe_target};
    use htui_core::model::{
        NewRemoteBox, OsFamily, TargetBinding, TargetProbe, TargetProbeOutcome,
    };

    let TargetProbeArgs {
        backend,
        writer,
        here,
        target: id,
        ..
    } = args;
    let text = |err: StoreError| err.to_string();
    let mut target = writer.target(*id).await.map_err(text)?;
    name.clone_from(&target.name);
    // A failure reaching the remote before the probe ran: recorded on a bound target, only
    // answered on an unbound one.
    let failed = |target: htui_core::model::Target, why: String| async move {
        if target.box_id.is_none() {
            return Err(why);
        }
        writer
            .record_target_probe(&TargetProbe {
                target: target.id,
                at: Utc::now(),
                by: *here,
                outcome: TargetProbeOutcome::Failed { error: why.clone() },
            })
            .await
            .map_err(|err| unrecorded(Some(&why), &text(err)))?;
        Err(why)
    };
    // 1. The host: its failure is this box's, never recorded on the shared target.
    let host = SshHost::on_this_box(
        *here,
        writer.server_id(),
        program.clone(),
        helper.map(std::path::Path::to_path_buf),
    )
    .await?;
    let locator = match SshLocator::of(&target) {
        Ok(locator) => locator,
        Err(why) => return failed(target, why).await,
    };
    // 2. Bind an unbound target to a new remote box, named by the remote.
    let mut boxes = box_rows(writer).await.map_err(text)?;
    if target.box_id.is_none() {
        let unbound = TargetBinding {
            target: target.clone(),
            bound: None,
            host: None,
        };
        let remote = platform(&host, &unbound).await?;
        let attached = writer
            .bind_remote_box(NewRemoteBox {
                id: BoxId::new(),
                owner: *here,
                hostname: remote.hostname,
                os_family: OsFamily::Linux,
                target: *id,
            })
            .await;
        target = match attached {
            Ok(attached) => attached.target,
            Err(refused) => match writer.target(*id).await {
                Ok(reread) => bound_meanwhile(refused, reread).map_err(text)?,
                Err(_) => return Err(text(refused)),
            },
        };
        boxes = box_rows(writer).await.map_err(text)?;
    }
    // 3. The binding, the request, the probe and the record.
    let (bound, host_row) = target_place(&target, &boxes);
    let remote = bound
        .as_ref()
        .map(|row| row.id)
        .ok_or_else(|| htui_core::model::target_not_bound(&target.name))?;
    let binding = TargetBinding {
        target,
        bound,
        host: host_row,
    };
    let inputs = ProbeInputs::read(backend, remote).await?;
    let request = inputs.request(&binding);
    let outcome = probe_target(&host, &request).await;
    let (written, agents_written) =
        record_probe(writer, *here, &binding, &outcome, Utc::now(), |rows| {
            login_hints_for(std::path::Path::new("ssh"), &locator, rows, &inputs.agents)
        })
        .await
        .map(|summary| {
            *login = summary.login;
            (summary.target, summary.agents_written)
        })
        .map_err(|err| unrecorded(outcome.as_ref().err(), &text(err)))?;
    outcome?;
    let boxes = box_rows(writer).await.map_err(text)?;
    let (bound, host_row) = target_place(&written, &boxes);
    Ok(ProbedTarget {
        status: written.status(bound.as_ref(), host_row.as_ref()),
        agents_written,
    })
}

/// The probe of an ssh_docker target from this box (MOD-131 M3 P43, D1): one probe answers once,
/// whichever box bound the target.
///
/// 1. The host: this box's ssh client and helper ([`SshHost::on_this_box`]). Its failure is this
///    box's, so it is answered and **never** written (M1 P12).
/// 2. An unbound target's remote is asked what it is ([`platform`]), then bound to a new machine
///    box named by its `uname -n` and a container box under it named by the target
///    ([`child_hostname`](crate::target_settings::child_hostname)), both owned by this box's
///    user (`bind_remote_container`). A refused locator or platform is answered and **not**
///    written while the target is unbound; on a bound target it is recorded as the probe's
///    failure, by this box. A bind refused because another box bound the target meanwhile goes
///    on against that box ([`bound_meanwhile`]).
/// 3. The probe ([`probe_target`]) of the container's image, with the machine under it.
/// 4. The record: the machine step's box probe first (`record_box_probe`: its tags, `docker`
///    among them, and tools), then the image step's with [`record_probe`] by this box, its login
///    hints the command a person types ([`login_hints_for`]). A failed probe is recorded as the
///    target's `Failed`, and the machine is not written.
///
/// [`SshHost::on_this_box`]: htui_agent::ssh::host::SshHost::on_this_box
/// [`platform`]: htui_agent::ssh::probe::platform
/// [`probe_target`]: htui_agent::ssh::docker_probe::probe_target
/// [`record_probe`]: htui_agent::docker::probe::record_probe
/// [`login_hints_for`]: htui_agent::ssh::docker_probe::login_hints_for
pub(super) async fn probe_one_ssh_docker_target(
    args: &TargetProbeArgs,
    program: &htui_agent::ssh::host::SshProgram,
    helper: Option<&std::path::Path>,
    name: &mut String,
    login: &mut Vec<htui_agent::docker::probe::LoginHint>,
) -> Result<ProbedTarget, String> {
    use htui_agent::docker::probe::{ChildProbe, record_probe};
    use htui_agent::ssh::docker::SshDockerLocator;
    use htui_agent::ssh::docker_probe::{login_hints_for, probe_target};
    use htui_agent::ssh::host::SshHost;
    use htui_agent::ssh::probe::platform;
    use htui_core::model::{
        NewRemoteContainer, OsFamily, TargetBinding, TargetProbe, TargetProbeOutcome,
    };

    let TargetProbeArgs {
        backend,
        writer,
        here,
        target: id,
        ..
    } = args;
    let text = |err: StoreError| err.to_string();
    let mut target = writer.target(*id).await.map_err(text)?;
    name.clone_from(&target.name);
    // A failure reaching the remote before the probe ran: recorded on a bound target, only
    // answered on an unbound one.
    let failed = |target: htui_core::model::Target, why: String| async move {
        if target.box_id.is_none() {
            return Err(why);
        }
        writer
            .record_target_probe(&TargetProbe {
                target: target.id,
                at: Utc::now(),
                by: *here,
                outcome: TargetProbeOutcome::Failed { error: why.clone() },
            })
            .await
            .map_err(|err| unrecorded(Some(&why), &text(err)))?;
        Err(why)
    };
    // 1. The host: its failure is this box's, never recorded on the shared target.
    let host = SshHost::on_this_box(
        *here,
        writer.server_id(),
        program.clone(),
        helper.map(std::path::Path::to_path_buf),
    )
    .await?;
    let locator = match SshDockerLocator::of(&target) {
        Ok(locator) => locator,
        Err(why) => return failed(target, why).await,
    };
    // 2. Bind an unbound target to a new machine, named by the remote, and its container.
    let mut boxes = box_rows(writer).await.map_err(text)?;
    if target.box_id.is_none() {
        let unbound = TargetBinding {
            target: target.clone(),
            bound: None,
            host: None,
        };
        let remote = platform(&host, &unbound).await?;
        let attached = writer
            .bind_remote_container(NewRemoteContainer {
                machine: BoxId::new(),
                container: BoxId::new(),
                owner: *here,
                container_hostname: crate::target_settings::child_hostname(
                    &target.name,
                    &remote.hostname,
                ),
                hostname: remote.hostname,
                os_family: OsFamily::Linux,
                arch: remote.arch,
                target: *id,
            })
            .await;
        target = match attached {
            Ok(attached) => attached.target,
            Err(refused) => match writer.target(*id).await {
                Ok(reread) => bound_meanwhile(refused, reread).map_err(text)?,
                Err(_) => return Err(text(refused)),
            },
        };
        boxes = box_rows(writer).await.map_err(text)?;
    }
    // 3. The binding: the container, and the machine it runs on.
    let (bound, host_row) = target_place(&target, &boxes);
    let container = bound
        .as_ref()
        .map(|row| row.id)
        .ok_or_else(|| htui_core::model::target_not_bound(&target.name))?;
    let Some(machine) = bound.as_ref().and_then(|row| row.parent_box_id) else {
        let why = container_has_no_machine(&target.name);
        return failed(target, why).await;
    };
    let binding = TargetBinding {
        target,
        bound,
        host: host_row,
    };
    let inputs = ProbeInputs::read(backend, container).await?;
    let request = inputs.request(&binding);
    let outcome = probe_target(&host, &request, machine).await;
    // 4. The machine's box probe, then the image's record.
    if let Ok(probe) = &outcome {
        let probed = &probe.machine.report.probe;
        if probed.box_id == machine {
            writer
                .record_box_probe(probed)
                .await
                .map_err(|err| unrecorded(None, &text(err)))?;
        } else {
            tracing::warn!(
                target = %binding.target.name,
                box_id = %probed.box_id,
                "the machine step reported another box; its probe is not written"
            );
        }
    }
    let image: Result<ChildProbe, String> = outcome.map(|probe| probe.container);
    let (written, agents_written) =
        record_probe(writer, *here, &binding, &image, Utc::now(), |rows| {
            login_hints_for(
                std::path::Path::new("ssh"),
                &locator,
                binding.target.id,
                rows,
                &inputs.agents,
            )
        })
        .await
        .map(|summary| {
            *login = summary.login;
            (summary.target, summary.agents_written)
        })
        .map_err(|err| unrecorded(image.as_ref().err(), &text(err)))?;
    image?;
    let boxes = box_rows(writer).await.map_err(text)?;
    let (bound, host_row) = target_place(&written, &boxes);
    Ok(ProbedTarget {
        status: written.status(bound.as_ref(), host_row.as_ref()),
        agents_written,
    })
}

/// MOD-131 M3 P43: an ssh_docker target bound to a box that names no machine as its parent (a
/// row no `bind_remote_container` wrote).
pub(super) fn container_has_no_machine(name: &str) -> String {
    format!(
        "target {name}: its container box names no machine it runs on; retire it and add it again"
    )
}

/// MOD-131 R1 (F3): a bind of an unbound ssh target was `refused`, and `reread` is the target
/// read again after it. Two boxes probing one unbound target at once both ask the remote and both
/// bind; the second is refused (`target_bound_elsewhere`). When the target is now bound, and not
/// retired, the probe goes on against that box: the target as read again. Otherwise the refusal.
pub(super) fn bound_meanwhile(
    refused: StoreError,
    reread: htui_core::model::Target,
) -> Result<htui_core::model::Target, StoreError> {
    if reread.box_id.is_some() && reread.retired_at.is_none() {
        Ok(reread)
    } else {
        Err(refused)
    }
}

/// What a target probe answers when its record failed (MOD-44 R1 S-L5): the probe's own error
/// first when it failed (`probe`), the record's after it, so the real reason is not lost; the
/// record's alone when the probe answered.
pub(super) fn unrecorded(probe: Option<&String>, record: &str) -> String {
    match probe {
        Some(probe) => format!("{probe} \u{b7} the probe was not recorded: {record}"),
        None => record.to_owned(),
    }
}

/// The enabled agents a probe just found `missing` whose launch declares where to install them
/// from (PRD D7): named on the status line, never installed.
pub(super) fn installable(agents: &[htui_core::model::AgentSummary]) -> Vec<String> {
    agents
        .iter()
        .filter(|summary| summary.agent.enabled)
        .filter(|summary| {
            summary
                .on_box
                .as_ref()
                .and_then(ProbeSnapshot::from_row)
                .is_some_and(|snapshot| matches!(snapshot.status, ProbeStatus::Missing))
        })
        .filter(|summary| htui_agent::launch::declares_install(&summary.agent.launch))
        .map(|summary| summary.agent.name.clone())
        .collect()
}

/// Whether this box's row for an agent is worth re-probing (plan D55).
///
/// Four ways to be stale and one way to be fresh: no row at all, a row no probe ever stamped, a
/// stamp further back than [`PROBE_TTL`], or a registry row **edited since** the probe read it. A
/// stamp in the *future* — a clock that stepped backwards under an NTP correction or a suspended
/// laptop — is not stale: `to_std` refuses a negative age, and treating one as "very old" would
/// re-probe on every chat until the clock caught up.
///
/// The fourth is age's blind spot and D58 is what opened it. Since the driver spawns
/// `probe.resolved` whenever its rules pass, the recording is no longer a hint the chat may
/// improve on — it *is* the launch. A hand-edited `agent.launch` (different args, a new
/// `HTUI_TOOL_*`, another binary entirely) would then be ignored for up to a day while every chat
/// kept spawning what was recorded from the row as it used to be. The store stamps that edit in
/// `agent.updated_at`, and a probe never writes `agents`, so the comparison has no way to see its
/// own work: the two stamps meeting is the steady state, and only `agents` moving past
/// `agent_box` is an edit. Nothing is compared *inside* the two documents — a byte-for-byte
/// launch comparison would re-probe on a whitespace change and still miss a `PATH` that moved.
///
/// A re-probe is cheap and asynchronous (D55 spawns it beside the chat, never in front of it), so
/// the failure this errs towards is one extra tier-2 handshake, not a delayed conversation.
#[must_use]
pub fn needs_reprobe(agent: &Agent, on_box: Option<&AgentBox>, now: DateTime<Utc>) -> bool {
    let Some(probed_at) = on_box.and_then(|row| row.probed_at) else {
        return true;
    };
    if agent.updated_at > probed_at {
        return true;
    }
    now.signed_duration_since(probed_at)
        .to_std()
        .is_ok_and(|age| age > PROBE_TTL)
}

/// The `ChatStart` re-probe: tier 2 over one row, answering nobody (plan D55, plan D60).
///
/// **Tier 2 only.** Resolution is unavoidable — tier 2 has nothing to spawn without it — but the
/// `--version` children are skipped ([`ProbeEnv::without_versions`]), because what a lazy
/// re-probe is checking is whether the launch still *runs*, and three extra processes per chat to
/// re-read version strings that only the Settings tab renders is a cost with no reader.
///
/// Nothing here can fail the chat: it holds no chat channel, sends no reply, and a write that
/// fails is a `warn!` and nothing else. A `failed` verdict writes `enabled = false` and the
/// running conversation is untouched — the row it wrote is for the *next* chat.
///
/// **Not a task of its own.** The staleness trigger spawns it into the runtime's `background`
/// because the chat it belongs to is still going; the D60 trigger awaits it inline, because by
/// then the chat is over and its task has nothing left to do (blueprint P-7).
///
/// **One at a time per row** ([`ReprobeClaims`]). Both triggers arrive here, so this is the one
/// place that can see the overlap two chats create, and refusing is right for either of them: the
/// re-probe already in flight is asking the same question of the same box and will write the same
/// answer.
pub(super) async fn run_reprobe(args: ReprobeArgs) {
    let ReprobeArgs {
        writer,
        box_id,
        agent,
        existing,
        cwd,
        claims,
    } = args;
    // Held for the whole probe and dropped with this future, aborted or not.
    let Some(_claim) = claims.claim((agent.id, box_id)) else {
        tracing::debug!(
            agent = %agent.name,
            "a re-probe for this row is already running; leaving it to that one"
        );
        return;
    };
    let ctx = ProbeContext {
        env: ProbeEnv::host(cwd).without_versions(),
        now: Utc::now(),
    };
    match probe_agent(
        &agent,
        box_id,
        existing.as_ref(),
        &ctx,
        &SpawnTier2::default(),
    )
    .await
    {
        ProbeOutcome::Row(row) => {
            if let Err(err) = writer.upsert_agent_box(&row).await {
                tracing::warn!(
                    agent = %agent.name,
                    %err,
                    "a stale agent_box row could not be refreshed"
                );
            }
        }
        // Plan D51 again, from the other trigger: a hand-written row the probe could not confirm
        // is left exactly as it is. `debug!`, not `info!` — nobody asked for this probe.
        ProbeOutcome::Kept { reason } => {
            tracing::debug!(agent = %agent.name, reason, "the re-probe left a row alone");
        }
    }
}
