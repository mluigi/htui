//! Reach reads, text match and worker reads; MOD-135 M1 close-out law; subgraph node refusals.

use super::*;

/// A [`crate::model::ReachProject`] for the workspace read cases.
pub(super) fn reach_project(id: ProjectId, slug: &str) -> crate::model::ReachProject {
    crate::model::ReachProject {
        id,
        slug: slug.to_owned(),
    }
}

/// `WorkerStore::read_reach`, or a panic naming the case.
pub(super) async fn reach_of<S: crate::store::WorkerStore>(
    case: &str,
    store: &S,
    home: ProjectId,
    workspace: Option<WorkspaceId>,
) -> crate::model::ReadReach {
    crate::store::WorkerStore::read_reach(store, home, workspace)
        .await
        .expect(case)
}

/// `WorkerStore::item_text_matches`, sorted, or a panic naming the case.
pub(super) async fn text_matches_of<S: crate::store::WorkerStore>(
    case: &str,
    store: &S,
    projects: &[ProjectId],
    needle: &str,
) -> Vec<ItemId> {
    let mut ids = crate::store::WorkerStore::item_text_matches(store, projects, needle)
        .await
        .expect(case);
    ids.sort_unstable();
    ids
}

/// The id of the item `key` of `project` in the Platform scope, or a panic naming the case.
pub(super) async fn platform_item_id<S: WriteStore>(
    case: &str,
    store: &S,
    project: ProjectId,
    key: &str,
) -> ItemId {
    ReadStore::items(store, &platform_scope(), &ItemFilter::default())
        .await
        .expect(case)
        .into_iter()
        .find(|item| item.project_id == project && item.key == key)
        .unwrap_or_else(|| panic!("{case}: the fixture has no {key} in {project}"))
        .id
}

/// MOD-112 M1 D2: a recorded workspace spans its scope row and members after `home`, even when
/// `home` is not one of its members.
pub(super) async fn read_reach_of_a_recorded_workspace_is_its_scope_row_and_members<S>(store: &S)
where
    S: WriteStore + crate::store::WorkerStore,
{
    const CASE: &str = "read_reach_of_a_recorded_workspace_is_its_scope_row_and_members";
    assert_eq!(
        reach_of(
            CASE,
            store,
            ids::PROJECT_HTUI,
            Some(ids::WORKSPACE_PLATFORM)
        )
        .await,
        crate::model::ReadReach {
            home: ids::PROJECT_HTUI,
            workspaces: vec![ids::WORKSPACE_PLATFORM],
            projects: vec![
                reach_project(ids::PROJECT_HTUI, "htui"),
                reach_project(ids::PROJECT_SCOPE_PLATFORM, "@platform"),
                reach_project(ids::PROJECT_AGY, "agy"),
            ],
        },
        "{CASE}: home first, then the scope row, then the members by position, each once"
    );
    assert_eq!(
        reach_of(
            CASE,
            store,
            ids::PROJECT_HTUI,
            Some(ids::WORKSPACE_GRAPHICS)
        )
        .await,
        crate::model::ReadReach {
            home: ids::PROJECT_HTUI,
            workspaces: vec![ids::WORKSPACE_GRAPHICS],
            projects: vec![
                reach_project(ids::PROJECT_HTUI, "htui"),
                reach_project(ids::PROJECT_SCOPE_GRAPHICS, "@graphics"),
                reach_project(ids::PROJECT_VULKAN, "vulkan-tutorials"),
            ],
        },
        "{CASE}: the recorded workspace wins even when home is not its member"
    );
}

/// MOD-112 M1 D2: no workspace spans every workspace of `home`, in id order: its
/// `workspace_project` rows, or a scope row's own workspace.
pub(super) async fn read_reach_without_a_workspace_spans_every_workspace_of_the_project<S>(
    store: &S,
) where
    S: WriteStore + crate::store::WorkerStore,
{
    const CASE: &str = "read_reach_without_a_workspace_spans_every_workspace_of_the_project";
    store
        .upsert_workspace_project(&WorkspaceProject {
            workspace_id: ids::WORKSPACE_PLATFORM,
            project_id: ids::PROJECT_VULKAN,
            position: 2,
        })
        .await
        .expect(CASE);
    assert_eq!(
        reach_of(CASE, store, ids::PROJECT_VULKAN, None).await,
        crate::model::ReadReach {
            home: ids::PROJECT_VULKAN,
            workspaces: vec![ids::WORKSPACE_PLATFORM, ids::WORKSPACE_GRAPHICS],
            projects: vec![
                reach_project(ids::PROJECT_VULKAN, "vulkan-tutorials"),
                reach_project(ids::PROJECT_SCOPE_PLATFORM, "@platform"),
                reach_project(ids::PROJECT_HTUI, "htui"),
                reach_project(ids::PROJECT_AGY, "agy"),
                reach_project(ids::PROJECT_SCOPE_GRAPHICS, "@graphics"),
            ],
        },
        "{CASE}: both workspaces in id order, home listed once"
    );
    assert_eq!(
        reach_of(CASE, store, ids::PROJECT_SCOPE_GRAPHICS, None).await,
        crate::model::ReadReach {
            home: ids::PROJECT_SCOPE_GRAPHICS,
            workspaces: vec![ids::WORKSPACE_GRAPHICS],
            projects: vec![
                reach_project(ids::PROJECT_SCOPE_GRAPHICS, "@graphics"),
                reach_project(ids::PROJECT_VULKAN, "vulkan-tutorials"),
            ],
        },
        "{CASE}: a scope row spans its own workspace"
    );
}

/// MOD-112 M1 D2: a project in no workspace and an unknown workspace both narrow the reach to
/// `home`; an unknown `home` is `NotFound`.
pub(super) async fn read_reach_narrows_to_home_for_no_or_an_unknown_workspace<S>(store: &S)
where
    S: WriteStore + crate::store::WorkerStore,
{
    const CASE: &str = "read_reach_narrows_to_home_for_no_or_an_unknown_workspace";
    store
        .remove_workspace_project(ids::WORKSPACE_GRAPHICS, ids::PROJECT_VULKAN)
        .await
        .expect(CASE);
    assert_eq!(
        reach_of(CASE, store, ids::PROJECT_VULKAN, None).await,
        crate::model::ReadReach {
            home: ids::PROJECT_VULKAN,
            workspaces: Vec::new(),
            projects: vec![reach_project(ids::PROJECT_VULKAN, "vulkan-tutorials")],
        },
        "{CASE}: a project in no workspace reaches itself alone"
    );
    assert_eq!(
        reach_of(
            CASE,
            store,
            ids::PROJECT_VULKAN,
            Some(ids::WORKSPACE_GRAPHICS)
        )
        .await,
        crate::model::ReadReach {
            home: ids::PROJECT_VULKAN,
            workspaces: vec![ids::WORKSPACE_GRAPHICS],
            projects: vec![
                reach_project(ids::PROJECT_VULKAN, "vulkan-tutorials"),
                reach_project(ids::PROJECT_SCOPE_GRAPHICS, "@graphics"),
            ],
        },
        "{CASE}: a recorded workspace still spans its scope row after its last member left"
    );
    assert_eq!(
        reach_of(CASE, store, ids::PROJECT_HTUI, Some(WorkspaceId::new())).await,
        crate::model::ReadReach {
            home: ids::PROJECT_HTUI,
            workspaces: Vec::new(),
            projects: vec![reach_project(ids::PROJECT_HTUI, "htui")],
        },
        "{CASE}: an unknown workspace narrows the reach to home, never widens it"
    );
    let unknown = crate::store::WorkerStore::read_reach(store, ProjectId::new(), None).await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "project",
                ..
            })
        ),
        "{CASE}: an unknown home is NotFound, got {unknown:?}"
    );
}

