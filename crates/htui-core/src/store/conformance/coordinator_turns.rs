//! MOD-136 M3 T1: coordinator turns under their host's lease (S2, S3): the start, the fenced finish,
//! the sweep, the checklists due, the last turn and the follow-ups a leased turn takes.

use super::*;
use crate::model::{
    ChecklistDue, CoordinatorOwner, CoordinatorRunSpec, CoordinatorTurn, NewChildBox, TargetKind,
    TurnLease, TurnStart,
};
use crate::prompt::settings::SettingKey;
use crate::store::SettingRung;
use crate::store::traits::{
    checklist_turn_needs_a_graph_run, coordinator_turn_interrupted, not_a_terminal_status,
};

/// A coordinator spec for `owner` on the fixture box, by the fixture user and agent.
fn turn_spec(owner: CoordinatorOwner) -> CoordinatorRunSpec {
    CoordinatorRunSpec::mint(
        owner,
        ids::BOX,
        ids::USER,
        ids::AGENT_CLAUDE,
        "sonnet".to_owned(),
    )
}

/// The lease `host` holds on the fixture box for `ttl`.
fn host_lease(host: Uuid, ttl: TimeDelta) -> TurnLease {
    TurnLease {
        owner: host,
        box_id: ids::BOX,
        ttl,
    }
}

/// The turn's run, or a panic naming the case.
async fn turn_run<S: WriteStore>(case: &str, store: &S, run: RunId) -> Run {
    store
        .run(run)
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: run {run} is stored"))
}

/// A fresh graph run of `htui`, the run a checklist turn is for.
async fn graph_run<S: WriteStore>(case: &str, store: &S, title: &str) -> RunId {
    let item = store
        .mint_item(new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, title))
        .await
        .expect(case);
    store
        .create_run(new_run(ids::PROJECT_HTUI, item.id, Vec::new()))
        .await
        .expect(case)
        .id
}

/// MOD-136 M3 S2, S3: a turn starts under its host's lease. The run carries the lease's box and an
/// expiry of the store's clock plus the TTL, and the host alone refreshes it; a replay of the same
/// spec answers `Started`; another spec of the owner answers `Live` with the live turn's box.
pub(super) async fn a_coordinator_turn_starts_under_its_hosts_lease<S: WriteStore>(store: &S) {
    const CASE: &str = "a_coordinator_turn_starts_under_its_hosts_lease";
    let owner = CoordinatorOwner::Project(ids::PROJECT_HTUI);
    let host = Uuid::now_v7();
    let spec = turn_spec(owner);
    let before = Utc::now();
    assert_eq!(
        store
            .start_coordinator_turn(&spec, host_lease(host, LEASE), None)
            .await
            .expect(CASE),
        TurnStart::Started,
        "{CASE}: a free owner starts its turn"
    );
    let run = turn_run(CASE, store, spec.run_id).await;
    assert_eq!(
        (
            run.kind,
            run.status,
            run.item_id,
            run.executing_box_id,
            run.lease_box_id
        ),
        (
            RunKind::Coordinator,
            RunStatus::Running,
            None,
            Some(ids::BOX),
            Some(ids::BOX)
        ),
        "{CASE}: a running turn, leased from the box that hosts it"
    );
    let expiry = run
        .lease_expires_at
        .unwrap_or_else(|| panic!("{CASE}: the turn holds a lease"));
    let slack = TimeDelta::seconds(30);
    assert!(
        expiry >= before + LEASE - slack && expiry <= Utc::now() + LEASE + slack,
        "{CASE}: the lease runs the TTL from the store's clock, got {expiry}"
    );
    assert!(
        !store
            .refresh_lease(spec.run_id, Uuid::now_v7(), LEASE)
            .await
            .expect(CASE),
        "{CASE}: another process cannot refresh the turn's lease"
    );
    assert!(
        store
            .refresh_lease(spec.run_id, host, LEASE)
            .await
            .expect(CASE),
        "{CASE}: its host refreshes it"
    );

    assert_eq!(
        store
            .start_coordinator_turn(&spec, host_lease(host, LEASE), None)
            .await
            .expect(CASE),
        TurnStart::Started,
        "{CASE}: a replayed spec is stored already"
    );
    let other = turn_spec(owner);
    assert_eq!(
        store
            .start_coordinator_turn(&other, host_lease(Uuid::now_v7(), LEASE), None)
            .await
            .expect(CASE),
        TurnStart::Live {
            run: spec.run_id,
            step: spec.step_id,
            box_id: Some(ids::BOX),
        },
        "{CASE}: another spec of the owner answers the live turn and the box that hosts it"
    );
    assert_eq!(
        store.run(other.run_id).await.expect(CASE),
        None,
        "{CASE}: the refused start wrote nothing"
    );
}

