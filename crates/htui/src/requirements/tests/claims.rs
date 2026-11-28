//! The `claims` topic of `tests`.
#![cfg(test)]

use super::*;

/// Blueprint F-9 on a project with areas but no spec: a duplicate area code, an amend or
/// withdraw of a requirement withdrawn at the version it names, a blank body and an unknown
/// deciding key are all refused before the gate could claim the spec.
#[tokio::test]
async fn a_refusal_the_worker_can_see_coming_claims_no_spec() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let id = agy_requirement(&backend, true).await;

    let duplicate = serve(
        &backend,
        &create_area(&scope, ids::PROJECT_AGY, " API ", "Again"),
    )
    .await;
    assert_eq!(
        duplicate.err(),
        Some(StoreError::Constraint(already_exists(
            "requirement_area.code",
            "API"
        )))
    );

    let withdrawn = Some(StoreError::Constraint(requirement_withdrawn("R-API-1")));
    let amended = serve(&backend, &amend(&scope, id, 2, "FEAT-1")).await;
    assert_eq!(amended.err(), withdrawn, "amend at the head");
    let withdrawn_again = serve(&backend, &withdraw(&scope, id, 2, "FEAT-1")).await;
    assert_eq!(withdrawn_again.err(), withdrawn, "withdraw at the head");

    let mut blank = amend(&scope, id, 1, "FEAT-1");
    if let StoreRequest::AmendRequirement { body, .. } = &mut blank {
        *body = RequirementText::new("  ");
    }
    assert_eq!(
        serve(&backend, &blank).await.err(),
        Some(StoreError::Constraint(BLANK_BODY.to_owned()))
    );
    let unknown = Some(StoreError::Constraint(no_deciding_item("FEAT-99", "agy")));
    let amended = serve(&backend, &amend(&scope, id, 1, "FEAT-99")).await;
    assert_eq!(amended.err(), unknown, "amend by an unknown key");
    let withdrawn_by = serve(&backend, &withdraw(&scope, id, 1, "FEAT-99")).await;
    assert_eq!(withdrawn_by.err(), unknown, "withdraw by an unknown key");

    assert_eq!(
        read(&backend, &scope)
            .await
            .project(ids::PROJECT_AGY)
            .expect("agy")
            .spec,
        None,
        "a refused write claims nothing"
    );
}

/// Plan P5's race: the gate read no spec, and another session's claim landed before this one.
/// The `Stale` claim hands the decision to the winner's owner.
#[tokio::test]
async fn a_claim_that_lost_the_race_leaves_the_decision_to_the_winner() {
    let backend = stranger_first();
    let stranger = backend
        .this_user()
        .await
        .expect("the stranger is this user");
    let writer = backend.writer().expect("a memory store has a writer");
    let spec = backend
        .requirement_spec(ids::PROJECT_HTUI)
        .await
        .expect("a memory read");
    assert_eq!(spec.as_ref().map(|spec| spec.owner_id), Some(ids::USER));

    // `None`: the read that htui's existing spec has since made stale.
    let lost = gate_after_read(&backend, &writer, ids::PROJECT_HTUI, stranger, None).await;
    assert_eq!(
        lost.err(),
        Some(StoreError::Constraint(not_the_maintainer("htui"))),
        "the winner is not the stranger"
    );
    gate_after_read(&backend, &writer, ids::PROJECT_HTUI, ids::USER, None)
        .await
        .expect("the winner's owner passes");

    assert_eq!(
        backend
            .requirement_spec(ids::PROJECT_HTUI)
            .await
            .expect("a memory read"),
        spec,
        "a stale claim writes nothing"
    );
}

/// Blueprint F-10: a store with no row for this user reads rather than failing, and such a user
/// maintains a project with no spec and no other.
#[tokio::test]
async fn a_user_the_store_does_not_know_maintains_only_a_project_with_no_spec() {
    let mut data = fixtures::demo_data();
    data.users.clear();
    let backend = Backend::memory(MemStore::from_demo(data));
    assert!(backend.this_user().await.is_err(), "no user row");
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    };

    let snapshot = read(&backend, &scope).await;

    let htui = snapshot.project(ids::PROJECT_HTUI).expect("htui");
    assert!(htui.spec.is_some(), "htui has a spec");
    assert!(!htui.maintainer, "and nobody unknown owns it");
    assert!(
        snapshot.project(ids::PROJECT_AGY).expect("agy").maintainer,
        "a project with no spec is anyone's"
    );
}

/// Plan P6 searches the requirement's project, whatever scope the request carries: a form sent
/// after a scope switch still finds its deciding item.
#[tokio::test]
async fn the_deciding_item_is_found_outside_the_request_scope() {
    let backend = demo();
    let agy_only = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_AGY],
    };

    let reply = serve(&backend, &amend(&agy_only, ids::REQ_ENT_1, 2, "ANA-2")).await;

    let Ok(StoreReply::RequirementWritten {
        snapshot: Ok(after),
        ..
    }) = reply
    else {
        panic!("the amend applies, got {reply:?}")
    };
    assert!(after.is_for(&agy_only), "the answer is the request's scope");
    let revisions = detail_of(&backend, ids::REQ_ENT_1)
        .await
        .revisions
        .expect("a memory store keeps revisions");
    assert_eq!(
        revisions.last().map(|row| row.deciding_key.as_deref()),
        Some(Some("ANA-2"))
    );
}

/// `StoreRequest` derives `Debug`; a body and a rationale are user prose, so a request prints
/// their lengths only.
#[test]
fn requirement_text_debug_prints_lengths_not_text() {
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI],
    };
    let request = StoreRequest::MintRequirements {
        scope,
        batch: vec![RequirementDraft {
            project: ids::PROJECT_HTUI,
            area: ids::AREA_ENT,
            body: RequirementText::new("secret body"),
            rationale: RequirementText::new("private why"),
            priority: Priority::Later,
            refines: Refines::None,
        }],
    };

    let shown = format!("{request:?}");

    assert!(!shown.contains("secret"), "{shown}");
    assert!(!shown.contains("private"), "{shown}");
    assert!(shown.contains("len: 11"), "{shown}");
    assert!(
        shown.contains("Later"),
        "the priority is not prose: {shown}"
    );
}
