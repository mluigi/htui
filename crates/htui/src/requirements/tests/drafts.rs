//! The `drafts` module of `tests`.

#![cfg(test)]

use super::{amend as amend_request, keys, platform_scope, read, serve, stranger_store};
use crate::requirements::{
    DRAFT_ACCEPT_NAME, DRAFT_REJECT_NAME, DRAFT_REVIEW_NAME, not_the_maintainer, proposers_of,
};
use crate::store_worker::{self, StoreReply, StoreRequest};
use htui_core::fixtures::ids;
use htui_core::model::{
    DraftId, DraftStatus, NewRequirementDraft, NewRequirementDraftPart, NewRunStep, Priority,
    ProjectId, RequirementAreaId, RequirementDraftOp, RequirementDraftText, RunId, Scope, StepId,
    StepRole, StoredRequirementDraft,
};
use htui_core::store::mem::MemFault;
use htui_core::store::{
    DraftStore as _, MemStore, ReadStore as _, StepFence, StoreError, WriteStore as _,
    draft_decided, requirement_draft_stale, requirement_draft_texts,
};
use htui_store::{Backend, CacheStore};
use std::cell::RefCell;

/// A step of `RUN_4`, the open run of `htui`'s `FEAT-1`: what every draft here is proposed
/// by.
async fn step_of(store: &MemStore) -> StepId {
    store
        .create_step(NewRunStep {
            id: StepId::new(),
            run_id: ids::RUN_4,
            position: 0,
            attempt: 1,
            fanout_index: 0,
            phase_name: "prd".to_owned(),
            agent_id: Some(ids::AGENT_CLAUDE),
            model: Some("opus".to_owned()),
            role: StepRole::Step,
            parent_step_id: None,
            node_key: None,
        })
        .await
        .expect("the step lands")
        .id
}

fn new_draft(step: StepId, op: RequirementDraftOp, project: ProjectId) -> NewRequirementDraft {
    NewRequirementDraft {
        id: DraftId::new(),
        op,
        project_id: project,
        target_id: None,
        base_version: None,
        body: None,
        rationale: None,
        priority: None,
        why: "The agent explains.\nA second line.".to_owned(),
        parts: Vec::new(),
        step,
    }
}

fn part(area: RequirementAreaId, body: &str) -> NewRequirementDraftPart {
    NewRequirementDraftPart {
        area_id: area,
        body: body.to_owned(),
        rationale: "Because.".to_owned(),
        priority: Priority::Later,
    }
}

async fn propose(store: &MemStore, new: NewRequirementDraft) -> StoredRequirementDraft {
    store
        .propose_requirement_draft(StepFence::Unleased, new)
        .await
        .expect("the draft lands")
}

/// A split of `W-PLT-1` into `agy`'s `DRV` and `htui`'s `ENT`.
async fn split_of(store: &MemStore, step: StepId) -> StoredRequirementDraft {
    let mut new = new_draft(step, RequirementDraftOp::Split, ids::PROJECT_SCOPE_PLATFORM);
    new.target_id = Some(ids::REQ_PLT_1);
    new.parts = vec![
        part(ids::AREA_DRV, "The driver pauses a session."),
        part(ids::AREA_ENT, "An entity can be paused."),
    ];
    propose(store, new).await
}

/// A split with `agy`'s part alone.
async fn agy_split_of(store: &MemStore, step: StepId) -> StoredRequirementDraft {
    let mut new = new_draft(step, RequirementDraftOp::Split, ids::PROJECT_SCOPE_PLATFORM);
    new.target_id = Some(ids::REQ_PLT_1);
    new.parts = vec![part(ids::AREA_DRV, "The driver resumes a session.")];
    propose(store, new).await
}