/// MOD-136 M3 S2, S3: the owner's next start reaps a turn whose host stopped: TTL 0 is expired by the
/// next statement, the old run and its step are `failed` with the interrupted sentence and its lease
/// is released, and the new turn starts.
pub(super) async fn an_expired_turn_is_reaped_when_the_owner_opens_another<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "an_expired_turn_is_reaped_when_the_owner_opens_another";
    let owner = CoordinatorOwner::Project(ids::PROJECT_HTUI);
    let (dead, host) = (Uuid::now_v7(), Uuid::now_v7());
    let old = turn_spec(owner);
    assert_eq!(
        store
            .start_coordinator_turn(&old, host_lease(dead, TimeDelta::zero()), None)
            .await
            .expect(CASE),
        TurnStart::Started,
        "{CASE}: the dying host's turn starts"
    );
    let new = turn_spec(owner);
    assert_eq!(
        store
            .start_coordinator_turn(&new, host_lease(host, LEASE), None)
            .await
            .expect(CASE),
        TurnStart::Started,
        "{CASE}: its lease expired, so the owner's next start reaps it and starts"
    );
    let reaped = turn_run(CASE, store, old.run_id).await;
    assert_eq!(
        (reaped.status, reaped.failure.as_deref()),
        (
            RunStatus::Failed,
            Some(coordinator_turn_interrupted().as_str())
        ),
        "{CASE}: the old turn failed, in the sentence both stores write"
    );
    assert!(
        reaped.finished_at.is_some(),
        "{CASE}: the old turn is finished"
    );
    let steps = store.run_steps(old.run_id).await.expect(CASE);
    assert_eq!(
        steps.iter().map(|step| step.status).collect::<Vec<_>>(),
        vec![StepStatus::Failed],
        "{CASE}: and its step"
    );
    assert!(
        !store
            .refresh_lease(old.run_id, dead, LEASE)
            .await
            .expect(CASE),
        "{CASE}: its lease is released"
    );
    assert_eq!(
        turn_run(CASE, store, new.run_id).await.status,
        RunStatus::Running,
        "{CASE}: the new turn runs"
    );
}

/// MOD-136 M3 S2, D2: one checklist turn per graph run, whatever its outcome: a later start naming
/// the same graph run answers `Checklisted` with the first turn and writes nothing. A
/// `checklist_of` that is a chat run, an unknown run or a graph run of another project is refused
/// in one sentence.
pub(super) async fn a_checklist_turn_is_opened_once_per_graph_run<S: WriteStore>(store: &S) {
    const CASE: &str = "a_checklist_turn_is_opened_once_per_graph_run";
    let owner = CoordinatorOwner::Project(ids::PROJECT_HTUI);
    let host = Uuid::now_v7();
    let graph = graph_run(CASE, store, "settled").await;
    let first = turn_spec(owner);
    assert_eq!(
        store
            .start_coordinator_turn(&first, host_lease(host, LEASE), Some(graph))
            .await
            .expect(CASE),
        TurnStart::Started,
        "{CASE}: the graph run's checklist turn starts"
    );
    assert!(
        store
            .finish_coordinator_turn(first.run_id, host, RunStatus::Failed, Some("boom"))
            .await
            .expect(CASE),
        "{CASE}: and ends, failed"
    );

    let again = turn_spec(owner);
    assert_eq!(
        store
            .start_coordinator_turn(&again, host_lease(host, LEASE), Some(graph))
            .await
            .expect(CASE),
        TurnStart::Checklisted { run: first.run_id },
        "{CASE}: a failed checklist turn still holds its graph run"
    );
    assert_eq!(
        store.run(again.run_id).await.expect(CASE),
        None,
        "{CASE}: the refused start wrote nothing"
    );
    assert_eq!(
        store
            .start_coordinator_turn(&again, host_lease(host, LEASE), None)
            .await
            .expect(CASE),
        TurnStart::Started,
        "{CASE}: a turn naming no graph run is a person's, and starts"
    );
    assert!(
        store
            .finish_coordinator_turn(again.run_id, host, RunStatus::Done, None)
            .await
            .expect(CASE),
        "{CASE}: and ends"
    );

    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    store.start_chat_run(&chat).await.expect(CASE);
    let foreign_item = store
        .mint_item(new_item(
            ids::PROJECT_AGY,
            ids::KIND_AGY_FEAT,
            "of another project",
        ))
        .await
        .expect(CASE);
    let foreign = store
        .create_run(new_run(ids::PROJECT_AGY, foreign_item.id, Vec::new()))
        .await
        .expect(CASE)
        .id;
    let sentence = checklist_turn_needs_a_graph_run();
    for (what, named) in [
        ("a chat run", chat.run_id),
        ("an unknown run", RunId::new()),
        ("a coordinator turn", first.run_id),
        ("a graph run of another project", foreign),
    ] {
        constraint_exactly(
            CASE,
            store
                .start_coordinator_turn(&turn_spec(owner), host_lease(host, LEASE), Some(named))
                .await,
            &sentence,
            what,
        );
    }
}

