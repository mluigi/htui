//! The `modal` topic of `tests`.
#![cfg(test)]

use super::*;

/// `accepted` for `step`.
fn accepted(step_id: htui_core::model::StepId) -> StoreReply {
    use htui_agent::driver::DriverCaps;
    StoreReply::ChatAccepted {
        step_id,
        session_ref: None,
        caps: DriverCaps {
            permission_requests: false,
            edit_proposals: false,
            plans: false,
            thoughts: false,
            follow_up_in_session: false,
            resume: false,
            usage: false,
            usage_mid_turn: false,
            authenticate: false,
            mcp_stdio: false,
            mcp_http: false,
        },
        prompts: false,
    }
}

/// `n`, `body`, `Enter` (the rewrite out, not accepted yet), then `Esc`: stopped before its
/// acceptance, the review as typed.
fn stop_before_acceptance(bench: &Bench, view: &mut RequirementsView, body: &str) {
    bench.key(view, KeyCode::Char('n'));
    bench.typed(view, body);
    bench.key(view, KeyCode::Enter);
    let sent = bench.emit.take();
    assert!(
        matches!(
            requests(&sent).as_slice(),
            [StoreRequest::RequirementRewrite { .. }]
        ),
        "{sent:?}"
    );
    bench.key(view, KeyCode::Esc);
    assert!(view.composing());
}

/// R3 D-M1 (a): a rewrite stopped before its acceptance and its modal closed (discarded, or
/// `Enter` creating the review) is cancelled on the acceptance all the same: exactly one
/// `ChatCancel`, and nothing left waiting.
#[tokio::test]
async fn a_closed_modal_s_stopped_rewrite_is_cancelled_on_acceptance() {
    use htui_core::model::StepId;
    for close in ["discard", "create"] {
        let (snapshot, bench) = bench().await;
        let mut view = bench.view(snapshot);
        stop_before_acceptance(&bench, &mut view, "Never rewritten.");
        if close == "discard" {
            bench.key(&mut view, KeyCode::Esc);
            bench.key(&mut view, KeyCode::Esc);
            bench.key(&mut view, KeyCode::Char('y'));
        } else {
            bench.key(&mut view, KeyCode::Enter);
            let sent = bench.emit.take();
            let [StoreRequest::MintRequirements { .. }] = requests(&sent)[..] else {
                panic!("{close}: the batch went out: {sent:?}")
            };
            bench.reply(
                &mut view,
                &StoreReply::RequirementWritten {
                    snapshot: Err("store unreachable: gone".to_owned()),
                    outcome: RequirementWrite::Minted {
                        id: RequirementId::new(),
                        key: "R-ENT-3".to_owned(),
                        split: Vec::new(),
                    },
                },
            );
        }
        assert!(!view.composing(), "{close}: the modal closed");
        assert!(view.follows_turn(), "{close}: the turn is still followed");
        assert!(
            bench.emit.take().is_empty(),
            "{close}: nothing to cancel yet"
        );
        let step = StepId::new();
        bench.reply(&mut view, &accepted(step));
        let sent = bench.emit.take();
        assert!(
            matches!(
                requests(&sent).as_slice(),
                [StoreRequest::ChatCancel { step_id }] if *step_id == step
            ),
            "{close}: {sent:?}"
        );
        assert!(!view.follows_turn(), "{close}: nothing left waiting");
        bench.reply(&mut view, &accepted(StepId::new()));
        assert!(bench.emit.take().is_empty(), "{close}: one cancel");
    }
}

/// R3 D-M1 (b): a modal opened while a closed one's rewrite waits on its cancel takes it
/// over: its own rewrite is held until that acceptance, then goes after the cancel.
#[tokio::test]
async fn a_new_modal_waits_on_the_closed_one_s_cancel() {
    use htui_core::model::StepId;
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot);
    stop_before_acceptance(&bench, &mut view, "First.");
    bench.key(&mut view, KeyCode::Esc);
    bench.key(&mut view, KeyCode::Esc);
    bench.key(&mut view, KeyCode::Char('y'));
    assert!(!view.composing());
    bench.key(&mut view, KeyCode::Char('n'));
    assert!(view.orphan.is_none(), "the new modal took it over");
    bench.typed(&mut view, "Second.");
    bench.key(&mut view, KeyCode::Enter);
    assert!(bench.emit.take().is_empty(), "held");
    let step = StepId::new();
    bench.reply(&mut view, &accepted(step));
    let sent = bench.emit.take();
    assert!(
        matches!(
            requests(&sent).as_slice(),
            [StoreRequest::ChatCancel { step_id }, StoreRequest::RequirementRewrite { .. }]
                if *step_id == step
        ),
        "{sent:?}"
    );
}