/// An amend of `R-ENT-1` at the version it has now.
async fn amend_of(store: &MemStore, step: StepId) -> StoredRequirementDraft {
    let head = Backend::memory(store.clone())
        .requirement(ids::REQ_ENT_1)
        .await
        .expect("the read")
        .expect("the demo's R-ENT-1");
    let mut new = new_draft(step, RequirementDraftOp::Amend, ids::PROJECT_HTUI);
    new.target_id = Some(head.id);
    new.base_version = Some(head.version);
    new.body = Some("Every item has one key.".to_owned());
    propose(store, new).await
}

/// A withdraw of `R-STO-1` at the version it has now.
async fn withdraw_of(store: &MemStore, step: StepId) -> StoredRequirementDraft {
    let head = Backend::memory(store.clone())
        .requirement(ids::REQ_STO_1)
        .await
        .expect("the read")
        .expect("the demo's R-STO-1");
    let mut new = new_draft(step, RequirementDraftOp::Withdraw, ids::PROJECT_HTUI);
    new.target_id = Some(head.id);
    new.base_version = Some(head.version);
    propose(store, new).await
}

fn text(position: i16, body: &str) -> RequirementDraftText {
    RequirementDraftText {
        position,
        body: body.to_owned(),
        rationale: String::new(),
        priority: Priority::Must,
    }
}

fn accept(
    scope: &Scope,
    draft: &StoredRequirementDraft,
    texts: Vec<RequirementDraftText>,
) -> StoreRequest {
    StoreRequest::AcceptRequirementDraft {
        scope: scope.clone(),
        draft: draft.id,
        texts,
    }
}

fn reject(scope: &Scope, draft: &StoredRequirementDraft) -> StoreRequest {
    StoreRequest::RejectRequirementDraft {
        scope: scope.clone(),
        draft: draft.id,
    }
}

fn review(scope: &Scope, draft: &StoredRequirementDraft) -> StoreRequest {
    StoreRequest::RequirementDraftReview {
        scope: scope.clone(),
        draft: draft.id,
    }
}

async fn reviewed(
    backend: &Backend,
    scope: &Scope,
    draft: &StoredRequirementDraft,
) -> crate::requirements::RequirementDraftReview {
    match serve(backend, &review(scope, draft)).await {
        Ok(StoreReply::RequirementDraftReview(review)) => *review,
        other => panic!("the review answered {other:?}"),
    }
}

#[tokio::test]
async fn the_snapshot_holds_the_drafts_touching_its_projects() {
    let store = MemStore::demo();
    let step = step_of(&store).await;
    let split = split_of(&store, step).await;
    let amend = amend_of(&store, step).await;
    let mut agy_new = new_draft(step, RequirementDraftOp::New, ids::PROJECT_AGY);
    agy_new.parts = vec![part(ids::AREA_DRV, "A new driver rule.")];
    let agy_new = propose(&store, agy_new).await;
    let backend = Backend::memory(store);
    let scope = platform_scope(&backend).await;

    let snapshot = read(&backend, &scope).await;

    let numbers: Vec<i64> = snapshot.drafts.iter().map(|draft| draft.number).collect();
    assert_eq!(numbers, [split.number, amend.number, agy_new.number]);
    for draft in &snapshot.drafts {
        assert_eq!(
            snapshot.proposers.get(&draft.id).map(String::as_str),
            Some("htui:FEAT-1"),
            "{draft:?}"
        );
    }

    // `htui` alone: the split touches it through the scope row and its own part, the amend
    // through its project; `agy`'s own `new` touches neither.
    let htui = Scope {
        workspace_id: scope.workspace_id,
        project_ids: vec![ids::PROJECT_HTUI],
    };
    let narrow = read(&backend, &htui).await;
    let numbers: Vec<i64> = narrow.drafts.iter().map(|draft| draft.number).collect();
    assert_eq!(numbers, [split.number, amend.number]);
}

