//! The `amend_withdraw` topic of `tests`.
#![cfg(test)]

use super::*;

#[tokio::test]
async fn amend_at_the_head_records_the_deciding_item() {
    let backend = demo();
    let scope = platform_scope(&backend).await;

    let reply = serve(&backend, &amend(&scope, ids::REQ_ENT_1, 2, " ana-2 ")).await;

    let Ok(StoreReply::RequirementWritten {
        snapshot: Ok(after),
        outcome,
    }) = reply
    else {
        panic!("an applied amend answers `RequirementWritten`, got {reply:?}")
    };
    assert_eq!(
        outcome,
        RequirementWrite::Amended {
            id: ids::REQ_ENT_1,
            key: "R-ENT-1".to_owned(),
            version: 3,
        },
        "the new head (MOD-59 D2)"
    );
    let head = after.requirement(ids::REQ_ENT_1).expect("R-ENT-1");
    assert_eq!(head.version, 3);
    assert_eq!(
        head.body,
        "Every item has a stable, unique key of the form PREFIX-N."
    );
    let detail = detail_of(&backend, ids::REQ_ENT_1).await;
    let revisions = detail.revisions.expect("a memory store keeps revisions");
    let v3 = revisions.last().expect("the new revision");
    assert_eq!(v3.revision.version, 3);
    assert_eq!(v3.revision.reason, "amended");
    assert_eq!(v3.revision.author_id, ids::USER);
    assert_eq!(
        v3.revision.box_id,
        Some(ids::BOX),
        "the worker fills the box"
    );
    assert_eq!(v3.deciding_key.as_deref(), Some("ANA-2"));
    assert_eq!(
        cited(&citations_of(&backend, ids::HTUI_ANA_1).await),
        [(ids::REQ_ENT_1, CitationKind::Addresses, true)],
        "ANA-1's v1 citation is still suspect"
    );
}

#[tokio::test]
async fn amend_at_a_stale_version_answers_requirements_stale_and_writes_nothing() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let before = read(&backend, &scope).await;

    let reply = serve(&backend, &amend(&scope, ids::REQ_ENT_1, 1, "ANA-2")).await;

    let Ok(StoreReply::RequirementsStale(fresh)) = reply else {
        panic!("a spent version answers `RequirementsStale`, got {reply:?}")
    };
    assert_eq!(
        *fresh, before,
        "the stale reply is the store as it is, unchanged"
    );
    assert_eq!(
        fresh.requirement(ids::REQ_ENT_1).expect("R-ENT-1").version,
        2
    );
}

#[tokio::test]
async fn an_unknown_or_partial_deciding_key_is_refused_before_any_write() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let before = read(&backend, &scope).await;

    for (typed, refusal) in [
        ("FEAT-99", no_deciding_item("FEAT-99", "htui")),
        ("ana", no_deciding_item("ANA", "htui")),
        ("  ", DECIDING_KEY_NEEDED.to_owned()),
    ] {
        let amended = serve(&backend, &amend(&scope, ids::REQ_ENT_1, 2, typed)).await;
        assert_eq!(
            amended.err(),
            Some(StoreError::Constraint(refusal.clone())),
            "amend by {typed:?}"
        );
        let withdrawn = serve(&backend, &withdraw(&scope, ids::REQ_STO_1, 1, typed)).await;
        assert_eq!(
            withdrawn.err(),
            Some(StoreError::Constraint(refusal)),
            "withdraw by {typed:?}"
        );
    }

    assert_eq!(read(&backend, &scope).await, before, "nothing is written");
}

#[tokio::test]
async fn withdraw_marks_the_requirement_withdrawn_and_cites_the_deciding_item() {
    let backend = demo();
    let scope = platform_scope(&backend).await;

    let reply = serve(&backend, &withdraw(&scope, ids::REQ_STO_1, 1, "ANA-2")).await;

    let Ok(StoreReply::RequirementWritten {
        snapshot: Ok(after),
        outcome,
    }) = reply
    else {
        panic!("an applied withdraw answers `RequirementWritten`, got {reply:?}")
    };
    assert_eq!(
        outcome,
        RequirementWrite::Withdrawn {
            id: ids::REQ_STO_1,
            key: "R-STO-1".to_owned(),
        },
        "MOD-59 D2"
    );
    let row = after.requirement(ids::REQ_STO_1).expect("still listed");
    assert_eq!(row.state, RequirementState::Withdrawn);
    assert_eq!(row.version, 2);
    assert!(
        cited(&citations_of(&backend, ids::HTUI_ANA_2).await).contains(&(
            ids::REQ_STO_1,
            CitationKind::Withdraws,
            false
        )),
        "the deciding item cites the withdraw"
    );

    let again = serve(&backend, &withdraw(&scope, ids::REQ_STO_1, 1, "ANA-2")).await;
    assert!(
        matches!(again, Ok(StoreReply::RequirementsStale(_))),
        "a second withdraw at the old version is stale: {again:?}"
    );
}

/// MOD-59 D5: a re-read that fails after a tab write applied still answers
/// `RequirementWritten`, the failure rendered as `Failed` would render it. `MemStore` cannot
/// fail a read inside one `serve`, so the mapping is pinned here.
#[test]
fn a_reread_that_fails_after_a_tab_write_still_answers_requirement_written() {
    let outcome = RequirementWrite::Minted {
        id: ids::REQ_ENT_2,
        key: "R-ENT-2".to_owned(),
        split: Vec::new(),
    };

    let reply = written(
        Err(StoreError::Unreachable("gone".to_owned())),
        outcome.clone(),
    );

    match reply {
        StoreReply::RequirementWritten {
            snapshot: Err(message),
            outcome: landed,
        } => {
            assert_eq!(message, "store unreachable: gone");
            assert_eq!(landed, outcome);
        }
        other => panic!("a landed write answers `RequirementWritten`, not {other:?}"),
    }
}
