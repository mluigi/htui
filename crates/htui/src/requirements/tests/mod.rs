//! Tests of `requirements`.
#![cfg(test)]

use super::{
    BLANK_AREA_TITLE, BLANK_BODY, CITATIONS_NAME, DECIDING_KEY_NEEDED, DETAIL_NAME,
    DRAFT_ACCEPT_NAME, DRAFT_REJECT_NAME, DRAFT_REVIEW_NAME, ItemCitations, READ_NAME,
    REQUEST_NAMES, Refines, RequirementDetail, RequirementDraft, RequirementText, RequirementWrite,
    RequirementsSnapshot, batch_answered_no_row, decision_citation_not_cited,
    decision_citation_stays, gate_after_read, is_citation_write, is_draft_decision,
    is_draft_request, is_tab_write, matches_filter, mint_refused, no_deciding_item,
    not_the_maintainer, part_out_of_reach_of_earlier, refines_a_later_element,
    requirement_of_another_project, serve, written,
};
use crate::store_worker::{self, StoreReply, StoreRequest};
use chrono::TimeDelta;
use htui_core::fixtures::{self, ids};
use htui_core::model::{
    AppUser, CitationKind, CoverageState, ItemId, NewRequirement, NewRequirementArea, Priority,
    ProjectId, RequirementAreaId, RequirementFilter, RequirementId, RequirementSpec,
    RequirementState, RequirementUpdate, Scope, UserId, WorkspaceProject,
};
use htui_core::store::{
    MemStore, ReadStore as _, StoreError, WriteStore as _, already_exists, invalid_area_code,
    requirement_batch_empty, requirement_child_area, requirement_coverage_state,
    requirement_refines_outside_reach, requirement_withdrawn,
};
use htui_store::{Backend, CacheStore, DATABASE_UNREACHABLE};

fn demo() -> Backend {
    Backend::memory(MemStore::demo())
}

/// The demo with a second user created a day before the fixture's, so `MemStore::this_user`
/// (the earliest row) is the stranger and `htui`'s spec owner, `ids::USER`, is not.
fn stranger_first() -> Backend {
    Backend::memory(stranger_store())
}

/// [`stranger_first`]'s store, for a test that proposes drafts before it wraps it.
fn stranger_store() -> MemStore {
    let mut data = fixtures::demo_data();
    let at = fixtures::demo_at(0, 0) - TimeDelta::days(1);
    data.users.push(AppUser {
        id: UserId::new(),
        name: "stranger".to_owned(),
        email: None,
        created_at: at,
        updated_at: at,
    });
    MemStore::from_demo(data)
}

/// The Platform workspace's scope: `htui` then `agy`, by `workspace_project.position`.
async fn platform_scope(backend: &Backend) -> Scope {
    let StoreReply::Workspaces(workspaces) =
        store_worker::serve(backend, &StoreRequest::Workspaces).await
    else {
        panic!("workspaces answered with the wrong variant")
    };
    let platform = workspaces
        .iter()
        .find(|w| w.slug == "platform")
        .expect("the demo fixture holds the `platform` workspace");
    Scope::from_workspace(platform)
}

async fn read(backend: &Backend, scope: &Scope) -> RequirementsSnapshot {
    match serve(backend, &StoreRequest::Requirements(scope.clone())).await {
        Ok(StoreReply::Requirements(snapshot)) => *snapshot,
        other => panic!("the read answered {other:?}"),
    }
}

async fn detail_of(backend: &Backend, id: RequirementId) -> RequirementDetail {
    match serve(backend, &StoreRequest::RequirementDetail(id)).await {
        Ok(StoreReply::RequirementDetail(detail)) => *detail,
        other => panic!("the detail read answered {other:?}"),
    }
}

async fn citations_of(backend: &Backend, item: ItemId) -> ItemCitations {
    match serve(backend, &StoreRequest::ItemRequirements(item)).await {
        Ok(StoreReply::ItemCitations(citations)) => *citations,
        other => panic!("the citation read answered {other:?}"),
    }
}

/// The `(requirement, kind, suspect)` of every citation, for compact assertions.
fn cited(citations: &ItemCitations) -> Vec<(RequirementId, CitationKind, bool)> {
    citations
        .citations
        .iter()
        .map(|row| (row.requirement.id, row.kind, row.suspect))
        .collect()
}

fn keys(snapshot: &RequirementsSnapshot, project: ProjectId) -> Vec<String> {
    snapshot
        .project(project)
        .expect("the project is in the snapshot")
        .requirements
        .iter()
        .map(|row| row.key.clone())
        .collect()
}

fn create_area(scope: &Scope, project: ProjectId, code: &str, title: &str) -> StoreRequest {
    StoreRequest::CreateRequirementArea {
        scope: scope.clone(),
        project,
        code: code.to_owned(),
        title: title.to_owned(),
    }
}

fn mint(scope: &Scope, project: ProjectId, area: RequirementAreaId, body: &str) -> StoreRequest {
    batch(scope, vec![draft(project, area, body, Refines::None)])
}