#[tokio::test]
async fn a_decided_draft_is_no_longer_in_the_snapshot() {
    let store = MemStore::demo();
    let step = step_of(&store).await;
    let kept = amend_of(&store, step).await;
    let decided = withdraw_of(&store, step).await;
    let backend = Backend::memory(store);
    let scope = platform_scope(&backend).await;
    serve(&backend, &reject(&scope, &decided))
        .await
        .expect("the reject lands");

    let snapshot = read(&backend, &scope).await;

    let numbers: Vec<i64> = snapshot.drafts.iter().map(|draft| draft.number).collect();
    assert_eq!(numbers, [kept.number]);
}

#[tokio::test]
async fn offline_the_snapshot_holds_no_drafts() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "requirements-no-drafts", 1)
        .await
        .expect("open a throwaway mirror");
    let backend = Backend::Offline { cache, since: None };
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    };

    let snapshot = read(&backend, &scope).await;

    assert!(!snapshot.writable);
    assert!(snapshot.drafts.is_empty() && snapshot.proposers.is_empty());
}

/// The proposer label is a cosmetic: a lookup that fails for any reason but an unreachable
/// store leaves that run's drafts without one, and one lookup serves a run's every draft.
#[tokio::test]
async fn a_failed_proposer_lookup_leaves_that_run_s_drafts_unlabelled() {
    let store = MemStore::demo();
    let step = step_of(&store).await;
    let labelled = amend_of(&store, step).await;
    let mut unlabelled = withdraw_of(&store, step).await;
    let elsewhere = RunId::new();
    unlabelled.run_id = elsewhere;
    let mut sibling = unlabelled.clone();
    sibling.id = DraftId::new();
    let drafts = [labelled.clone(), unlabelled.clone(), sibling.clone()];
    let asked = RefCell::new(Vec::new());

    let proposers = proposers_of(&drafts, |run| {
        asked.borrow_mut().push(run);
        std::future::ready(if run == elsewhere {
            Err(StoreError::Backend("the run read failed".to_owned()))
        } else {
            Ok(Some("htui:FEAT-1".to_owned()))
        })
    })
    .await
    .expect("a label that cannot be read does not fail the snapshot");

    assert_eq!(
        proposers.get(&labelled.id).map(String::as_str),
        Some("htui:FEAT-1")
    );
    assert_eq!(proposers.get(&unlabelled.id), None);
    assert_eq!(proposers.get(&sibling.id), None);
    assert_eq!(*asked.borrow(), [ids::RUN_4, elsewhere], "once per run");
}

/// A store that cannot be reached still takes the worker offline: the label read does not
/// swallow it, whether it is the lookup's or the store's own.
#[tokio::test]
async fn an_unreachable_proposer_lookup_still_propagates() {
    let store = MemStore::demo();
    let step = step_of(&store).await;
    let draft = amend_of(&store, step).await;
    let gone = StoreError::Unreachable("the socket is gone".to_owned());
    let reply = gone.clone();

    let asked = proposers_of(&[draft], |_| std::future::ready(Err(reply.clone()))).await;

    assert_eq!(asked.err(), Some(gone));

    let backend = Backend::memory(store.clone());
    let scope = platform_scope(&backend).await;
    store.set_fault(MemFault::Run, true);
    assert!(
        matches!(
            serve(&backend, &StoreRequest::Requirements(scope)).await,
            Err(StoreError::Unreachable(_))
        ),
        "the snapshot's own read of the run goes offline"
    );
}