/// MOD-112 M1 D4: the text read matches key, title and body as a literal, case-insensitive
/// substring, inside the projects asked only.
pub(super) async fn item_text_matches_finds_key_title_and_body_case_insensitively<S>(store: &S)
where
    S: WriteStore + crate::store::WorkerStore,
{
    const CASE: &str = "item_text_matches_finds_key_title_and_body_case_insensitively";
    let mut new = new_item(ids::PROJECT_AGY, ids::KIND_AGY_FEAT, "body-only match");
    new.body = "Watch the Zebra-Crossing first.".to_owned();
    let minted = store.mint_item(new).await.expect(CASE).id;
    let platform = [ids::PROJECT_HTUI, ids::PROJECT_AGY];
    assert_eq!(
        text_matches_of(CASE, store, &platform, "zebra-crossing").await,
        vec![minted],
        "{CASE}: a body alone matches, in any case"
    );

    let htui_feat = platform_item_id(CASE, store, ids::PROJECT_HTUI, "FEAT-1").await;
    let agy_feat = platform_item_id(CASE, store, ids::PROJECT_AGY, "FEAT-1").await;
    let by_key = text_matches_of(CASE, store, &platform, "feat-1").await;
    assert!(
        by_key.contains(&htui_feat) && by_key.contains(&agy_feat),
        "{CASE}: `feat-1` matches both FEAT-1 keys, got {by_key:?}"
    );

    let pg_store = platform_item_id(CASE, store, ids::PROJECT_HTUI, "FEAT-3").await;
    let title = ReadStore::item(store, pg_store)
        .await
        .expect(CASE)
        .expect(CASE)
        .title;
    let by_title = text_matches_of(CASE, store, &platform, &title.to_uppercase()).await;
    assert!(
        by_title.contains(&pg_store),
        "{CASE}: a title in another case matches, got {by_title:?}"
    );

    let htui_only = text_matches_of(CASE, store, &[ids::PROJECT_HTUI], "feat-1").await;
    assert!(
        htui_only.contains(&htui_feat) && !htui_only.contains(&agy_feat),
        "{CASE}: projects [htui] never answers agy's items, got {htui_only:?}"
    );
    assert!(
        text_matches_of(CASE, store, &[ids::PROJECT_HTUI], "zebra-crossing")
            .await
            .is_empty(),
        "{CASE}: nor agy's body match"
    );
}

/// MOD-112 M1 D4: `%` and `_` are plain characters; an empty needle matches every item of the
/// projects, and no projects match nothing. A needle holding a NUL (Postgres fails it as a
/// parameter, `22021`) matches nothing on both stores, as `item_by_key` answers it.
pub(super) async fn item_text_matches_takes_percent_and_underscore_literally<S>(store: &S)
where
    S: WriteStore + crate::store::WorkerStore,
{
    const CASE: &str = "item_text_matches_takes_percent_and_underscore_literally";
    let mut sale = new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "sale");
    sale.body = "50%_off".to_owned();
    let sale = store.mint_item(sale).await.expect(CASE).id;
    let mut plain = new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "plain");
    plain.body = "500 off".to_owned();
    let plain = store.mint_item(plain).await.expect(CASE).id;
    let platform = [ids::PROJECT_HTUI, ids::PROJECT_AGY];

    assert_eq!(
        text_matches_of(CASE, store, &platform, "%_").await,
        vec![sale],
        "{CASE}: `%_` is two plain characters, not a pattern"
    );
    assert_eq!(
        text_matches_of(CASE, store, &platform, "0%").await,
        vec![sale],
        "{CASE}: `0%` matches only a literal `0%`"
    );

    let mut every: Vec<ItemId> = ReadStore::items(store, &platform_scope(), &ItemFilter::default())
        .await
        .expect(CASE)
        .into_iter()
        .map(|item| item.id)
        .collect();
    every.sort_unstable();
    assert!(every.contains(&plain), "{CASE}: the mint is listed");
    assert_eq!(
        text_matches_of(CASE, store, &platform, "").await,
        every,
        "{CASE}: an empty needle matches every item of the projects"
    );
    assert!(
        text_matches_of(CASE, store, &[], "").await.is_empty(),
        "{CASE}: no projects match nothing"
    );
    for needle in ["50%\0", "\0"] {
        assert!(
            text_matches_of(CASE, store, &platform, needle)
                .await
                .is_empty(),
            "{CASE}: {needle:?} holds a NUL no text holds: no match, no store failure"
        );
    }
}

/// MOD-112 M1 D3: `WorkerStore::items` is `ReadStore::items`, with and without a status filter.
pub(super) async fn worker_items_answers_what_read_store_items_answers<S>(store: &S)
where
    S: WriteStore + crate::store::WorkerStore,
{
    const CASE: &str = "worker_items_answers_what_read_store_items_answers";
    let scope = platform_scope();
    for filter in [
        ItemFilter::default(),
        ItemFilter {
            statuses: Some(vec![Status::Open]),
            ..ItemFilter::default()
        },
        ItemFilter {
            statuses: Some(vec![Status::Closed, Status::Blocked]),
            ..ItemFilter::default()
        },
    ] {
        let read = ReadStore::items(store, &scope, &filter).await.expect(CASE);
        let worker = crate::store::WorkerStore::items(store, &scope, &filter)
            .await
            .expect(CASE);
        assert!(
            filter.statuses.is_some() || !read.is_empty(),
            "{CASE}: the unfiltered Platform scope has items"
        );
        assert_eq!(worker, read, "{CASE}: {filter:?}");
    }
}