/// MOD-136 M3 S2: finishing a turn is fenced on its lease owner: another owner's finish writes
/// nothing, the right one's moves the run and its step and releases the lease, a second finish
/// answers `false`; a failure text is stored; a status that is not terminal is refused.
pub(super) async fn finish_coordinator_turn_is_fenced_on_the_lease<S: WriteStore>(store: &S) {
    const CASE: &str = "finish_coordinator_turn_is_fenced_on_the_lease";
    let owner = CoordinatorOwner::Project(ids::PROJECT_HTUI);
    let host = Uuid::now_v7();
    let spec = turn_spec(owner);
    store
        .start_coordinator_turn(&spec, host_lease(host, LEASE), None)
        .await
        .expect(CASE);
    assert!(
        !store
            .finish_coordinator_turn(spec.run_id, Uuid::now_v7(), RunStatus::Done, None)
            .await
            .expect(CASE),
        "{CASE}: another owner's finish is fenced"
    );
    let running = turn_run(CASE, store, spec.run_id).await;
    assert_eq!(
        (running.status, running.finished_at),
        (RunStatus::Running, None),
        "{CASE}: the fenced finish wrote nothing"
    );
    constraint_exactly(
        CASE,
        store
            .finish_coordinator_turn(spec.run_id, host, RunStatus::Running, None)
            .await,
        &not_a_terminal_status(RunStatus::Running),
        "a live status",
    );
    assert!(
        store
            .finish_coordinator_turn(spec.run_id, host, RunStatus::Done, None)
            .await
            .expect(CASE),
        "{CASE}: the owner's finish lands"
    );
    let done = turn_run(CASE, store, spec.run_id).await;
    assert_eq!(
        (
            done.status,
            done.failure.as_deref(),
            done.finished_at.is_some()
        ),
        (RunStatus::Done, None, true),
        "{CASE}: the run is done"
    );
    assert_eq!(
        store
            .run_steps(spec.run_id)
            .await
            .expect(CASE)
            .iter()
            .map(|step| (step.status, step.finished_at.is_some()))
            .collect::<Vec<_>>(),
        vec![(StepStatus::Done, true)],
        "{CASE}: and its step"
    );
    assert!(
        !store
            .refresh_lease(spec.run_id, host, LEASE)
            .await
            .expect(CASE),
        "{CASE}: the lease is released"
    );
    assert!(
        !store
            .finish_coordinator_turn(spec.run_id, host, RunStatus::Done, None)
            .await
            .expect(CASE),
        "{CASE}: a second finish finds the turn closed"
    );

    let next = turn_spec(owner);
    store
        .start_coordinator_turn(&next, host_lease(host, LEASE), None)
        .await
        .expect(CASE);
    assert!(
        store
            .finish_coordinator_turn(next.run_id, host, RunStatus::Failed, Some("it broke"))
            .await
            .expect(CASE),
        "{CASE}: a turn can fail"
    );
    let failed = turn_run(CASE, store, next.run_id).await;
    assert_eq!(
        (failed.status, failed.failure.as_deref()),
        (RunStatus::Failed, Some("it broke")),
        "{CASE}: with its failure"
    );
    assert!(
        matches!(
            store
                .finish_coordinator_turn(RunId::new(), host, RunStatus::Done, None)
                .await,
            Err(StoreError::NotFound { entity: "run", .. })
        ),
        "{CASE}: an unknown run is NotFound"
    );
}