#[tokio::test]
async fn the_review_names_the_target_s_head_and_marks_it_stale() {
    let store = MemStore::demo();
    let step = step_of(&store).await;
    let amend = amend_of(&store, step).await;
    let split = split_of(&store, step).await;
    let backend = Backend::memory(store);
    let scope = platform_scope(&backend).await;

    let review = reviewed(&backend, &scope, &amend).await;

    assert_eq!(review.draft, amend);
    assert_eq!(review.proposer, "htui:FEAT-1");
    assert_eq!(review.owner_slug, "htui");
    assert!(review.places.is_empty());
    assert_eq!(
        review
            .target
            .as_ref()
            .map(|row| (row.key.as_str(), row.version)),
        Some(("R-ENT-1", 2))
    );
    assert!(!review.stale);

    // A split names where each part is written, and its parent.
    let review_of_split = reviewed(&backend, &scope, &split).await;
    assert_eq!(review_of_split.owner_slug, "@platform");
    assert_eq!(
        review_of_split.places,
        [
            ("agy".to_owned(), "DRV".to_owned()),
            ("htui".to_owned(), "ENT".to_owned())
        ]
    );
    assert_eq!(
        review_of_split.target.as_ref().map(|row| row.key.as_str()),
        Some("W-PLT-1")
    );

    // The head moves on: the review says so and shows the head as it is now.
    serve(&backend, &amend_request(&scope, ids::REQ_ENT_1, 2, "ANA-2"))
        .await
        .expect("the amend lands");
    let moved = reviewed(&backend, &scope, &amend).await;
    assert!(moved.stale, "{moved:?}");
    assert_eq!(moved.target.as_ref().map(|row| row.version), Some(3));
    assert_eq!(moved.draft.base_version, Some(2), "the draft keeps its own");
}

#[tokio::test]
async fn accept_is_gated_on_every_kept_project() {
    let store = stranger_store();
    let step = step_of(&store).await;
    let split = split_of(&store, step).await;
    let backend = Backend::memory(store);
    let scope = platform_scope(&backend).await;
    let before = keys(&read(&backend, &scope).await, ids::PROJECT_AGY);

    // The texts are checked before the gate: a split keeps at least one part.
    assert_eq!(
        serve(&backend, &accept(&scope, &split, Vec::new()))
            .await
            .err(),
        Some(StoreError::Constraint(requirement_draft_texts(
            split.reference(),
            "a split draft takes a text for each part it keeps, at least one"
        )))
    );

    // `htui`'s spec is `ids::USER`'s: keeping its part is refused, and `agy`'s and the
    // scope row's unowned specs stay unclaimed: every spec is read before any is claimed.
    let both = vec![text(0, "Driver text."), text(1, "Entity text.")];
    assert_eq!(
        serve(&backend, &accept(&scope, &split, both)).await.err(),
        Some(StoreError::Constraint(not_the_maintainer("htui")))
    );
    for project in [ids::PROJECT_AGY, ids::PROJECT_SCOPE_PLATFORM] {
        assert_eq!(
            backend.requirement_spec(project).await.expect("the read"),
            None,
            "nothing claimed"
        );
    }
    let snapshot = read(&backend, &scope).await;
    assert_eq!(keys(&snapshot, ids::PROJECT_AGY), before, "nothing minted");
    assert_eq!(snapshot.drafts.len(), 1, "the draft is still pending");

    // Dropping `htui`'s part leaves only `agy`'s, which the stranger may claim.
    let reply = serve(
        &backend,
        &accept(&scope, &split, vec![text(0, "Driver text.")]),
    )
    .await
    .expect("agy's part alone passes");
    let StoreReply::RequirementDraftDecided { accepted, .. } = reply else {
        panic!("the accept answered {reply:?}")
    };
    assert_eq!(accepted.as_deref(), Some(&["R-DRV-2".to_owned()][..]));
    let me = backend.this_user().await.expect("this user");
    let spec = backend
        .requirement_spec(ids::PROJECT_AGY)
        .await
        .expect("the read")
        .expect("the accept claimed agy's spec");
    assert_eq!(spec.owner_id, me);
}