/// MOD-112 M2 D2: `WorkerStore`'s five requirement and owner-document reads are the
/// [`ReadStore`] reads of the same name.
pub(super) async fn worker_requirement_and_owner_document_reads_answer_what_read_store_answers<S>(
    store: &S,
) where
    S: WriteStore + crate::store::WorkerStore,
{
    const CASE: &str = "worker_requirement_and_owner_document_reads_answer_what_read_store_answers";
    for (filter, keys) in [
        (
            RequirementFilter::default(),
            vec!["R-ENT-1", "R-ENT-2", "R-STO-1"],
        ),
        (
            RequirementFilter {
                text: Some("postgres".to_owned()),
                ..RequirementFilter::default()
            },
            vec!["R-STO-1"],
        ),
    ] {
        let read = ReadStore::requirements(store, ids::PROJECT_HTUI, &filter)
            .await
            .expect(CASE);
        let worker = crate::store::WorkerStore::requirements(store, ids::PROJECT_HTUI, &filter)
            .await
            .expect(CASE);
        assert_eq!(
            read.iter().map(|r| r.key.as_str()).collect::<Vec<_>>(),
            keys,
            "{CASE}: the demo's requirements under {filter:?}"
        );
        assert_eq!(worker, read, "{CASE}: {filter:?}");
    }

    let read = ReadStore::requirement(store, ids::REQ_ENT_1)
        .await
        .expect(CASE);
    assert!(read.is_some(), "{CASE}: R-ENT-1 is seeded");
    assert_eq!(
        crate::store::WorkerStore::requirement(store, ids::REQ_ENT_1)
            .await
            .expect(CASE),
        read,
        "{CASE}: requirement"
    );

    let read = ReadStore::requirement_coverage(store, ids::REQ_ENT_1)
        .await
        .expect(CASE);
    assert_eq!(
        read.iter().map(|row| row.kind).collect::<Vec<_>>(),
        [CitationKind::Addresses, CitationKind::Amends],
        "{CASE}: R-ENT-1's demo citations"
    );
    assert_eq!(
        crate::store::WorkerStore::requirement_coverage(store, ids::REQ_ENT_1)
            .await
            .expect(CASE),
        read,
        "{CASE}: requirement_coverage"
    );

    let read = ReadStore::requirement_refinements(store, ids::REQ_ENT_1)
        .await
        .expect(CASE);
    assert!(read.is_empty(), "{CASE}: R-ENT-1 has no refinements");
    assert_eq!(
        crate::store::WorkerStore::requirement_refinements(store, ids::REQ_ENT_1)
            .await
            .expect(CASE),
        read,
        "{CASE}: requirement_refinements"
    );
    // MOD-112 M2 R1 L-8: the forward checked on a non-empty answer too.
    let child = store
        .mint_requirement(ids::AREA_ENT, refining("Split one.", Some(ids::REQ_ENT_1)))
        .await
        .expect(CASE);
    let read = ReadStore::requirement_refinements(store, ids::REQ_ENT_1)
        .await
        .expect(CASE);
    assert_eq!(read, vec![child], "{CASE}: R-ENT-1's one refinement");
    assert_eq!(
        crate::store::WorkerStore::requirement_refinements(store, ids::REQ_ENT_1)
            .await
            .expect(CASE),
        read,
        "{CASE}: requirement_refinements of a refined requirement"
    );

    store
        .write_owner_document(new_owner_document(ids::PROJECT_SCOPE_PLATFORM, "goals"))
        .await
        .expect(CASE);
    let read = ReadStore::owner_documents(store, ids::PROJECT_SCOPE_PLATFORM)
        .await
        .expect(CASE);
    assert_eq!(read.len(), 1, "{CASE}: the scope row's one goals document");
    assert_eq!(
        crate::store::WorkerStore::owner_documents(store, ids::PROJECT_SCOPE_PLATFORM)
            .await
            .expect(CASE),
        read,
        "{CASE}: owner_documents"
    );
}

// ---- MOD-135 M1: the close-out law and the `close-out` waiting row (S1-S8) -----------------
//
// An item waits for its close-out when it is `open`, its latest graph run is `done`, it has no
// live graph run and every record of that run is settled (S1); `done` and `concluded` close only
// over landed work (S4); the checklist reads what a person reviews (S5, S6); and the accepted
// close-out re-stamps the citations it re-confirmed in the same write (S8).

/// MOD-135: whether the item holds a `summary` document.
pub(super) async fn has_summary<S: ReadStore>(case: &str, store: &S, item: ItemId) -> bool {
    store
        .documents(item)
        .await
        .expect(case)
        .iter()
        .any(|head| head.kind == "summary")
}

/// MOD-135 S2: the close-out `run` should carry: its `queued_at`, and the latest of its
/// `updated_at` and its records' `updated_at`, as the store holds them now.
pub(super) async fn expected_close_out<S: WriteStore>(
    case: &str,
    store: &S,
    run: RunId,
) -> CloseOutWaiting {
    let row = run_row(case, store, run).await;
    let since = store
        .integrations(run)
        .await
        .expect(case)
        .iter()
        .map(|record| record.updated_at)
        .fold(row.updated_at, DateTime::max);
    CloseOutWaiting {
        run,
        run_queued_at: row.queued_at,
        since,
    }
}

