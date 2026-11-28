//! The `replies` topic of `tests`.
#![cfg(test)]

use super::*;

/// A refused re-read over a snapshot keeps the tree and says why; a good read clears it.
#[tokio::test]
async fn a_refused_reread_keeps_the_tree() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot.clone());
    let refused = StoreReply::Failed {
        request: READ_NAME,
        message: DATABASE_UNREACHABLE.to_owned(),
    };
    bench.reply(&mut view, &refused);
    assert!(view.snapshot.is_some(), "the tree stays");
    assert_eq!(
        view.notice,
        Some(Notice::Error(DATABASE_UNREACHABLE.to_owned()))
    );
    bench.reply(&mut view, &StoreReply::Requirements(Box::new(snapshot)));
    assert_eq!(view.notice, None, "a good read clears it");
    assert_eq!(view.unavailable, None);
}

/// D1: a read of another workspace (equal project lists included) is not this one's.
#[tokio::test]
async fn a_read_of_another_workspace_is_ignored() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot.clone());
    let mut other = snapshot;
    other.workspace_id = ids::WORKSPACE_GRAPHICS;
    other.projects.clear();
    bench.reply(&mut view, &StoreReply::Requirements(Box::new(other)));
    assert_eq!(
        view.snapshot.as_ref().map(|held| held.workspace_id),
        Some(ids::WORKSPACE_PLATFORM)
    );
}

/// MOD-59 D4: a read showing another session's amend is not this amend landing; the stale
/// answer that follows moves its token.
#[tokio::test]
async fn another_sessions_amend_does_not_land_this_one() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot.clone());
    amend(&bench, &mut view);
    assert!(view.busy.is_some(), "the amend went out");
    let mut theirs = with_ent_1(snapshot, 3, RequirementState::Active);
    for entry in &mut theirs.projects {
        for row in &mut entry.requirements {
            if row.id == ids::REQ_ENT_1 {
                "Theirs.".clone_into(&mut row.body);
            }
        }
    }
    bench.reply(
        &mut view,
        &StoreReply::Requirements(Box::new(theirs.clone())),
    );
    assert!(view.busy.is_some(), "still in flight");
    assert!(matches!(view.mode, Mode::Requirement(_)), "the form stays");
    bench.reply(&mut view, &StoreReply::RequirementsStale(Box::new(theirs)));
    assert!(view.busy.is_none());
    assert!(matches!(view.mode, Mode::Requirement(_)), "with its text");
    assert!(
        matches!(&view.notice, Some(Notice::Error(text)) if text.contains("now v3")),
        "{:?}",
        view.notice
    );
}

/// A stale answer whose head was withdrawn elsewhere offers no retry; a withdraw form closes,
/// and the detail on screen is read again.
#[tokio::test]
async fn a_stale_answer_over_a_withdrawn_head_says_so() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot.clone());
    bench.key(&mut view, KeyCode::Char('W'));
    bench.typed(&mut view, "ANA-2");
    bench.key(&mut view, KeyCode::Enter);
    bench.typed(&mut view, "R-ENT-1");
    bench.key(&mut view, KeyCode::Enter);
    let sent = bench.emit.take();
    assert!(
        matches!(
            requests(&sent).as_slice(),
            [StoreRequest::WithdrawRequirement { .. }]
        ),
        "{sent:?}"
    );
    let withdrawn = with_ent_1(snapshot, 3, RequirementState::Withdrawn);
    bench.reply(
        &mut view,
        &StoreReply::RequirementsStale(Box::new(withdrawn)),
    );
    assert!(view.busy.is_none());
    assert!(matches!(view.mode, Mode::Browse), "nothing left to retry");
    assert_eq!(
        view.notice,
        Some(Notice::Error(requirement_withdrawn("R-ENT-1")))
    );
    let sent = bench.emit.take();
    assert!(
        requests(&sent).iter().any(
            |request| matches!(request, StoreRequest::RequirementDetail(id) if *id == ids::REQ_ENT_1)
        ),
        "{sent:?}"
    );
}

/// Only the write in flight is freed by its refusal; the form keeps its text.
#[tokio::test]
async fn only_the_write_in_flight_is_freed_by_its_refusal() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot);
    bench.key(&mut view, KeyCode::Char('a'));
    bench.typed(&mut view, "API");
    bench.key(&mut view, KeyCode::Tab);
    bench.typed(&mut view, "Interface");
    save(&bench, &mut view);
    let sent = bench.emit.take();
    let sent = requests(&sent);
    let [request @ StoreRequest::CreateRequirementArea { project, .. }] = sent.as_slice() else {
        panic!("the area create went out: {sent:?}")
    };
    assert_eq!(*project, ids::PROJECT_HTUI);
    let area = request.name();
    bench.reply(
        &mut view,
        &StoreReply::Failed {
            request: requirements::REQUEST_NAMES
                .iter()
                .copied()
                .find(|name| *name != area && requirements::is_tab_write(name))
                .expect("another tab write"),
            message: "an older refusal".to_owned(),
        },
    );
    assert_eq!(view.busy, Some(area), "still in flight");
    bench.reply(
        &mut view,
        &StoreReply::Failed {
            request: area,
            message: "refused".to_owned(),
        },
    );
    assert_eq!(view.busy, None);
    assert_eq!(view.notice, Some(Notice::Error("refused".to_owned())));
    assert!(
        matches!(view.mode, Mode::NewArea(_)),
        "the form keeps its text"
    );
}