#[tokio::test]
async fn reject_is_gated_on_every_part_project() {
    let store = stranger_store();
    let step = step_of(&store).await;
    let split = split_of(&store, step).await;
    let agy_only = agy_split_of(&store, step).await;
    let backend = Backend::memory(store);
    let scope = platform_scope(&backend).await;

    // OQ3: a reject takes the accept's check over every part, kept or not.
    assert_eq!(
        serve(&backend, &reject(&scope, &split)).await.err(),
        Some(StoreError::Constraint(not_the_maintainer("htui")))
    );
    assert_eq!(
        backend
            .requirement_spec(ids::PROJECT_AGY)
            .await
            .expect("the read"),
        None,
        "nothing claimed"
    );
    assert_eq!(read(&backend, &scope).await.drafts.len(), 2);

    let reply = serve(&backend, &reject(&scope, &agy_only))
        .await
        .expect("agy's draft is the stranger's to reject");
    let StoreReply::RequirementDraftDecided {
        draft, accepted, ..
    } = reply
    else {
        panic!("the reject answered {reply:?}")
    };
    assert_eq!((draft, accepted), (agy_only.reference(), None));
}

#[tokio::test]
async fn accept_answers_the_keys_and_re_reads() {
    let store = MemStore::demo();
    let step = step_of(&store).await;
    let split = split_of(&store, step).await;
    let amend = amend_of(&store, step).await;
    let withdraw = withdraw_of(&store, step).await;
    let backend = Backend::memory(store);
    let scope = platform_scope(&backend).await;

    // A split mints the kept parts in position order, in one write.
    let reply = serve(
        &backend,
        &accept(
            &scope,
            &split,
            vec![text(0, "Driver text."), text(1, "Entity text.")],
        ),
    )
    .await
    .expect("the split lands");
    let StoreReply::RequirementDraftDecided {
        draft,
        accepted,
        snapshot,
    } = reply
    else {
        panic!("the accept answered {reply:?}")
    };
    assert_eq!(draft, split.reference());
    assert_eq!(
        accepted,
        Some(vec!["R-DRV-2".to_owned(), "R-ENT-3".to_owned()])
    );
    let snapshot = snapshot.expect("the re-read");
    assert!(snapshot.is_for(&scope));
    assert!(keys(&snapshot, ids::PROJECT_AGY).contains(&"R-DRV-2".to_owned()));
    assert!(keys(&snapshot, ids::PROJECT_HTUI).contains(&"R-ENT-3".to_owned()));
    let numbers: Vec<i64> = snapshot.drafts.iter().map(|row| row.number).collect();
    assert_eq!(
        numbers,
        [amend.number, withdraw.number],
        "the split is decided"
    );

    // An amend answers the key it revised, and the re-read holds the person's text.
    let reply = serve(
        &backend,
        &accept(&scope, &amend, vec![text(0, "Every item has one key.")]),
    )
    .await
    .expect("the amend lands");
    let StoreReply::RequirementDraftDecided {
        accepted, snapshot, ..
    } = reply
    else {
        panic!("the accept answered {reply:?}")
    };
    assert_eq!(accepted, Some(vec!["R-ENT-1".to_owned()]));
    let head = snapshot
        .expect("the re-read")
        .requirement(ids::REQ_ENT_1)
        .cloned()
        .expect("R-ENT-1");
    assert_eq!(
        (head.version, head.body.as_str()),
        (3, "Every item has one key.")
    );

    // A withdraw takes no text.
    let reply = serve(&backend, &accept(&scope, &withdraw, Vec::new()))
        .await
        .expect("the withdraw lands");
    let StoreReply::RequirementDraftDecided {
        accepted, snapshot, ..
    } = reply
    else {
        panic!("the accept answered {reply:?}")
    };
    assert_eq!(accepted, Some(vec!["R-STO-1".to_owned()]));
    let withdrawn = snapshot
        .expect("the re-read")
        .requirement(ids::REQ_STO_1)
        .map(|row| row.state);
    assert_eq!(
        withdrawn,
        Some(htui_core::model::RequirementState::Withdrawn)
    );
}