/// MOD-136 M3 S2, S3: the box's sweep fails only the turns that box ran whose lease has expired: a
/// live-leased turn and an expired one of another box stay running; the one here fails with its
/// step.
pub(super) async fn reap_coordinator_turns_fails_only_this_boxs_expired_turns<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "reap_coordinator_turns_fails_only_this_boxs_expired_turns";
    let docker = store
        .create_target(new_target("turn child", TargetKind::Docker, json!({})))
        .await
        .expect(CASE);
    let child = BoxId::new();
    store
        .attach_child_box(NewChildBox {
            id: child,
            parent: ids::BOX,
            hostname: "turn-child".to_owned(),
            target: docker.id,
        })
        .await
        .expect(CASE);
    let host = Uuid::now_v7();

    let live = turn_spec(CoordinatorOwner::Project(ids::PROJECT_HTUI));
    let mut elsewhere = turn_spec(CoordinatorOwner::Project(ids::PROJECT_AGY));
    elsewhere.target_box_id = child;
    let here = turn_spec(CoordinatorOwner::Project(ids::PROJECT_VULKAN));
    for (spec, lease) in [
        (&live, host_lease(host, LEASE)),
        (
            &elsewhere,
            TurnLease {
                owner: host,
                box_id: child,
                ttl: TimeDelta::zero(),
            },
        ),
        (&here, host_lease(host, TimeDelta::zero())),
    ] {
        assert_eq!(
            store
                .start_coordinator_turn(spec, lease, None)
                .await
                .expect(CASE),
            TurnStart::Started,
            "{CASE}: each owner starts its turn"
        );
    }

    let now = Utc::now() + TimeDelta::minutes(1);
    assert_eq!(
        store
            .reap_coordinator_turns(ids::BOX, now)
            .await
            .expect(CASE),
        vec![here.run_id],
        "{CASE}: only the expired turn of this box is reaped"
    );
    for (spec, status) in [
        (&live, RunStatus::Running),
        (&elsewhere, RunStatus::Running),
        (&here, RunStatus::Failed),
    ] {
        assert_eq!(
            turn_run(CASE, store, spec.run_id).await.status,
            status,
            "{CASE}: {}'s turn",
            spec.owner.project()
        );
    }
    let reaped = turn_run(CASE, store, here.run_id).await;
    assert_eq!(
        (reaped.failure.as_deref(), reaped.finished_at.is_some()),
        (Some(coordinator_turn_interrupted().as_str()), true),
        "{CASE}: the reaped turn says why"
    );
    assert_eq!(
        store
            .run_steps(here.run_id)
            .await
            .expect(CASE)
            .iter()
            .map(|step| step.status)
            .collect::<Vec<_>>(),
        vec![StepStatus::Failed],
        "{CASE}: and its step failed"
    );
    assert_eq!(
        store
            .reap_coordinator_turns(ids::BOX, now)
            .await
            .expect(CASE),
        Vec::<RunId>::new(),
        "{CASE}: a second sweep finds nothing"
    );
    assert_eq!(
        store.reap_coordinator_turns(child, now).await.expect(CASE),
        vec![elsewhere.run_id],
        "{CASE}: the other box's own sweep reaps its turn"
    );
}

/// The settled item of `htui` a checklist is due for: a graph run that is `done` on the fixture
/// box, its records (`integrate`) as given.
async fn settled_item<S: WriteStore>(
    case: &str,
    store: &S,
    title: &str,
    integrate: &[(&Repo, IntegrateMode)],
) -> (ItemId, RunId) {
    let item = store
        .mint_item(new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, title))
        .await
        .expect(case);
    let changed: Vec<RepoId> = integrate.iter().map(|(repo, _)| repo.id).collect();
    let run = integrated_run(
        case,
        store,
        item.id,
        integrate,
        &changed,
        &[],
        Uuid::now_v7(),
        RunStatus::Done,
    )
    .await;
    (item.id, run)
}