/// MOD-59 D4: an amend lands on its own reply, at the version the store wrote, although
/// another session amended again; its detail is read again.
#[tokio::test]
async fn an_amend_lands_on_its_own_reply_although_another_session_amended_again() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot.clone());
    let name = amend(&bench, &mut view);
    assert_eq!(view.busy, Some(name));
    let theirs = with_ent_1(snapshot, 4, RequirementState::Active);
    bench.reply(
        &mut view,
        &StoreReply::RequirementWritten {
            snapshot: Ok(Box::new(theirs)),
            outcome: RequirementWrite::Amended {
                id: ids::REQ_ENT_1,
                key: "R-ENT-1".to_owned(),
                version: 3,
            },
        },
    );
    assert_eq!(view.busy, None);
    assert!(matches!(view.mode, Mode::Browse), "the form closed");
    assert_eq!(
        view.notice,
        Some(Notice::Info("amended R-ENT-1 to v3".to_owned()))
    );
    let sent = bench.emit.take();
    assert!(
        requests(&sent).iter().any(
            |request| matches!(request, StoreRequest::RequirementDetail(id) if *id == ids::REQ_ENT_1)
        ),
        "{sent:?}"
    );
}

/// MOD-59 D4: a read that already shows the mint does not land it; its own reply does.
#[tokio::test]
async fn a_read_that_shows_the_mint_does_not_land_it() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot.clone());
    view.selected = Some(Row::Area(ids::AREA_ENT));
    let name = mint(&bench, &mut view, "Twice is too many.");
    let mut landed = snapshot;
    let entry = landed
        .projects
        .iter_mut()
        .find(|entry| entry.project_id == ids::PROJECT_HTUI)
        .expect("htui");
    let mut row = entry
        .requirements
        .iter()
        .find(|row| row.id == ids::REQ_ENT_1)
        .expect("R-ENT-1")
        .clone();
    row.id = RequirementId::new();
    row.number = Some(3);
    "R-ENT-3".clone_into(&mut row.key);
    "Twice is too many.".clone_into(&mut row.body);
    row.version = 1;
    let id = row.id;
    entry.requirements.push(row);
    bench.reply(
        &mut view,
        &StoreReply::Requirements(Box::new(landed.clone())),
    );
    assert_eq!(name, MINT_NAME);
    assert!(
        view.compose.as_ref().is_some_and(|compose| compose.busy()),
        "a read never lands the batch"
    );
    bench.reply(
        &mut view,
        &StoreReply::RequirementWritten {
            snapshot: Ok(Box::new(landed)),
            outcome: RequirementWrite::Minted {
                id,
                key: "R-ENT-3".to_owned(),
                split: Vec::new(),
            },
        },
    );
    assert!(!view.composing(), "the modal closed");
    assert_eq!(
        view.notice,
        Some(Notice::Info("created R-ENT-3".to_owned()))
    );
    assert_eq!(view.selected, Some(Row::Requirement(id)));
    assert_eq!(
        view.take_landed(),
        Some(Owner::Project(ids::PROJECT_HTUI)),
        "the tab selects the head's entry"
    );
}

/// MOD-59 H-10: a `RequirementWritten` for another write is a read (deciding a pending
/// reveal) or, with no snapshot, nothing.
#[tokio::test]
async fn a_requirement_written_for_another_write_is_a_read_or_nothing() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot.clone());
    let name = amend(&bench, &mut view);
    view.pending_reveal = Some((ids::REQ_STO_1, "R-STO-1".to_owned()));
    let minted = RequirementWrite::Minted {
        id: RequirementId::new(),
        key: "R-ENT-3".to_owned(),
        split: Vec::new(),
    };
    bench.reply(
        &mut view,
        &StoreReply::RequirementWritten {
            snapshot: Ok(Box::new(snapshot)),
            outcome: minted.clone(),
        },
    );
    assert_eq!(view.busy, Some(name), "not the amend's answer");
    assert!(matches!(view.mode, Mode::Requirement(_)), "the form stays");
    assert_eq!(view.notice, Some(Notice::Info(SAVING.to_owned())));
    assert_eq!(view.pending_reveal, None, "the read decided the reveal");
    assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_STO_1)));
    let _ = bench.emit.take();

    view.pending_reveal = Some((ids::REQ_STO_1, "R-STO-1".to_owned()));
    bench.reply(
        &mut view,
        &StoreReply::RequirementWritten {
            snapshot: Err("store unreachable: gone".to_owned()),
            outcome: minted,
        },
    );
    assert_eq!(view.busy, Some(name), "still in flight");
    assert_eq!(view.unavailable, None);
    assert!(
        view.pending_reveal.is_some(),
        "nothing was read to decide it"
    );
    assert!(requests(&bench.emit.take()).is_empty(), "nothing was sent");
}