#[tokio::test]
async fn a_stale_accept_is_refused_in_the_store_s_words_and_writes_nothing() {
    let store = MemStore::demo();
    let step = step_of(&store).await;
    let amend = amend_of(&store, step).await;
    let backend = Backend::memory(store);
    let scope = platform_scope(&backend).await;
    serve(&backend, &amend_request(&scope, ids::REQ_ENT_1, 2, "ANA-2"))
        .await
        .expect("the head moves to version 3");

    let refused = serve(
        &backend,
        &accept(&scope, &amend, vec![text(0, "Every item has one key.")]),
    )
    .await
    .err();

    assert_eq!(
        refused,
        Some(StoreError::Constraint(requirement_draft_stale(
            amend.reference(),
            "R-ENT-1",
            2,
            3
        )))
    );
    let StoreReply::Failed { request, message } = store_worker::serve(
        &backend,
        &accept(&scope, &amend, vec![text(0, "Every item has one key.")]),
    )
    .await
    else {
        panic!("the worker answers Failed")
    };
    assert_eq!(request, DRAFT_ACCEPT_NAME);
    assert!(message.contains("is at version 3"), "{message}");
    let snapshot = read(&backend, &scope).await;
    assert_eq!(snapshot.drafts.len(), 1, "the draft stays pending");
    assert_eq!(
        snapshot.requirement(ids::REQ_ENT_1).map(|row| row.version),
        Some(3),
        "no revision written"
    );
}

#[tokio::test]
async fn reject_answers_decided() {
    let store = MemStore::demo();
    let step = step_of(&store).await;
    let amend = amend_of(&store, step).await;
    let backend = Backend::memory(store);
    let scope = platform_scope(&backend).await;

    let reply = serve(&backend, &reject(&scope, &amend))
        .await
        .expect("the reject lands");
    let StoreReply::RequirementDraftDecided {
        draft,
        accepted,
        snapshot,
    } = reply
    else {
        panic!("the reject answered {reply:?}")
    };
    assert_eq!((draft, accepted), (amend.reference(), None));
    assert!(snapshot.expect("the re-read").drafts.is_empty());

    // Decided is decided, for either decision and for the review.
    let decided = StoreError::Constraint(draft_decided(amend.reference(), DraftStatus::Rejected));
    for request in [
        reject(&scope, &amend),
        accept(&scope, &amend, vec![text(0, "Text.")]),
        review(&scope, &amend),
    ] {
        assert_eq!(
            serve(&backend, &request).await.err(),
            Some(decided.clone()),
            "{}",
            request.name()
        );
    }
    let unknown = DraftId::new();
    for request in [
        StoreRequest::RejectRequirementDraft {
            scope: scope.clone(),
            draft: unknown,
        },
        StoreRequest::RequirementDraftReview {
            scope: scope.clone(),
            draft: unknown,
        },
    ] {
        assert_eq!(
            serve(&backend, &request).await.err(),
            Some(StoreError::NotFound {
                entity: "requirement_draft",
                id: unknown.to_string(),
            }),
            "{}",
            request.name()
        );
    }
    assert_eq!(
        [DRAFT_REVIEW_NAME, DRAFT_ACCEPT_NAME, DRAFT_REJECT_NAME],
        [
            "requirement_draft_review",
            "accept_requirement_draft",
            "reject_requirement_draft"
        ]
    );
}

/// The three requests are refused offline before anything is read, like every write.
#[tokio::test]
async fn offline_every_draft_request_is_refused() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "requirements-draft-offline", 1)
        .await
        .expect("open a throwaway mirror");
    let backend = Backend::Offline { cache, since: None };
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI],
    };
    let draft = DraftId::new();
    for request in [
        StoreRequest::RequirementDraftReview {
            scope: scope.clone(),
            draft,
        },
        StoreRequest::AcceptRequirementDraft {
            scope: scope.clone(),
            draft,
            texts: Vec::new(),
        },
        StoreRequest::RejectRequirementDraft { scope, draft },
    ] {
        assert_eq!(
            serve(&backend, &request).await.err(),
            Some(StoreError::Unreachable(
                htui_store::DATABASE_UNREACHABLE.to_owned()
            )),
            "{}",
            request.name()
        );
    }
}