/// R3 D-L2: the same workspace with another member list keeps the modal and its draft;
/// another workspace closes it, says so, cancels its running rewrite at the first reply, and
/// a batch it had in flight still lands with its notice.
#[tokio::test]
async fn a_view_reset_keeps_or_closes_the_modal() {
    use htui_core::model::StepId;
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot.clone());
    bench.key(&mut view, KeyCode::Char('n'));
    bench.typed(&mut view, "Kept.");
    let mut fewer = bench.summary.clone();
    fewer
        .projects
        .retain(|project| project.project_id != ids::PROJECT_AGY);
    assert!(
        view.show(&fewer, Owner::Workspace, &bench.ctx()),
        "read again"
    );
    let _ = bench.emit.take();
    assert!(view.composing(), "same workspace: the modal stays");
    bench.typed(&mut view, " Still.");
    assert_eq!(
        view.compose
            .as_ref()
            .map(|compose| format!("{compose:?}").contains("describe_len: 12")),
        Some(true),
        "the draft is kept: {:?}",
        view.compose
    );

    // Another workspace, a rewrite running: closed, said, cancelled on the first reply.
    bench.key(&mut view, KeyCode::Enter);
    let _ = bench.emit.take();
    let mut other = bench.summary.clone();
    other.workspace_id = htui_core::model::WorkspaceId::new();
    view.show(&other, Owner::Workspace, &bench.ctx());
    let _ = bench.emit.take();
    assert!(!view.composing());
    assert_eq!(
        view.notice,
        Some(Notice::Info(super::super::DRAFT_CLOSED.to_owned()))
    );
    let step = StepId::new();
    bench.reply(&mut view, &accepted(step));
    let sent = bench.emit.take();
    assert!(
        matches!(
            requests(&sent).as_slice(),
            [StoreRequest::ChatCancel { step_id }] if *step_id == step
        ),
        "{sent:?}"
    );
    assert!(!view.follows_turn());

    // A batch in flight lands with its notice after its modal closed.
    let mut view = bench.view(snapshot.clone());
    mint(&bench, &mut view, "In flight.");
    view.show(&other, Owner::Workspace, &bench.ctx());
    let _ = bench.emit.take();
    view.snapshot = Some(snapshot);
    bench.key(&mut view, KeyCode::Char('n'));
    assert_eq!(
        view.notice,
        Some(Notice::Error(super::super::in_flight(MINT_NAME))),
        "one batch at a time"
    );
    bench.reply(
        &mut view,
        &StoreReply::RequirementWritten {
            snapshot: Err("store unreachable: gone".to_owned()),
            outcome: RequirementWrite::Minted {
                id: RequirementId::new(),
                key: "R-ENT-3".to_owned(),
                split: Vec::new(),
            },
        },
    );
    assert_eq!(
        view.notice,
        Some(Notice::Info("created R-ENT-3".to_owned()))
    );
}

/// R3 D-L1: a reveal refused over the modal is said on the modal's own line, not under it,
/// and closes with it. D-L6: `n` before the first read says the requirements still load.
#[tokio::test]
async fn a_refused_reveal_is_said_on_the_modal_and_n_before_a_read_says_so() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot);
    bench.key(&mut view, KeyCode::Char('n'));
    assert_eq!(
        view.reveal(ids::REQ_STO_1, "R-STO-1", &bench.ctx()),
        Revealed::Refused
    );
    assert_eq!(modal_said(&view), Some(CLOSE_THE_FIELD_FIRST));
    assert_eq!(view.notice, None, "not on the pane it covers");
    assert!(view.refuse_over_form());
    assert_eq!(view.notice, None);
    bench.key(&mut view, KeyCode::Esc);
    assert!(!view.composing());
    assert_eq!(view.notice, None, "nothing left behind");

    let mut view = bench.view(view.snapshot.clone().expect("held"));
    view.snapshot = None;
    bench.key(&mut view, KeyCode::Char('n'));
    assert!(!view.composing());
    assert_eq!(
        view.notice,
        Some(Notice::Info(super::super::STILL_LOADING.to_owned()))
    );
}

/// MOD-118 M3 D10: a write in flight refuses `n` before the modal opens; with the modal
/// open a reveal or a restore moves nothing under it.
#[tokio::test]
async fn n_is_refused_in_flight_and_the_modal_holds_its_place() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot);
    let name = amend(&bench, &mut view);
    bench.key(&mut view, KeyCode::Esc);
    view.mode = Mode::Browse;
    bench.key(&mut view, KeyCode::Char('n'));
    assert!(!view.composing());
    assert_eq!(
        view.notice,
        Some(Notice::Error(super::super::in_flight(name)))
    );
    view.busy = None;
    bench.key(&mut view, KeyCode::Char('n'));
    assert!(view.composing());
    assert!(view.captures() && view.form_open());
    assert_eq!(
        view.reveal(ids::REQ_STO_1, "R-STO-1", &bench.ctx()),
        Revealed::Refused
    );
    assert!(!view.restore_row("area:x", &bench.ctx()));
    assert!(view.composing(), "the modal stays");
}

/// MOD-39 review #1 (the Requirements tab's, ported): a stale answer moves the head, so the
/// detail still on screen for the same row is re-read rather than left showing the old one.
#[tokio::test]
async fn a_stale_answer_rereads_the_detail_on_screen() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot.clone());
    bench.key(&mut view, KeyCode::Char('W'));
    bench.typed(&mut view, "ANA-2");
    bench.key(&mut view, KeyCode::Enter);
    bench.typed(&mut view, "R-ENT-1");
    bench.key(&mut view, KeyCode::Enter);
    let _ = bench.emit.take();

    let withdrawn = with_ent_1(snapshot, 3, RequirementState::Withdrawn);
    bench.reply(
        &mut view,
        &StoreReply::RequirementsStale(Box::new(withdrawn)),
    );
    let sent = bench.emit.take();
    assert!(
        requests(&sent).iter().any(
            |request| matches!(request, StoreRequest::RequirementDetail(id) if *id == ids::REQ_ENT_1)
        ),
        "{sent:?}"
    );
}