/// MOD-59 review L4: an amend whose re-read failed lands, and reads no detail.
#[tokio::test]
async fn an_amend_whose_reread_failed_reads_no_detail() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot);
    amend(&bench, &mut view);
    bench.reply(
        &mut view,
        &StoreReply::RequirementWritten {
            snapshot: Err("store unreachable: gone".to_owned()),
            outcome: RequirementWrite::Amended {
                id: ids::REQ_ENT_1,
                key: "R-ENT-1".to_owned(),
                version: 3,
            },
        },
    );
    assert_eq!(view.busy, None);
    assert!(matches!(view.mode, Mode::Browse), "the form closed");
    assert_eq!(view.selected, Some(Row::Requirement(ids::REQ_ENT_1)));
    assert!(requests(&bench.emit.take()).is_empty(), "no detail read");
    assert_eq!(view.detail, None);
    assert_eq!(
        view.detail_error.as_deref(),
        Some("store unreachable: gone")
    );
    assert!(
        matches!(&view.notice, Some(Notice::Error(text))
            if text == "amended R-ENT-1 to v3 \u{2014} the re-read failed, switch sub-tab (l) and back to re-read: store unreachable: gone"),
        "no reload key on this stack: {:?}",
        view.notice
    );
}

/// MOD-59 review M1, MOD-118 M3 D12: a batch's `Failed` hedges, re-reads the shown
/// workspace's tree and keeps the review; a refusal given before the insert is plain.
#[tokio::test]
async fn a_failed_batch_rereads_the_tree_and_keeps_the_review() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot.clone());
    let name = mint(&bench, &mut view, "Never written.");
    bench.reply(
        &mut view,
        &StoreReply::Failed {
            request: name,
            message: "store unreachable: reset".to_owned(),
        },
    );
    assert!(
        modal_said(&view).is_some_and(|text| text
            .starts_with("store unreachable: reset \u{2014} the requirement may have been")),
        "{:?}",
        modal_said(&view)
    );
    assert_eq!(draft(&view), Some("Never written."));
    let sent = bench.emit.take();
    assert!(
        matches!(
            requests(&sent).as_slice(),
            [StoreRequest::Requirements(read)] if *read == bench.scope
        ),
        "exactly one tree read: {sent:?}"
    );

    for refusal in [
        StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned()),
        StoreError::Constraint(not_the_maintainer("htui")),
    ] {
        let message = refusal.to_string();
        let mut view = bench.view(snapshot.clone());
        let name = mint(&bench, &mut view, "Never written.");
        bench.reply(
            &mut view,
            &StoreReply::Failed {
                request: name,
                message: message.clone(),
            },
        );
        assert_eq!(modal_said(&view), Some(message.as_str()));
        assert!(requests(&bench.emit.take()).is_empty(), "{message}");
    }
}

/// MOD-59 D5 (ported from the removed tab, MOD-118 M1 T5): a batch whose re-read failed has
/// landed all the same. The modal closes, the notice says it landed and that the tree is the
/// one held, and nothing more is read: no re-check of the batch, and no detail of a row the
/// tree does not hold yet.
#[tokio::test]
async fn a_mint_whose_reread_failed_lands_and_reads_nothing_more() {
    let (snapshot, bench) = bench().await;
    let mut view = bench.view(snapshot);
    mint(&bench, &mut view, "Twice is too many.");
    let before = view.snapshot.clone();
    bench.reply(
        &mut view,
        &StoreReply::RequirementWritten {
            snapshot: Err("store unreachable: gone".to_owned()),
            outcome: RequirementWrite::Minted {
                id: RequirementId::new(),
                key: "R-ENT-1.1".to_owned(),
                split: vec!["R-DRV-2".to_owned()],
            },
        },
    );
    assert!(!view.composing(), "the modal closed");
    assert!(
        matches!(&view.notice, Some(Notice::Error(text))
            if text.starts_with(
                "created R-ENT-1.1 \u{b7} split into R-DRV-2 \u{2014} the re-read failed"
            )
                && text.ends_with("store unreachable: gone")),
        "{:?}",
        view.notice
    );
    let sent = bench.emit.take();
    assert!(requests(&sent).is_empty(), "nothing is read: {sent:?}");
    assert_eq!(view.snapshot, before, "the held tree stays drawn");
    assert_eq!(view.unavailable, None, "a tree was held");
}