/// One [`RequirementDraft`] with the tests' rationale and priority.
fn draft(
    project: ProjectId,
    area: RequirementAreaId,
    body: &str,
    refines: Refines,
) -> RequirementDraft {
    RequirementDraft {
        project,
        area,
        body: RequirementText::new(body),
        rationale: RequirementText::new("Because."),
        priority: Priority::Must,
        refines,
    }
}

/// The batch mint of `drafts` (MOD-118 M3 D12).
fn batch(scope: &Scope, drafts: Vec<RequirementDraft>) -> StoreRequest {
    StoreRequest::MintRequirements {
        scope: scope.clone(),
        batch: drafts,
    }
}

/// [`mint`], nested under `parent` (MOD-118 M1 D12).
fn mint_under(
    scope: &Scope,
    project: ProjectId,
    area: RequirementAreaId,
    parent: RequirementId,
) -> StoreRequest {
    batch(
        scope,
        vec![draft(
            project,
            area,
            "A nested body.",
            Refines::Existing(parent),
        )],
    )
}

fn amend(scope: &Scope, id: RequirementId, expected: i32, deciding: &str) -> StoreRequest {
    StoreRequest::AmendRequirement {
        scope: scope.clone(),
        id,
        expected_version: expected,
        body: RequirementText::new("Every item has a stable, unique key of the form PREFIX-N."),
        rationale: RequirementText::new("Keys are what people type and search."),
        priority: Priority::Must,
        deciding: deciding.to_owned(),
    }
}

fn withdraw(scope: &Scope, id: RequirementId, expected: i32, deciding: &str) -> StoreRequest {
    StoreRequest::WithdrawRequirement {
        scope: scope.clone(),
        id,
        expected_version: expected,
        deciding: deciding.to_owned(),
    }
}

/// An agy area `API` and its `R-API-1`, written straight to the store so agy keeps no spec (the
/// schema allows areas without one); `withdrawn` also withdraws it, leaving it at version 2.
async fn agy_requirement(backend: &Backend, withdrawn: bool) -> RequirementId {
    let writer = backend.writer().expect("a memory store has a writer");
    let area = RequirementAreaId::new();
    writer
        .create_requirement_area(NewRequirementArea {
            id: area,
            project_id: ids::PROJECT_AGY,
            code: "API".to_owned(),
            title: "Interface".to_owned(),
            description: String::new(),
            position: 0,
        })
        .await
        .expect("an area needs no spec");
    let id = RequirementId::new();
    writer
        .mint_requirement(
            area,
            NewRequirement {
                id,
                body: "Body.".to_owned(),
                rationale: String::new(),
                priority: Priority::Must,
                created_by: ids::USER,
                box_id: None,
                refines_id: None,
            },
        )
        .await
        .expect("a mint needs no spec");
    if withdrawn {
        let update = writer
            .withdraw_requirement(id, 1, ids::AGY_FEAT_1, ids::USER, None)
            .await
            .expect("a withdraw needs no spec");
        assert!(
            matches!(update, RequirementUpdate::Updated(_)),
            "{update:?}"
        );
    }
    id
}

/// The demo with `agy`'s spec owned by a stranger created after the fixture's user, so this
/// user is still `ids::USER` and maintains `htui` and the scope row only.
async fn agy_maintained_by_a_stranger() -> Backend {
    maintained_by_a_stranger(ids::PROJECT_AGY).await
}

/// The demo with `project`'s spec owned by a stranger created after the fixture's user, so
/// this user is still `ids::USER`.
async fn maintained_by_a_stranger(project: ProjectId) -> Backend {
    let mut data = fixtures::demo_data();
    let at = data
        .users
        .iter()
        .map(|user| user.created_at)
        .max()
        .expect("the demo has a user")
        + TimeDelta::days(1);
    let stranger = UserId::new();
    data.users.push(AppUser {
        id: stranger,
        name: "stranger".to_owned(),
        email: None,
        created_at: at,
        updated_at: at,
    });
    data.requirement_specs.push(RequirementSpec {
        project_id: project,
        owner_id: stranger,
        preamble: String::new(),
        version: 1,
        updated_at: at,
    });
    let backend = Backend::memory(MemStore::from_demo(data));
    assert_eq!(backend.this_user().await.ok(), Some(ids::USER));
    backend
}

/// `vulkan-tutorials` gets an area, `GFX`: a project outside Platform.
async fn vulkan_area(backend: &Backend, scope: &Scope) -> RequirementAreaId {
    let Ok(StoreReply::RequirementWritten {
        outcome: RequirementWrite::Area { id, .. },
        ..
    }) = serve(
        backend,
        &create_area(scope, ids::PROJECT_VULKAN, "GFX", "Graphics"),
    )
    .await
    else {
        panic!("vulkan-tutorials gets an area")
    };
    id
}

/// MOD-118 M4 T5: the requirement drafts on the worker's side: the snapshot's draft rows, the
/// review's read, and the accept and the reject through the maintainer gate (D15).
mod drafts;

mod amend_withdraw;
mod claims;
mod detail_citations;
mod mint_batch;
mod request_guards;
mod snapshot;
