//! Tests of the collect rows and the collect verdict.
#![cfg(test)]

use super::*;

/// MOD-132 M3 P4: a driven run parked at its `collect` stage is one `collect` row on the
/// stage row, never a `gate` row, and nothing else of the run is listed.
#[test]
fn a_parked_collect_stage_is_a_collect_row_not_a_gate_row() {
    let parked = collect_parked();
    let (run, steps) = &parked.runs[0];

    let view = one(&parked);

    // MOD-132 M3 R1: no `u` row beside it; `run_resumable` refuses a run parked at collect.
    assert_eq!(
        view.rows,
        [row(
            &parked,
            Some(run.id),
            Some(steps[0].id),
            COLLECT_LABEL,
            WaitingReason::Collect,
            COLLECT_TEXT,
        )]
    );
    assert_eq!(WaitingReason::Collect.label(), "collect");
    assert_eq!(view.working, 1, "the parked run owns its rows");
}

/// MOD-132 M3 P4: one clause per repo, by repo name, for every state, naming a rewrite and
/// the host-executing paths, each path escaped.
#[test]
fn collect_text_names_each_repo_state() {
    let run = RunId::from_uuid(Uuid::from_u128(1));
    let mut docs = collected(run, "docs", CollectState::NeedsConsent);
    docs.row.tip = Some("c".repeat(40));
    docs.row.rewritten_from = Some("b".repeat(40));
    docs.row.local_tip = docs.row.rewritten_from.clone();
    docs.row.config_paths = vec![".envrc".to_owned(), "hooks/\npost".to_owned()];
    let mut etc = collected(run, "etc", CollectState::NeedsConsent);
    etc.row.tip = Some("c".repeat(40));
    etc.row.config_paths = vec!["Makefile".to_owned()];
    let mut web = collected(run, "web", CollectState::Refused);
    web.row.refusal = Some("`web` has uncommitted changes on htui/item/FEAT-1".to_owned());
    let rows = [
        web,
        collected(run, "www", CollectState::Nothing),
        docs,
        collected(run, "cli", CollectState::Waiting),
        collected(run, "wiki", CollectState::Collected),
        collected(run, "api", CollectState::Prepared),
        etc,
        collected(run, "db", CollectState::Requested),
    ];

    let text = collect_text(&rows);

    assert_eq!(
        text,
        [
            "`api` ready to collect".to_owned(),
            "`cli` ready to collect".to_owned(),
            "`db` collecting".to_owned(),
            format!(
                "`docs` needs your confirmation, rewrites htui/item/FEAT-1 at bbbbbbb: \
                     .envrc, {}",
                htui_orch::target::collect::display_path("hooks/\npost")
            ),
            "`etc` needs your confirmation: Makefile".to_owned(),
            "`web` refused: `web` has uncommitted changes on htui/item/FEAT-1".to_owned(),
            "`wiki` collected".to_owned(),
            "`www` nothing to collect".to_owned(),
        ]
        .join("; ")
    );
    assert!(
        !text.contains('\n'),
        "a control character is escaped: {text}"
    );
}

/// MOD-132 M3 P5: with no facts (offline, or not read) the row reads the generic text; with
/// them, only its own run's rows.
#[test]
fn a_collect_row_without_facts_reads_the_generic_text() {
    let mut parked = collect_parked();
    assert_eq!(one(&parked).rows[0].text, COLLECT_TEXT);

    let run = parked.runs[0].0.id;
    let other = RunId::from_uuid(Uuid::from_u128(99));
    parked.collects = vec![
        collected(run, "web", CollectState::Waiting),
        collected(other, "api", CollectState::Collected),
    ];
    assert_eq!(one(&parked).rows[0].text, "`web` ready to collect");
}

/// MOD-132 M3 P4: a `collect` row is since its stage row's last change.
#[test]
fn a_collect_row_is_since_the_stage_rows_last_change() {
    let parked = stamped(collect_parked());
    let mut rows = sinces(&parked);
    rows.retain(|(reason, _, _)| *reason != WaitingReason::Unblock);

    assert_eq!(
        rows,
        [(
            WaitingReason::Collect,
            COLLECT_TEXT.to_owned(),
            demo_at(2, 6)
        )]
    );
}

/// MOD-132 M3 P6: the `collect` verdict is `collect_enabled`'s: a driven run parked at
/// `collect` asks nothing yet; a local run (no `collect` stage row) and a walking one carry the
/// engine's sentence, and a staged run the same box holds (an enrolled worker's) is as collectable
/// as a driven one (MOD-47 M3 D2).
#[test]
fn verdicts_collect_refuses_a_local_run_and_a_walking_run() {
    let parked = collect_parked();
    let run = parked.runs[0].0.id;
    let collect = |candidate: &WaitingCandidate| verdict(candidate).runs[&run].collect.clone();
    assert_eq!(collect(&parked), Ok(CollectAsk::default()));

    let mut staged = parked.clone();
    staged.runs[0].0.executing_box_id = Some(staged.runs[0].0.target_box_id);
    assert_eq!(
        collect(&staged),
        Ok(CollectAsk::default()),
        "the collect stage row says it is staged, whatever the box ids"
    );

    let mut local = staged.clone();
    local.runs[0].1.clear();
    assert_eq!(
        collect(&local),
        Err(format!(
            "run {run} cannot be collected: {}",
            htui_orch::command::not_driven()
        ))
    );

    let mut walking = parked.clone();
    walking.runs[0].0.status = RunStatus::Running;
    walking.runs[0].1[0].status = StepStatus::Running;
    assert_eq!(
        collect(&walking),
        Err(format!(
            "run {run} cannot be collected: {}",
            htui_orch::command::not_waiting_to_collect(RunStatus::Running)
        ))
    );
}

/// MOD-132 M3 P6: offline the `collect` verdict is unreachable, as `cancel` and `cleanup`
/// are, even for a run the rows say is parked at `collect`.
#[test]
fn the_collect_verdict_is_unreachable_offline() {
    let parked = collect_parked();
    let run = parked.runs[0].0.id;
    let mut actions = verdict(&parked);
    assert!(actions.runs[&run].collect.is_ok(), "online it is enabled");

    refuse_offline(&mut actions);

    let unreachable = htui_store::DATABASE_UNREACHABLE.to_owned();
    assert_eq!(actions.runs[&run].collect, Err(unreachable.clone()));
    assert_eq!(actions.runs[&run].cancel, Err(unreachable.clone()));
    assert_eq!(actions.runs[&run].cleanup, Err(unreachable));
}