/// MOD-135 S1, S2: the `close-out` row's law over fresh items of `htui`. A `local` done run and a
/// landed one carry their close-out; a pending or refused record, a block and a queued rework do
/// not. Another workspace's scope sees none of them, and each checklist's `waiting` agrees.
pub(super) async fn close_out_waits_for_a_finished_settled_item<S: WriteStore>(store: &S) {
    const CASE: &str = "close_out_waits_for_a_finished_settled_item";
    let owner = Uuid::now_v7();
    let repo = integration_repo(CASE, store, "close-out-row").await;
    let push = [(&repo, IntegrateMode::Push)];
    let changed = [repo.id];

    let local = minted(CASE, store, "local done").await;
    let local_run = integrated_run(
        CASE,
        store,
        local,
        &[],
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    let landed = minted(CASE, store, "landed").await;
    let landed_run = integrated_run(
        CASE,
        store,
        landed,
        &push,
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    settle_landing(CASE, store, landed_run, repo.id, owner, &landing_landed()).await;
    let pending = minted(CASE, store, "pending").await;
    integrated_run(
        CASE,
        store,
        pending,
        &push,
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    let refused = minted(CASE, store, "refused").await;
    let refused_run = integrated_run(
        CASE,
        store,
        refused,
        &push,
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    settle_landing(
        CASE,
        store,
        refused_run,
        repo.id,
        owner,
        &landing_refusal("main"),
    )
    .await;
    let blocked = minted(CASE, store, "blocked").await;
    integrated_run(
        CASE,
        store,
        blocked,
        &[],
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    assert!(
        store
            .transition(blocked, Status::Open, Status::Blocked)
            .await
            .expect(CASE),
        "{CASE}: open -> blocked"
    );
    let reworked = minted(CASE, store, "reworked").await;
    integrated_run(
        CASE,
        store,
        reworked,
        &[],
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    store
        .create_run(new_run(ids::PROJECT_HTUI, reworked, Vec::new()))
        .await
        .expect(CASE);

    let candidates = store
        .waiting_candidates(&platform_scope())
        .await
        .expect(CASE);
    let close_out_of = |item: ItemId| {
        candidates
            .iter()
            .find(|row| row.item.id == item)
            .and_then(|row| row.close_out)
    };
    assert_eq!(
        close_out_of(local),
        Some(expected_close_out(CASE, store, local_run).await),
        "{CASE}: a `local` done run (no records) waits for its close-out"
    );
    let expected = expected_close_out(CASE, store, landed_run).await;
    assert_eq!(
        close_out_of(landed),
        Some(expected),
        "{CASE}: a landed run waits for its close-out, since its latest move"
    );
    assert!(
        expected.since >= run_row(CASE, store, landed_run).await.updated_at,
        "{CASE}: `since` is never before the run's own move"
    );
    for (item, why) in [
        (pending, "a pending record is not settled"),
        (refused, "a refused record keeps the `landing` row"),
        (blocked, "a blocked item waits for its unblock"),
        (reworked, "a queued rework is a live graph run"),
    ] {
        assert_eq!(close_out_of(item), None, "{CASE}: {why}");
    }
    let refused_row = candidates
        .iter()
        .find(|row| row.item.id == refused)
        .unwrap_or_else(|| panic!("{CASE}: the refused item is a candidate"));
    assert_eq!(
        refused_row
            .refused
            .iter()
            .map(|row| (row.run, row.repo))
            .collect::<Vec<_>>(),
        [(refused_run, repo.id)],
        "{CASE}: and keeps its refused list"
    );
    assert!(
        candidates.iter().any(|row| row.item.id == blocked),
        "{CASE}: the blocked item is a candidate for its block"
    );

    let graphics = Scope {
        workspace_id: ids::WORKSPACE_GRAPHICS,
        project_ids: vec![ids::PROJECT_VULKAN],
    };
    let mine = [local, landed, pending, refused, blocked, reworked];
    assert!(
        !store
            .waiting_candidates(&graphics)
            .await
            .expect(CASE)
            .iter()
            .any(|row| mine.contains(&row.item.id)),
        "{CASE}: another workspace's scope sees none of them"
    );
    for item in mine {
        assert_eq!(
            store.close_out_checklist(item).await.expect(CASE).waiting,
            close_out_of(item).is_some(),
            "{CASE}: the checklist's `waiting` of {item} agrees with the row"
        );
    }
}

/// MOD-135 S4: `done` and `concluded` close only over landed work. Over a pending or a refused
/// record either one is refused naming the records, and nothing is written; `withdrawn` closes
/// over the refusal, and once the record lands `done` closes. The law runs before the link rule.
pub(super) async fn close_out_refuses_done_over_unlanded_work<S: WriteStore>(store: &S) {
    const CASE: &str = "close_out_refuses_done_over_unlanded_work";
    let owner = Uuid::now_v7();
    let repo = integration_repo(CASE, store, "close-out-law").await;
    let push = [(&repo, IntegrateMode::Push)];
    let changed = [repo.id];

    let pending = minted(CASE, store, "pending").await;
    let pending_run = integrated_run(
        CASE,
        store,
        pending,
        &push,
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    let refused = minted(CASE, store, "refused").await;
    let refused_run = integrated_run(
        CASE,
        store,
        refused,
        &push,
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    settle_landing(
        CASE,
        store,
        refused_run,
        repo.id,
        owner,
        &landing_refusal("main"),
    )
    .await;

    for (item, run, state) in [
        (pending, pending_run, IntegrationState::Pending),
        (refused, refused_run, IntegrationState::Refused),
    ] {
        for resolution in [Resolution::Done, Resolution::Concluded] {
            let outcome = store
                .close_out(
                    item,
                    resolution,
                    None,
                    new_document(item, "summary", None),
                    &[],
                )
                .await;
            let StoreError::Constraint(sentence) = outcome.expect_err(&format!(
                "{CASE}: `{resolution}` over a {state} record is refused"
            )) else {
                panic!("{CASE}: the landed-work law is Constraint")
            };
            assert_eq!(
                sentence,
                close_out_needs_landed_work(item, resolution, run, &[(repo.id, state)]),
                "{CASE}: `{resolution}` over a {state} record"
            );
            assert_eq!(
                item_row(CASE, store, item).await.status,
                Status::Open,
                "{CASE}: the refusal left the item open"
            );
            assert!(
                !has_summary(CASE, store, item).await,
                "{CASE}: and wrote no summary"
            );
        }
    }

    // Law before link: a name on `done` over unlanded work answers the law, not the link rule.
    let named = store
        .close_out(
            pending,
            Resolution::Done,
            Some(ids::HTUI_ANA_2),
            new_document(pending, "summary", None),
            &[],
        )
        .await;
    assert!(
        matches!(&named, Err(StoreError::Constraint(sentence))
        if *sentence == close_out_needs_landed_work(
            pending,
            Resolution::Done,
            pending_run,
            &[(repo.id, IntegrationState::Pending)],
        )),
        "{CASE}: the landed-work law runs before the link rule, got {named:?}"
    );

    store
        .close_out(
            refused,
            Resolution::Withdrawn,
            None,
            new_document(refused, "summary", None),
            &[],
        )
        .await
        .expect(CASE);
    let closed = item_row(CASE, store, refused).await;
    assert_eq!(
        (closed.status, closed.resolution),
        (Status::Closed, Some(Resolution::Withdrawn)),
        "{CASE}: `withdrawn` needs no landed work"
    );

    settle_landing(CASE, store, pending_run, repo.id, owner, &landing_landed()).await;
    store
        .close_out(
            pending,
            Resolution::Done,
            None,
            new_document(pending, "summary", None),
            &[],
        )
        .await
        .expect(CASE);
    let closed = item_row(CASE, store, pending).await;
    assert_eq!(
        (closed.status, closed.resolution),
        (Status::Closed, Some(Resolution::Done)),
        "{CASE}: once the record lands, `done` closes"
    );
    assert!(
        has_summary(CASE, store, pending).await,
        "{CASE}: with its summary"
    );
}

/// MOD-135: a fresh `htui` requirement in area `ENT`, cited by `item` as `addresses` and then
/// amended to v2 by `amender`, so the citation is suspect.
pub(super) async fn suspect_citation<S: WriteStore>(
    case: &str,
    store: &S,
    item: ItemId,
    amender: ItemId,
    body: &str,
) -> RequirementId {
    let requirement = store
        .mint_requirement(ids::AREA_ENT, new_requirement(body))
        .await
        .expect(case)
        .id;
    store
        .cite(item, requirement, CitationKind::Addresses, None)
        .await
        .expect(case);
    requirement_updated(
        case,
        store
            .amend_requirement(requirement, 1, body_patch("amended"), amender)
            .await
            .expect(case),
    );
    requirement
}

/// MOD-135 S5, S6: the checklist reads every run's records with their repo names in run then
/// repo-name order, the suspect citations alone, and the open children of live `parent` links.
pub(super) async fn close_out_checklist_reads_records_citations_and_children<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "close_out_checklist_reads_records_citations_and_children";
    let owner = Uuid::now_v7();
    let web = integration_repo(CASE, store, "web-checklist").await;
    let api = integration_repo(CASE, store, "api-checklist").await;
    let both = [(&web, IntegrateMode::Push), (&api, IntegrateMode::Push)];
    let changed = [web.id, api.id];

    let item = minted(CASE, store, "checklist").await;
    let amender = minted(CASE, store, "amender").await;
    let first = integrated_run(
        CASE,
        store,
        item,
        &both,
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    settle_landing(CASE, store, first, web.id, owner, &landing_refusal("main")).await;
    let second = integrated_run(
        CASE,
        store,
        item,
        &both,
        &changed,
        &[],
        owner,
        RunStatus::Done,
    )
    .await;
    for repo in changed {
        settle_landing(CASE, store, second, repo, owner, &landing_landed()).await;
    }

    let suspect = suspect_citation(CASE, store, item, amender, "Suspect.").await;
    let fresh = store
        .mint_requirement(ids::AREA_ENT, new_requirement("Fresh."))
        .await
        .expect(CASE)
        .id;
    store
        .cite(item, fresh, CitationKind::Addresses, None)
        .await
        .expect(CASE);

    let mut children = Vec::new();
    for title in ["open child", "closed child", "withdrawn child"] {
        let child = minted(CASE, store, title).await;
        let (run, step) = agent_step(CASE, store, ids::PROJECT_HTUI, child, None).await;
        propose_unleased(store, child, LinkKind::Parent, item, step)
            .await
            .expect(CASE);
        children.push((child, run, step));
    }
    let [
        (open_child, _, _),
        (closed_child, closed_run, _),
        (gone_child, _, gone_step),
    ] = children[..]
    else {
        unreachable!("{CASE}: three children")
    };
    store
        .finish_run(closed_run, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(CASE);
    store
        .close_out(
            closed_child,
            Resolution::Withdrawn,
            None,
            new_document(closed_child, "summary", None),
            &[],
        )
        .await
        .expect(CASE);
    withdraw_unleased(CASE, store, gone_child, LinkKind::Parent, item, gone_step).await;

    let list = store.close_out_checklist(item).await.expect(CASE);
    let (first_at, second_at) = (
        run_row(CASE, store, first).await.queued_at,
        run_row(CASE, store, second).await.queued_at,
    );
    let mut expected: Vec<(RunId, String, IntegrationState)> = vec![
        (first, api.name.clone(), IntegrationState::Pending),
        (first, web.name.clone(), IntegrationState::Refused),
        (second, api.name.clone(), IntegrationState::Landed),
        (second, web.name.clone(), IntegrationState::Landed),
    ];
    if (second_at, second) < (first_at, first) {
        expected.rotate_left(2);
    }
    assert_eq!(
        list.records
            .iter()
            .map(|row| (row.record.run_id, row.repo_name.clone(), row.record.state))
            .collect::<Vec<_>>(),
        expected,
        "{CASE}: every run's records, by run then repo name"
    );
    assert!(
        list.records.iter().all(|row| row.run_queued_at
            == if row.record.run_id == first {
                first_at
            } else {
                second_at
            }),
        "{CASE}: each record carries its run's `queued_at`"
    );
    assert_eq!(
        list.latest_run,
        Some(second),
        "{CASE}: the latest graph run"
    );
    assert!(
        list.finished && list.landed && list.waiting,
        "{CASE}: the latest run landed, so the item waits for its close-out"
    );
    assert_eq!(
        list.suspect,
        vec![citation(CASE, store, suspect, CitationKind::Addresses, 1).await],
        "{CASE}: the suspect citation alone"
    );
    assert_eq!(
        list.open_children
            .iter()
            .map(|child| (child.item, child.status))
            .collect::<Vec<_>>(),
        [(open_child, Status::Open)],
        "{CASE}: only the open child of a live `parent` link"
    );
    assert!(list.has_open_children(), "{CASE}: an open child");

    let unknown = store.close_out_checklist(ItemId::new()).await;
    assert!(
        matches!(unknown, Err(StoreError::NotFound { entity: "item", .. })),
        "{CASE}: an unknown item is NotFound, got {unknown:?}"
    );
}

/// MOD-135: an open item of `htui` over a `local` done run, with two suspect citations, and its
/// checklist. Answers `(item, [requirement; 2])`.
pub(super) async fn finished_with_two_suspects<S: WriteStore>(
    case: &str,
    store: &S,
) -> (ItemId, [RequirementId; 2]) {
    let item = minted(case, store, "accepted").await;
    let amender = minted(case, store, "amender").await;
    integrated_run(
        case,
        store,
        item,
        &[],
        &[],
        &[],
        Uuid::now_v7(),
        RunStatus::Done,
    )
    .await;
    let one = suspect_citation(case, store, item, amender, "One.").await;
    let two = suspect_citation(case, store, item, amender, "Two.").await;
    (item, [one, two])
}

/// MOD-135: `(requirement, stamp)` of each of the item's live citations, in the store's order.
pub(super) async fn stamps_of<S: ReadStore>(
    case: &str,
    store: &S,
    item: ItemId,
) -> Vec<(RequirementId, i32)> {
    store
        .item_requirements(item)
        .await
        .expect(case)
        .iter()
        .map(|row| (row.requirement.id, row.requirement_version))
        .collect()
}

/// MOD-135 S8: accepting one of two suspect citations at the version the checklist showed
/// closes the item, writes the summary and re-stamps that citation alone.
pub(super) async fn close_out_accepted_reconfirms_in_the_same_transaction<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "close_out_accepted_reconfirms_in_the_same_transaction";
    let (item, [one, two]) = finished_with_two_suspects(CASE, store).await;
    let list = store.close_out_checklist(item).await.expect(CASE);
    let seen = list
        .suspect
        .iter()
        .find(|row| row.requirement.id == one)
        .unwrap_or_else(|| panic!("{CASE}: the checklist shows the suspect citation"));
    assert_eq!(list.suspect.len(), 2, "{CASE}: both citations are suspect");
    let accept = CloseOutAccept {
        resolution: list.proposed,
        names: None,
        reconfirm: vec![AcceptedReconfirm {
            requirement: one,
            kind: seen.kind,
            version: seen.requirement.version,
        }],
    };
    assert_eq!(accept.resolution, Resolution::Done, "{CASE}: proposed");

    store
        .close_out_accepted(item, &accept, new_document(item, "summary", None), &[])
        .await
        .expect(CASE);

    let closed = item_row(CASE, store, item).await;
    assert_eq!(
        (closed.status, closed.resolution),
        (Status::Closed, Some(Resolution::Done)),
        "{CASE}: the item is closed"
    );
    assert!(
        has_summary(CASE, store, item).await,
        "{CASE}: the summary is written"
    );
    let citations = store.item_requirements(item).await.expect(CASE);
    let suspect_of = |requirement: RequirementId| {
        citations
            .iter()
            .find(|row| row.requirement.id == requirement)
            .map(|row| row.suspect)
    };
    assert_eq!(
        suspect_of(one),
        Some(false),
        "{CASE}: the accepted citation is no longer suspect"
    );
    assert_eq!(
        suspect_of(two),
        Some(true),
        "{CASE}: the other one stays suspect"
    );
}

/// MOD-135 S8: each refusal of the accepted close-out leaves the item open, every stamp as it
/// was and no summary: a stale version, an unknown citation, an `addresses` citation of a
/// withdrawn requirement, and a later guard (a commit row naming an unknown step).
pub(super) async fn close_out_accepted_refusals_write_nothing<S: WriteStore>(store: &S) {
    const CASE: &str = "close_out_accepted_refusals_write_nothing";
    let (item, [one, two]) = finished_with_two_suspects(CASE, store).await;
    let withdrawn_by = minted(CASE, store, "withdrawer").await;
    requirement_updated(
        CASE,
        store
            .withdraw_requirement(two, 2, withdrawn_by, ids::USER, Some(ids::BOX))
            .await
            .expect(CASE),
    );
    let one_row = requirement_row(CASE, store, one).await;
    let two_row = requirement_row(CASE, store, two).await;
    let stamps = stamps_of(CASE, store, item).await;
    let accepted = |requirement: RequirementId, kind: CitationKind, version: i32| CloseOutAccept {
        resolution: Resolution::Done,
        names: None,
        reconfirm: vec![AcceptedReconfirm {
            requirement,
            kind,
            version,
        }],
    };
    let good = accepted(one, CitationKind::Addresses, one_row.version);
    let repo = integration_repo(CASE, store, "accepted-commits").await;
    let unknown_step = [RunStepCommit {
        run_step_id: StepId::new(),
        repo_id: repo.id,
        before_hash: "0000000000000000000000000000000000000000".to_owned(),
        after_hash: None,
    }];

    let cases: [(CloseOutAccept, &[RunStepCommit], &str); 4] = [
        (
            accepted(one, CitationKind::Addresses, one_row.version - 1),
            &[],
            "a stale version",
        ),
        (
            accepted(one, CitationKind::Reserves, one_row.version),
            &[],
            "an unknown citation",
        ),
        (
            accepted(two, CitationKind::Addresses, two_row.version),
            &[],
            "a withdrawn requirement",
        ),
        (good, &unknown_step, "a later guard"),
    ];
    for (accept, commits, why) in cases {
        let outcome = store
            .close_out_accepted(item, &accept, new_document(item, "summary", None), commits)
            .await;
        match why {
            "a stale version" => assert!(
                matches!(&outcome, Err(StoreError::Constraint(sentence))
                if *sentence == reconfirm_saw_another_version(
                    &one_row.key,
                    CitationKind::Addresses,
                    one_row.version - 1,
                    one_row.version,
                )),
                "{CASE}: {why}, got {outcome:?}"
            ),
            "an unknown citation" => assert!(
                is_missing_citation(&outcome, item, one, CitationKind::Reserves),
                "{CASE}: {why}, got {outcome:?}"
            ),
            "a withdrawn requirement" => assert!(
                matches!(&outcome, Err(StoreError::Constraint(sentence))
                if *sentence == withdrawn_requirement_cited(
                    &two_row.key,
                    CitationKind::Addresses,
                )),
                "{CASE}: {why}, got {outcome:?}"
            ),
            _ => assert!(
                matches!(
                    &outcome,
                    Err(StoreError::NotFound {
                        entity: "run_step",
                        ..
                    })
                ),
                "{CASE}: {why}, got {outcome:?}"
            ),
        }
        assert_eq!(
            item_row(CASE, store, item).await.status,
            Status::Open,
            "{CASE}: {why} leaves the item open"
        );
        assert_eq!(
            stamps_of(CASE, store, item).await,
            stamps,
            "{CASE}: {why} re-stamps nothing"
        );
        assert!(
            !has_summary(CASE, store, item).await,
            "{CASE}: {why} writes no summary"
        );
    }
}

/// MOD-135 S1, S2, S5, S6 over the fixture: `htui` `ANA-1` (`RUN_3`) and `agy` `ANA-1`
/// (`RUN_7`) are open over a `done` run with no records, so they alone carry a close-out; the
/// checklists of `ANA-1`, of `FEAT-1` (a live rework run) and of the closed `FIX-1`.
pub(super) async fn close_out_rows_and_checklists_of_the_fixture<S: ReadStore>(store: &S) {
    const CASE: &str = "close_out_rows_and_checklists_of_the_fixture";
    let runs = crate::fixtures::demo_data().runs;
    let fixture_run = |id: RunId| {
        runs.iter()
            .find(|run| run.id == id)
            .unwrap_or_else(|| panic!("{CASE}: run {id} is a fixture row"))
    };
    let (run_3, run_7) = (fixture_run(ids::RUN_3), fixture_run(ids::RUN_7));
    assert_eq!(
        (run_3.updated_at, run_7.updated_at),
        (
            crate::fixtures::demo_at(1, 17),
            crate::fixtures::demo_at(1, 21)
        ),
        "{CASE}: fixture precondition"
    );

    let close_outs: Vec<(ItemId, CloseOutWaiting)> = store
        .waiting_candidates(&platform_scope())
        .await
        .expect(CASE)
        .iter()
        .filter_map(|row| row.close_out.map(|close_out| (row.item.id, close_out)))
        .collect();
    assert_eq!(
        close_outs,
        [
            (
                ids::HTUI_ANA_1,
                CloseOutWaiting {
                    run: ids::RUN_3,
                    run_queued_at: run_3.queued_at,
                    since: crate::fixtures::demo_at(1, 17),
                },
            ),
            (
                ids::AGY_ANA_1,
                CloseOutWaiting {
                    run: ids::RUN_7,
                    run_queued_at: run_7.queued_at,
                    since: crate::fixtures::demo_at(1, 21),
                },
            ),
        ],
        "{CASE}: the two open items over a `done` run, and no other"
    );

    let list = store
        .close_out_checklist(ids::HTUI_ANA_1)
        .await
        .expect(CASE);
    assert!(
        list.waiting && list.finished && list.landed,
        "{CASE}: ANA-1 is finished, landed (no records) and waiting"
    );
    assert_eq!(
        (list.latest_run, list.live_run),
        (Some(ids::RUN_3), None),
        "{CASE}: ANA-1's latest run"
    );
    assert_eq!(list.records, Vec::new(), "{CASE}: RUN_3 wrote no records");
    assert_eq!(
        list.suspect,
        vec![fixture_citation(ids::REQ_ENT_1, CitationKind::Addresses, 1)],
        "{CASE}: the fixture's suspect citation"
    );
    assert_eq!(list.open_children, Vec::new(), "{CASE}: no children");
    let kind = run_3
        .graph_snapshot
        .as_ref()
        .and_then(GraphSnapshot::last_output_kind)
        .unwrap_or_default();
    assert_eq!(
        list.proposed,
        Resolution::default_for(Status::Open, Some(&kind)),
        "{CASE}: the proposal reads RUN_3's last phase"
    );
    assert_eq!(
        list.closable,
        Resolution::ALL,
        "{CASE}: everything closes ANA-1"
    );

    let feat = store
        .close_out_checklist(ids::HTUI_FEAT_1)
        .await
        .expect(CASE);
    assert_eq!(
        feat.live_run,
        Some(ids::RUN_4),
        "{CASE}: FEAT-1's rework run"
    );
    assert!(
        feat.closable.is_empty() && !feat.waiting,
        "{CASE}: nothing closes FEAT-1 over its live run"
    );
    let fix = store
        .close_out_checklist(ids::HTUI_FIX_1)
        .await
        .expect(CASE);
    assert_eq!(fix.status, Status::Closed, "{CASE}: FIX-1 is closed");
    assert!(fix.closable.is_empty(), "{CASE}: nothing closes it again");
}

/// MOD-143 S6: a subgraph node's two columns round-trip through `replace_graph` on a kept node (the
/// in-place `UPDATE`) and on a new one (the shared insert), read back by `graph_body`; a kept node
/// then clears both.
pub(super) async fn replace_graph_stores_a_subgraph_node<S: WriteStore>(store: &S) {
    const CASE: &str = "replace_graph_stores_a_subgraph_node";
    let (child, _) = scratch_graph(CASE, store, "sg-store-child", &["implement"]).await;
    let (graph, phases) =
        scratch_graph(CASE, store, "sg-store-parent", &["plan", "children"]).await;
    let mut body = body_now(CASE, store, graph).await;
    body.nodes[1].phase.subgraph_graph_id = Some(child);
    body.nodes[1].phase.subgraph_source = Some(crate::model::SubgraphSource::Children);
    let mut planned = new_phase(graph, 2, "planned");
    planned.subgraph_graph_id = Some(child);
    planned.subgraph_source = Some(crate::model::SubgraphSource::Planner);
    let planned_id = planned.id;
    body.nodes.push(bare_node(planned));
    body.edges = vec![
        graph_edge(graph, phases[0].id, phases[1].id, EdgeKind::Next),
        graph_edge(graph, phases[1].id, planned_id, EdgeKind::Next),
    ];
    let answer = applied(
        CASE,
        store
            .replace_graph(graph, body.graph.revision, body.clone())
            .await
            .expect(CASE),
    );
    for (got, want) in answer.nodes.iter().zip(&body.nodes) {
        let want = StepGraphPhase {
            updated_at: got.phase.updated_at,
            ..want.phase.clone()
        };
        assert_eq!(
            got.phase, want,
            "{CASE}: `{}` round-trips its subgraph columns",
            want.name
        );
    }
    assert_eq!(
        body_now(CASE, store, graph).await,
        answer,
        "{CASE}: graph_body reads the same"
    );

    let mut cleared = answer.clone();
    cleared.nodes[1].phase.subgraph_graph_id = None;
    cleared.nodes[1].phase.subgraph_source = None;
    let stored = applied(
        CASE,
        store
            .replace_graph(graph, answer.graph.revision, cleared)
            .await
            .expect(CASE),
    );
    assert_eq!(
        (
            stored.nodes[1].phase.subgraph_graph_id,
            stored.nodes[1].phase.subgraph_source
        ),
        (None, None),
        "{CASE}: a kept node clears both columns"
    );
    assert_eq!(
        stored.nodes[2].phase.subgraph_source,
        Some(crate::model::SubgraphSource::Planner),
        "{CASE}: `planner` is stored (MOD-140 runs it)"
    );

    // `CONSTRAINT fk_step_graph_phase_subgraph` is NO ACTION: a project delete that takes both
    // graphs passes.
    store.delete_project(ids::PROJECT_HTUI).await.expect(CASE);
    for gone in [graph, child] {
        assert!(
            store.graph_body(gone).await.expect(CASE).is_none(),
            "{CASE}: graph {gone} went with its project"
        );
    }
}

/// MOD-143 S6: `replace_graph` refuses a bad subgraph node, each in the one sentence both stores
/// give, and writes nothing: half set, split `compete`, a palette node, its own graph, an unknown
/// graph, an override graph, and a graph the parent's scope cannot reach (a workspace graph naming
/// another workspace's, a project graph naming another project's).
pub(super) async fn replace_graph_refuses_a_bad_subgraph_node<S: WriteStore>(store: &S) {
    const CASE: &str = "replace_graph_refuses_a_bad_subgraph_node";
    let (child, _) = scratch_graph(CASE, store, "sg-bad-child", &["implement"]).await;
    let (graph, _) = scratch_graph(CASE, store, "sg-bad-parent", &["plan", "children"]).await;
    let before = body_now(CASE, store, graph).await;
    let refused = |edit: &dyn Fn(&mut StepGraphPhase)| {
        let mut body = before.clone();
        edit(&mut body.nodes[1].phase);
        body
    };
    let whole = |phase: &mut StepGraphPhase| {
        phase.subgraph_graph_id = Some(child);
        phase.subgraph_source = Some(crate::model::SubgraphSource::Children);
    };

    let half = refused(&|phase| phase.subgraph_graph_id = Some(child));
    constraint_exactly(
        CASE,
        store
            .replace_graph(graph, before.graph.revision, half)
            .await,
        &subgraph_half_set("children"),
        "a graph and no source",
    );
    let half = refused(&|phase| {
        phase.subgraph_source = Some(crate::model::SubgraphSource::Children);
    });
    constraint_exactly(
        CASE,
        store
            .replace_graph(graph, before.graph.revision, half)
            .await,
        &subgraph_half_set("children"),
        "a source and no graph",
    );
    let compete = refused(&|phase| {
        whole(phase);
        phase.split = Split::Compete;
        phase.fan_out = 2;
    });
    constraint_exactly(
        CASE,
        store
            .replace_graph(graph, before.graph.revision, compete)
            .await,
        &subgraph_with_split("children", Split::Compete),
        "split compete",
    );
    let mut palette = refused(&|phase| {
        whole(phase);
        phase.palette = true;
    });
    palette.edges.clear();
    constraint_exactly(
        CASE,
        store
            .replace_graph(graph, before.graph.revision, palette)
            .await,
        &subgraph_with_split("children", Split::None),
        "a palette node",
    );
    let own = refused(&|phase| {
        whole(phase);
        phase.subgraph_graph_id = Some(phase.graph_id);
    });
    constraint_exactly(
        CASE,
        store.replace_graph(graph, before.graph.revision, own).await,
        &subgraph_names_its_own_graph("children"),
        "its own graph",
    );
    let unknown_id = StepGraphId::new();
    let mut unknown = before.clone();
    whole(&mut unknown.nodes[1].phase);
    unknown.nodes[1].phase.subgraph_graph_id = Some(unknown_id);
    constraint_exactly(
        CASE,
        store
            .replace_graph(graph, before.graph.revision, unknown)
            .await,
        &references_no_row(
            "step_graph_phase.subgraph_graph_id",
            unknown_id,
            "step_graph",
        ),
        "an unknown graph",
    );
    let clone = store
        .create_step_graph(scoped_graph(
            GraphScope::Project(ids::PROJECT_HTUI),
            "sg-bad-override",
            true,
        ))
        .await
        .expect(CASE);
    let mut overridden = before.clone();
    whole(&mut overridden.nodes[1].phase);
    overridden.nodes[1].phase.subgraph_graph_id = Some(clone.id);
    constraint_exactly(
        CASE,
        store
            .replace_graph(graph, before.graph.revision, overridden)
            .await,
        &subgraph_graph_is_override("children", clone.id),
        "an override graph",
    );
    let elsewhere = store
        .create_step_graph(scoped_graph(
            GraphScope::Project(ids::PROJECT_AGY),
            "sg-bad-elsewhere",
            false,
        ))
        .await
        .expect(CASE);
    let mut foreign = before.clone();
    whole(&mut foreign.nodes[1].phase);
    foreign.nodes[1].phase.subgraph_graph_id = Some(elsewhere.id);
    constraint_exactly(
        CASE,
        store
            .replace_graph(graph, before.graph.revision, foreign)
            .await,
        &subgraph_graph_out_of_scope("children", elsewhere.id),
        "another project's graph",
    );
    assert_eq!(
        body_now(CASE, store, graph).await,
        before,
        "{CASE}: nothing was written"
    );

    // A workspace graph reaches its own workspace's graphs and the library, never another
    // workspace's, even one its project is linked to.
    let ours = linked_workspace(CASE, store, "sg-bad-ours", ids::PROJECT_HTUI).await;
    let theirs = linked_workspace(CASE, store, "sg-bad-theirs", ids::PROJECT_HTUI).await;
    let holder = store
        .create_step_graph(scoped_graph(
            GraphScope::Workspace(ours),
            "sg-bad-holder",
            false,
        ))
        .await
        .expect(CASE);
    store
        .create_phase(&new_phase(holder.id, 0, "children"))
        .await
        .expect(CASE);
    let target = store
        .create_step_graph(scoped_graph(
            GraphScope::Workspace(theirs),
            "sg-bad-target",
            false,
        ))
        .await
        .expect(CASE);
    let held = body_now(CASE, store, holder.id).await;
    let mut across = held.clone();
    whole(&mut across.nodes[0].phase);
    across.nodes[0].phase.subgraph_graph_id = Some(target.id);
    constraint_exactly(
        CASE,
        store
            .replace_graph(holder.id, held.graph.revision, across)
            .await,
        &subgraph_graph_out_of_scope("children", target.id),
        "another workspace's graph",
    );
    let mut project = held.clone();
    whole(&mut project.nodes[0].phase);
    constraint_exactly(
        CASE,
        store
            .replace_graph(holder.id, held.graph.revision, project)
            .await,
        &subgraph_graph_out_of_scope("children", child),
        "a project's graph from a workspace graph",
    );
    let library = store
        .create_step_graph(scoped_graph(GraphScope::Library, "sg-bad-library", false))
        .await
        .expect(CASE);
    let mut reachable = held.clone();
    whole(&mut reachable.nodes[0].phase);
    reachable.nodes[0].phase.subgraph_graph_id = Some(library.id);
    applied(
        CASE,
        store
            .replace_graph(holder.id, held.graph.revision, reachable)
            .await
            .expect(CASE),
    );
}

/// MOD-143 R1 F3: `create_phase` runs `replace_graph`'s subgraph-reference rule on the new row,
/// in the same sentences and order: an unknown graph, an override graph, then a graph the parent's
/// scope cannot reach (a project graph naming another project's, a workspace graph naming another
/// workspace's). A refusal writes nothing; a reachable graph (the library's) is taken.
pub(super) async fn create_phase_refuses_a_bad_subgraph_reference<S: WriteStore>(store: &S) {
    const CASE: &str = "create_phase_refuses_a_bad_subgraph_reference";
    let (graph, _) = scratch_graph(CASE, store, "sg-new-parent", &["plan"]).await;
    let before = body_now(CASE, store, graph).await;
    let node = |parent: StepGraphId, position: i32, child: StepGraphId| {
        let mut phase = new_phase(parent, position, "children");
        phase.subgraph_graph_id = Some(child);
        phase.subgraph_source = Some(crate::model::SubgraphSource::Children);
        phase
    };

    let unknown = StepGraphId::new();
    constraint_exactly(
        CASE,
        store.create_phase(&node(graph, 1, unknown)).await,
        &references_no_row("step_graph_phase.subgraph_graph_id", unknown, "step_graph"),
        "an unknown graph",
    );
    let clone = store
        .create_step_graph(scoped_graph(
            GraphScope::Project(ids::PROJECT_HTUI),
            "sg-new-override",
            true,
        ))
        .await
        .expect(CASE);
    constraint_exactly(
        CASE,
        store.create_phase(&node(graph, 1, clone.id)).await,
        &subgraph_graph_is_override("children", clone.id),
        "an override graph",
    );
    let elsewhere = store
        .create_step_graph(scoped_graph(
            GraphScope::Project(ids::PROJECT_AGY),
            "sg-new-elsewhere",
            false,
        ))
        .await
        .expect(CASE);
    constraint_exactly(
        CASE,
        store.create_phase(&node(graph, 1, elsewhere.id)).await,
        &subgraph_graph_out_of_scope("children", elsewhere.id),
        "another project's graph",
    );
    assert_eq!(
        body_now(CASE, store, graph).await,
        before,
        "{CASE}: nothing was written"
    );

    let ours = linked_workspace(CASE, store, "sg-new-ours", ids::PROJECT_HTUI).await;
    let theirs = linked_workspace(CASE, store, "sg-new-theirs", ids::PROJECT_HTUI).await;
    let holder = store
        .create_step_graph(scoped_graph(
            GraphScope::Workspace(ours),
            "sg-new-holder",
            false,
        ))
        .await
        .expect(CASE);
    let target = store
        .create_step_graph(scoped_graph(
            GraphScope::Workspace(theirs),
            "sg-new-target",
            false,
        ))
        .await
        .expect(CASE);
    constraint_exactly(
        CASE,
        store.create_phase(&node(holder.id, 0, target.id)).await,
        &subgraph_graph_out_of_scope("children", target.id),
        "another workspace's graph",
    );
    let library = store
        .create_step_graph(scoped_graph(GraphScope::Library, "sg-new-library", false))
        .await
        .expect(CASE);
    let taken = store
        .create_phase(&node(holder.id, 0, library.id))
        .await
        .expect(CASE);
    assert_eq!(
        taken.subgraph_graph_id,
        Some(library.id),
        "{CASE}: a library graph is in reach of a workspace graph"
    );
}

/// MOD-143 S6: `delete_workspace` refuses while a subgraph node of a graph that stays names one of
/// its graphs (`CONSTRAINT fk_step_graph_phase_subgraph` does not cascade), naming the holder
/// graph and its owner, and deletes nothing; a holder graph of the workspace itself goes with it
/// and does not hold.
pub(super) async fn delete_workspace_refuses_a_graph_a_subgraph_node_holds<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "delete_workspace_refuses_a_graph_a_subgraph_node_holds";
    let workspace = linked_workspace(CASE, store, "sg-held-ws", ids::PROJECT_HTUI).await;
    let held = store
        .create_step_graph(scoped_graph(
            GraphScope::Workspace(workspace),
            "sg-held-flow",
            false,
        ))
        .await
        .expect(CASE);
    store
        .create_phase(&new_phase(held.id, 0, "plan"))
        .await
        .expect(CASE);
    let inner = store
        .create_step_graph(scoped_graph(
            GraphScope::Workspace(workspace),
            "sg-held-inner",
            false,
        ))
        .await
        .expect(CASE);
    store
        .create_phase(&new_phase(inner.id, 0, "children"))
        .await
        .expect(CASE);
    let mut body = body_now(CASE, store, inner.id).await;
    body.nodes[0].phase.subgraph_graph_id = Some(held.id);
    body.nodes[0].phase.subgraph_source = Some(crate::model::SubgraphSource::Children);
    applied(
        CASE,
        store
            .replace_graph(inner.id, body.graph.revision, body)
            .await
            .expect(CASE),
    );
    let (holder, _) = scratch_graph(CASE, store, "sg-holder", &["children"]).await;
    let mut body = body_now(CASE, store, holder).await;
    body.nodes[0].phase.subgraph_graph_id = Some(held.id);
    body.nodes[0].phase.subgraph_source = Some(crate::model::SubgraphSource::Children);
    let holding = applied(
        CASE,
        store
            .replace_graph(holder, body.graph.revision, body)
            .await
            .expect(CASE),
    );
    let slug = store
        .project(ids::PROJECT_HTUI)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the fixture project"))
        .slug;
    let reach = store
        .delete_reach(DeleteTarget::Workspace(workspace))
        .await
        .expect(CASE);

    assert_eq!(
        store.delete_workspace(workspace).await,
        Err(StoreError::Constraint(workspace_graph_is_held_by_graph(
            "sg-held-flow",
            "sg-holder",
            &format!("project `{slug}`"),
        ))),
        "{CASE}: a project graph's subgraph node holds the graph"
    );
    assert_eq!(
        store
            .delete_reach(DeleteTarget::Workspace(workspace))
            .await
            .expect(CASE),
        reach,
        "{CASE}: nothing was deleted"
    );
    assert!(
        store.graph_body(held.id).await.expect(CASE).is_some(),
        "{CASE}: the graph is still there"
    );

    let mut released = holding.clone();
    released.nodes[0].phase.subgraph_graph_id = None;
    released.nodes[0].phase.subgraph_source = None;
    applied(
        CASE,
        store
            .replace_graph(holder, holding.graph.revision, released)
            .await
            .expect(CASE),
    );
    store.delete_workspace(workspace).await.expect(CASE);
    assert!(
        store.graph_body(held.id).await.expect(CASE).is_none(),
        "{CASE}: the graph went with its workspace, its in-workspace holder too"
    );
    assert!(
        store.graph_body(inner.id).await.expect(CASE).is_none(),
        "{CASE}: the in-workspace holder went too"
    );
}