/// MOD-136 M3 S2, S7, D2: a done item of a coordinated project is listed, with its graph run's
/// `started_by`, for the box that drove the run; not while a record is pending, not for a project
/// with no `coordinator` setting, not for another box, and not once a checklist turn names its run.
pub(super) async fn checklist_turns_due_lists_a_settled_item_of_a_coordinated_project_once<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str = "checklist_turns_due_lists_a_settled_item_of_a_coordinated_project_once";
    let repo = integration_repo(CASE, store, "checklist-pushed").await;
    let (clean, clean_run) = settled_item(CASE, store, "settled clean", &[]).await;
    let (pending, _) = settled_item(
        CASE,
        store,
        "settled with a record",
        &[(&repo, IntegrateMode::Push)],
    )
    .await;
    let (second, second_run) = settled_item(CASE, store, "settled too", &[]).await;

    assert_eq!(
        store.checklist_turns_due(ids::BOX).await.expect(CASE),
        Vec::new(),
        "{CASE}: no project has a coordinator yet"
    );

    let project = store
        .project(ids::PROJECT_HTUI)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the fixture project"));
    applied(
        CASE,
        store
            .set_setting(
                SettingRung::Project(ids::PROJECT_HTUI),
                SettingKey::Coordinator,
                json!({"agent_id": ids::AGENT_CLAUDE.as_uuid().to_string(), "model": "sonnet"}),
                Some(project.updated_at),
            )
            .await
            .expect(CASE),
    );

    let due = store.checklist_turns_due(ids::BOX).await.expect(CASE);
    assert!(
        due.iter().all(|row| row.project == ids::PROJECT_HTUI
            && row.owner == CoordinatorOwner::Project(ids::PROJECT_HTUI)),
        "{CASE}: only the coordinated project's items are listed, got {due:?}"
    );
    let listed: Vec<ItemId> = due.iter().map(|row| row.item).collect();
    assert!(
        listed.contains(&clean) && listed.contains(&second),
        "{CASE}: the settled items are listed, got {listed:?}"
    );
    assert!(
        !listed.contains(&pending),
        "{CASE}: an item whose record is not landed is not"
    );
    let row = due
        .iter()
        .find(|row| row.item == clean)
        .unwrap_or_else(|| panic!("{CASE}: the clean item is listed"));
    assert_eq!(
        row,
        &ChecklistDue {
            item: clean,
            item_key: store
                .item(clean)
                .await
                .expect(CASE)
                .unwrap_or_else(|| panic!("{CASE}: the item"))
                .key,
            project: ids::PROJECT_HTUI,
            owner: CoordinatorOwner::Project(ids::PROJECT_HTUI),
            run: clean_run,
            started_by: ids::USER,
        },
        "{CASE}: the row names the item, its graph run and the person who started it"
    );
    let mut order = Vec::new();
    for row in &due {
        let finished = turn_run(CASE, store, row.run).await.finished_at;
        order.push((finished.is_none(), finished, row.item));
    }
    let mut sorted = order.clone();
    sorted.sort_unstable();
    assert_eq!(order, sorted, "{CASE}: by (finished_at, item id)");
    assert_eq!(
        store.checklist_turns_due(BoxId::new()).await.expect(CASE),
        Vec::new(),
        "{CASE}: another box drove none of the runs"
    );

    let host = Uuid::now_v7();
    let turn = turn_spec(CoordinatorOwner::Project(ids::PROJECT_HTUI));
    assert_eq!(
        store
            .start_coordinator_turn(&turn, host_lease(host, LEASE), Some(clean_run))
            .await
            .expect(CASE),
        TurnStart::Started,
        "{CASE}: the checklist turn starts"
    );
    let live = store.checklist_turns_due(ids::BOX).await.expect(CASE);
    assert!(
        !live.iter().any(|row| row.item == clean) && live.iter().any(|row| row.item == second),
        "{CASE}: a turn names the run, so its item is not due again, though the turn is live"
    );
    store
        .finish_coordinator_turn(turn.run_id, host, RunStatus::Failed, Some("boom"))
        .await
        .expect(CASE);
    let after = store.checklist_turns_due(ids::BOX).await.expect(CASE);
    assert!(
        !after.iter().any(|row| row.item == clean),
        "{CASE}: nor once it failed"
    );
    assert!(
        after
            .iter()
            .any(|row| (row.item, row.run) == (second, second_run)),
        "{CASE}: the other item is still due"
    );
}

/// MOD-136 M3 S2, S5: the owner's newest terminal turn by `(started_at, id)`, with its step, agent
/// and executing box; a live turn and another owner's turn are never answered.
pub(super) async fn last_coordinator_turn_is_the_owners_newest_settled_turn<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "last_coordinator_turn_is_the_owners_newest_settled_turn";
    let htui = CoordinatorOwner::Project(ids::PROJECT_HTUI);
    let agy = CoordinatorOwner::Project(ids::PROJECT_AGY);
    let host = Uuid::now_v7();
    assert_eq!(
        store
            .last_coordinator_turn(ids::PROJECT_HTUI)
            .await
            .expect(CASE),
        None,
        "{CASE}: no turn yet"
    );

    let older = turn_spec(htui);
    let mut newer = turn_spec(htui);
    newer.started_at = older.started_at + TimeDelta::seconds(1);
    let mut live = turn_spec(htui);
    live.started_at = older.started_at + TimeDelta::seconds(2);
    let foreign = turn_spec(agy);
    for (spec, end) in [
        (&older, Some(RunStatus::Done)),
        (&newer, Some(RunStatus::Failed)),
        (&foreign, Some(RunStatus::Done)),
        (&live, None),
    ] {
        assert_eq!(
            store
                .start_coordinator_turn(spec, host_lease(host, LEASE), None)
                .await
                .expect(CASE),
            TurnStart::Started,
            "{CASE}: a turn starts"
        );
        if let Some(status) = end {
            assert!(
                store
                    .finish_coordinator_turn(spec.run_id, host, status, None)
                    .await
                    .expect(CASE),
                "{CASE}: and ends {status}"
            );
        }
    }

    let last = store
        .last_coordinator_turn(ids::PROJECT_HTUI)
        .await
        .expect(CASE);
    let finished_at = turn_run(CASE, store, newer.run_id).await.finished_at;
    assert_eq!(
        last,
        Some(CoordinatorTurn {
            run: newer.run_id,
            step: newer.step_id,
            status: RunStatus::Failed,
            agent_id: Some(ids::AGENT_CLAUDE),
            executing_box: Some(ids::BOX),
            finished_at,
        }),
        "{CASE}: the newer finished turn, not the live one"
    );
    assert_eq!(
        store
            .last_coordinator_turn(ids::PROJECT_AGY)
            .await
            .expect(CASE)
            .map(|turn| turn.run),
        Some(foreign.run_id),
        "{CASE}: another owner's turn is its own"
    );
    assert_eq!(
        store
            .last_coordinator_turn(ids::PROJECT_VULKAN)
            .await
            .expect(CASE),
        None,
        "{CASE}: an owner with no finished turn has none"
    );
}

/// MOD-136 M3 S8: a follow-up reaches a coordinator turn that holds a lease and an open window, as
/// it reaches a graph step (`request_follow_up` accepts every run kind but a chat's); a chat's step
/// still answers `Refused(ChatRun)`.
pub(super) async fn a_follow_up_reaches_a_leased_coordinator_turn<S: WriteStore>(store: &S) {
    const CASE: &str = "a_follow_up_reaches_a_leased_coordinator_turn";
    let host = Uuid::now_v7();
    let spec = turn_spec(CoordinatorOwner::Project(ids::PROJECT_HTUI));
    store
        .start_coordinator_turn(&spec, host_lease(host, LEASE), None)
        .await
        .expect(CASE);
    let session = RelaySessionId::new();
    let text = "also look at the other project";
    let new = follow_up(spec.step_id, text);
    assert_eq!(
        store.request_follow_up(new.clone()).await.expect(CASE),
        FollowUpRequest::Refused(FollowUpRefusal::NotStarted),
        "{CASE}: a leased turn whose window is not open has not started"
    );
    assert!(
        store
            .open_follow_ups(spec.run_id, spec.step_id, session, host)
            .await
            .expect(CASE),
        "{CASE}: the lease owner opens the window"
    );
    assert_eq!(
        store.request_follow_up(new.clone()).await.expect(CASE),
        FollowUpRequest::Queued(new.id),
        "{CASE}: a follow-up reaches the turn"
    );
    assert_eq!(
        store
            .next_follow_up(spec.step_id, session)
            .await
            .expect(CASE),
        Some(QueuedFollowUp {
            id: new.id,
            text: text.to_owned(),
        }),
        "{CASE}: with its text"
    );

    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    store.start_chat_run(&chat).await.expect(CASE);
    assert_eq!(
        store
            .request_follow_up(follow_up(chat.step_id, "no"))
            .await
            .expect(CASE),
        FollowUpRequest::Refused(FollowUpRefusal::ChatRun),
        "{CASE}: a chat's step takes none"
    );
}
