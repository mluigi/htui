//! The `mint_batch` topic of `tests`.
#![cfg(test)]

use super::*;

/// MOD-118 M1 D12: a mint naming `refines` nests under it, numbered after its children.
#[tokio::test]
async fn a_mint_with_refines_nests_under_it() {
    let backend = demo();
    let scope = platform_scope(&backend).await;

    let reply = serve(
        &backend,
        &mint_under(&scope, ids::PROJECT_AGY, ids::AREA_DRV, ids::REQ_DRV_1),
    )
    .await;

    let Ok(StoreReply::RequirementWritten {
        snapshot: Ok(after),
        outcome: RequirementWrite::Minted { id, key, split },
    }) = reply
    else {
        panic!("an applied nested mint answers `RequirementWritten`, got {reply:?}")
    };
    assert_eq!(key, "R-DRV-1.3", "after the fixture's two children");
    assert!(split.is_empty(), "a one-element batch splits nothing");
    let row = after.requirement(id).expect("the minted row is held");
    assert_eq!(row.refines_id, Some(ids::REQ_DRV_1));
    let children: Vec<&str> = after
        .refinements(ids::REQ_DRV_1)
        .map(|row| row.key.as_str())
        .collect();
    assert_eq!(children, ["R-DRV-1.1", "R-DRV-1.2", "R-DRV-1.3"]);
}

/// MOD-118 M1 D12: the store's MOD-149 refusals reach the form as any refusal does.
#[tokio::test]
async fn a_mint_out_of_reach_is_the_store_s_refusal() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let before = read(&backend, &scope).await;

    let request = mint_under(&scope, ids::PROJECT_HTUI, ids::AREA_ENT, ids::REQ_DRV_1);
    match store_worker::serve(&backend, &request).await {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, "mint_requirements");
            assert!(
                message.contains(&requirement_refines_outside_reach("R-DRV-1")),
                "{message}"
            );
        }
        other => panic!("an htui mint refining R-DRV-1 is refused, not {other:?}"),
    }
    assert_eq!(
        keys(&read(&backend, &scope).await, ids::PROJECT_HTUI),
        keys(&before, ids::PROJECT_HTUI),
        "nothing is minted"
    );
}

#[tokio::test]
async fn a_non_owner_reads_maintainer_false_and_every_gated_write_is_refused() {
    let backend = stranger_first();
    let scope = platform_scope(&backend).await;
    let before = read(&backend, &scope).await;
    assert!(
        !before.project(ids::PROJECT_HTUI).expect("htui").maintainer,
        "the stranger does not own htui's spec"
    );

    let writes = [
        create_area(&scope, ids::PROJECT_HTUI, "API", "Interface"),
        mint(
            &scope,
            ids::PROJECT_HTUI,
            ids::AREA_ENT,
            "Every item has a title.",
        ),
        amend(&scope, ids::REQ_ENT_1, 2, "ANA-2"),
        withdraw(&scope, ids::REQ_STO_1, 1, "ANA-2"),
    ];
    let refusal = not_the_maintainer("htui");
    for write in &writes {
        match store_worker::serve(&backend, write).await {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, write.name());
                assert!(message.contains(&refusal), "{request}: {message}");
            }
            other => panic!("{} is refused, not {other:?}", write.name()),
        }
    }

    assert_eq!(read(&backend, &scope).await, before, "nothing is written");
}

/// MOD-59 D1, D2 too: an applied area create answers `RequirementWritten`, naming the area as
/// stored.
#[tokio::test]
async fn the_first_gated_write_claims_a_project_without_a_spec() {
    let backend = demo();
    let scope = platform_scope(&backend).await;

    let reply = serve(
        &backend,
        &create_area(&scope, ids::PROJECT_AGY, " API ", " Interface "),
    )
    .await;

    let Ok(StoreReply::RequirementWritten {
        snapshot: Ok(after),
        outcome: RequirementWrite::Area { id, code },
    }) = reply
    else {
        panic!("an applied area create answers `RequirementWritten`, got {reply:?}")
    };
    assert_eq!(code, "API", "the code as stored, trimmed");
    let agy = after.project(ids::PROJECT_AGY).expect("agy");
    let spec = agy.spec.as_ref().expect("the write claimed a spec");
    assert_eq!(spec.owner_id, ids::USER, "owned by this user");
    assert_eq!(spec.preamble, "");
    assert!(agy.maintainer);
    let [drv, area] = agy.areas.as_slice() else {
        panic!("DRV and the new area, got {:?}", agy.areas)
    };
    assert_eq!(drv.id, ids::AREA_DRV, "the fixture's area stays first");
    assert_eq!(
        (area.code.as_str(), area.title.as_str()),
        ("API", "Interface")
    );
    assert_eq!(area.position, 1, "after agy's DRV (MOD-118 M1 D15)");
    assert_eq!(area.id, id, "the outcome names the area written");

    let second = serve(
        &backend,
        &create_area(&scope, ids::PROJECT_HTUI, "UI", "Screens"),
    )
    .await;
    let Ok(StoreReply::RequirementWritten {
        snapshot: Ok(after),
        outcome: RequirementWrite::Area { code, .. },
    }) = second
    else {
        panic!("a second area applies, got {second:?}")
    };
    assert_eq!(code, "UI");
    let htui = after.project(ids::PROJECT_HTUI).expect("htui");
    let placed: Vec<(&str, i32)> = htui
        .areas
        .iter()
        .map(|a| (a.code.as_str(), a.position))
        .collect();
    assert_eq!(placed, [("ENT", 0), ("STO", 1), ("UI", 2)], "last + 1");
}

#[tokio::test]
async fn a_refused_input_claims_no_spec() {
    let backend = demo();
    let scope = platform_scope(&backend).await;

    let bad_code = serve(
        &backend,
        &create_area(&scope, ids::PROJECT_AGY, "bad", "Title"),
    )
    .await;
    assert_eq!(
        bad_code.err(),
        Some(StoreError::Constraint(invalid_area_code("bad")))
    );
    let blank_title = serve(
        &backend,
        &create_area(&scope, ids::PROJECT_AGY, "API", "  "),
    )
    .await;
    assert_eq!(
        blank_title.err(),
        Some(StoreError::Constraint(BLANK_AREA_TITLE.to_owned()))
    );
    let blank_body = serve(
        &backend,
        &mint(&scope, ids::PROJECT_AGY, ids::AREA_ENT, " \n"),
    )
    .await;
    assert_eq!(
        blank_body.err(),
        Some(StoreError::Constraint(BLANK_BODY.to_owned()))
    );

    let after = read(&backend, &scope).await;
    assert_eq!(
        after.project(ids::PROJECT_AGY).expect("agy").spec,
        None,
        "a refused write claims nothing"
    );
}

/// MOD-59 D1, D2: an applied mint answers `RequirementWritten`, naming the id the worker minted
/// and the key the store gave it.
#[tokio::test]
async fn mint_answers_requirement_written_with_the_next_key() {
    let backend = demo();
    let scope = platform_scope(&backend).await;

    let reply = serve(
        &backend,
        &mint(
            &scope,
            ids::PROJECT_HTUI,
            ids::AREA_ENT,
            "Every item has a title.",
        ),
    )
    .await;

    let Ok(StoreReply::RequirementWritten {
        snapshot: Ok(after),
        outcome,
    }) = reply
    else {
        panic!("an applied mint answers `RequirementWritten`, got {reply:?}")
    };
    let minted = after
        .project(ids::PROJECT_HTUI)
        .expect("htui")
        .requirements
        .iter()
        .find(|row| row.key == "R-ENT-3")
        .expect("the next number of ENT");
    assert_eq!(minted.version, 1);
    assert_eq!(minted.body, "Every item has a title.");
    assert_eq!(minted.rationale, "Because.");
    assert_eq!(minted.priority, Priority::Must);
    assert_eq!(minted.state, RequirementState::Active);
    assert_eq!(minted.created_by, ids::USER, "the worker fills the author");
    assert_eq!(
        outcome,
        RequirementWrite::Minted {
            id: minted.id,
            key: "R-ENT-3".to_owned(),
            split: Vec::new(),
        }
    );
}

#[tokio::test]
async fn mint_into_an_area_of_another_project_is_refused() {
    let backend = demo();
    let scope = platform_scope(&backend).await;

    let reply = serve(
        &backend,
        &mint(&scope, ids::PROJECT_AGY, ids::AREA_ENT, "Body."),
    )
    .await;

    assert_eq!(
        reply.err(),
        Some(StoreError::NotFound {
            entity: "requirement_area",
            id: ids::AREA_ENT.to_string(),
        })
    );
    let after = read(&backend, &scope).await;
    assert_eq!(after.project(ids::PROJECT_AGY).expect("agy").spec, None);
    assert_eq!(
        keys(&after, ids::PROJECT_HTUI),
        ["R-ENT-1", "R-ENT-2", "R-STO-1"]
    );
}

/// A Platform batch: the head in the scope row's `PLT`, then one part in `htui`'s `ENT` and
/// one in `agy`'s `DRV`, each refining the head (MOD-118 M3 D12).
fn platform_split(scope: &Scope) -> StoreRequest {
    batch(
        scope,
        vec![
            draft(
                ids::PROJECT_SCOPE_PLATFORM,
                ids::AREA_PLT,
                "Every tool halts cleanly.",
                Refines::None,
            ),
            draft(
                ids::PROJECT_HTUI,
                ids::AREA_ENT,
                "htui halts cleanly.",
                Refines::Earlier(0),
            ),
            draft(
                ids::PROJECT_AGY,
                ids::AREA_DRV,
                "agy halts cleanly.",
                Refines::Earlier(0),
            ),
        ],
    )
}

/// MOD-118 M3 D12: a batch lands whole; `Minted` names the head and the parts' keys in batch
/// order, and the re-read holds the parts under the head.
#[tokio::test]
async fn a_batch_answers_minted_with_the_head_and_its_split() {
    let backend = demo();
    let scope = platform_scope(&backend).await;

    let reply = serve(&backend, &platform_split(&scope)).await;

    let Ok(StoreReply::RequirementWritten {
        snapshot: Ok(after),
        outcome: RequirementWrite::Minted { id, key, split },
    }) = reply
    else {
        panic!("an applied batch answers `RequirementWritten`, got {reply:?}")
    };
    assert_eq!(key, "W-PLT-2", "the head continues PLT's counter");
    assert_eq!(split, ["R-ENT-3", "R-DRV-2"], "the parts, in batch order");
    let head = after.requirement(id).expect("the head is held");
    assert_eq!(head.key, "W-PLT-2");
    assert_eq!(after.owner_of(id), Some(None), "the scope row's");
    let refining: Vec<&str> = after.refinements(id).map(|row| row.key.as_str()).collect();
    assert_eq!(refining, ["R-ENT-3", "R-DRV-2"], "the head's `⇢` rows");
    let workspace = after.workspace.as_ref().expect("Platform has a scope row");
    assert_eq!(
        workspace.spec.as_ref().map(|spec| spec.owner_id),
        Some(ids::USER),
        "the batch claimed the scope row's spec"
    );
    let agy = after.project(ids::PROJECT_AGY).expect("agy");
    assert_eq!(
        agy.spec.as_ref().map(|spec| spec.owner_id),
        Some(ids::USER),
        "and agy's"
    );
}

/// MOD-118 M3 D12: one element is `mint_requirement`'s mint, its `split` empty.
#[tokio::test]
async fn a_one_element_batch_is_a_plain_mint() {
    let backend = demo();
    let scope = platform_scope(&backend).await;

    let reply = serve(
        &backend,
        &batch(
            &scope,
            vec![draft(
                ids::PROJECT_AGY,
                ids::AREA_DRV,
                "A third way.",
                Refines::Existing(ids::REQ_DRV_1),
            )],
        ),
    )
    .await;

    let Ok(StoreReply::RequirementWritten {
        snapshot: Ok(after),
        outcome: RequirementWrite::Minted { id, key, split },
    }) = reply
    else {
        panic!("an applied mint answers `RequirementWritten`, got {reply:?}")
    };
    assert_eq!(
        key, "R-DRV-1.3",
        "the fixture's child counter for R-DRV-1 is 2"
    );
    assert!(split.is_empty());
    let row = after.requirement(id).expect("the minted row is held");
    assert_eq!(row.refines_id, Some(ids::REQ_DRV_1));
    assert_eq!(row.version, 1);
}

/// MOD-118 M3 D12, MOD-39 F-9: every spec is read before any is claimed, so a project someone
/// else maintains refuses the whole batch with the unowned scope row still unclaimed.
#[tokio::test]
async fn a_batch_with_a_foreign_maintained_project_claims_nothing() {
    let backend = agy_maintained_by_a_stranger().await;
    let scope = platform_scope(&backend).await;
    let before = read(&backend, &scope).await;
    assert_eq!(
        before.workspace.as_ref().expect("a scope row").spec,
        None,
        "the scope row starts unclaimed"
    );

    let reply = serve(&backend, &platform_split(&scope)).await;

    assert_eq!(
        reply.err(),
        Some(StoreError::Constraint(not_the_maintainer("agy")))
    );
    let after = read(&backend, &scope).await;
    assert_eq!(
        after.workspace.as_ref().expect("a scope row").spec,
        None,
        "the scope row's spec is still unclaimed"
    );
    assert_eq!(after, before, "nothing is minted or claimed");
}

/// MOD-118 M3 D12: an `Earlier` index refines only an element before its own.
#[tokio::test]
async fn an_earlier_index_not_before_its_element_is_refused() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let before = read(&backend, &scope).await;
    let head = || {
        draft(
            ids::PROJECT_SCOPE_PLATFORM,
            ids::AREA_PLT,
            "Head.",
            Refines::None,
        )
    };
    let part = |earlier| {
        draft(
            ids::PROJECT_HTUI,
            ids::AREA_ENT,
            "Part.",
            Refines::Earlier(earlier),
        )
    };
    // M3 R1 B-L4: the sentence names the element's own position, which `mint_refused`
    // recognises from the parts whatever index the element gave.
    let cases = [
        (vec![part(0)], 0, "itself, alone"),
        (vec![head(), part(1)], 1, "itself"),
        (vec![head(), part(2), head()], 1, "a later element"),
        (vec![head(), part(7)], 1, "past the batch"),
    ];
    for (drafts, index, why) in cases {
        let reply = serve(&backend, &batch(&scope, drafts)).await;
        assert_eq!(
            reply.err(),
            Some(StoreError::Constraint(refines_a_later_element(index))),
            "{why}"
        );
    }
    assert_eq!(read(&backend, &scope).await, before, "nothing is written");
}

/// MOD-118 M3 D1, D12: a batch names at least one requirement.
#[tokio::test]
async fn an_empty_batch_is_refused() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let before = read(&backend, &scope).await;

    let reply = serve(&backend, &batch(&scope, Vec::new())).await;

    assert_eq!(
        reply.err(),
        Some(StoreError::Constraint(requirement_batch_empty()))
    );
    assert_eq!(read(&backend, &scope).await, before);
}

/// M3 R1 B-L1: a part out of reach of the earlier element it refines (`vulkan-tutorials` is
/// not in Platform) is refused before any spec is claimed, naming the part's position, and
/// `mint_refused` knows nothing was written.
#[tokio::test]
async fn a_part_out_of_reach_of_an_earlier_element_is_refused_before_any_claim() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let gfx = vulkan_area(&backend, &scope).await;
    let before = read(&backend, &scope).await;
    assert_eq!(
        before.workspace.as_ref().expect("a scope row").spec,
        None,
        "the scope row starts unclaimed"
    );
    let request = batch(
        &scope,
        vec![
            draft(
                ids::PROJECT_SCOPE_PLATFORM,
                ids::AREA_PLT,
                "Head.",
                Refines::None,
            ),
            draft(
                ids::PROJECT_HTUI,
                ids::AREA_ENT,
                "In reach.",
                Refines::Earlier(0),
            ),
            draft(
                ids::PROJECT_VULKAN,
                gfx,
                "Out of reach.",
                Refines::Earlier(0),
            ),
        ],
    );

    let reply = serve(&backend, &request).await;

    let refusal = StoreError::Constraint(part_out_of_reach_of_earlier(2));
    assert_eq!(reply.err(), Some(refusal.clone()));
    assert_eq!(
        read(&backend, &scope).await,
        before,
        "nothing is minted or claimed"
    );
    assert_eq!(
        backend
            .requirements(ids::PROJECT_VULKAN, &RequirementFilter::default())
            .await
            .expect("a memory read"),
        Vec::new()
    );
    let parts = [
        ("@platform", ids::AREA_PLT, None),
        ("htui", ids::AREA_ENT, None),
        ("vulkan-tutorials", gfx, None),
    ];
    assert!(mint_refused(&refusal.to_string(), &parts));
    assert!(
        !mint_refused(&refusal.to_string(), &parts[..2]),
        "it names the third element"
    );
}

/// M3 R1 B-L1: a member's part refining the scope row's head is in reach, and a scope-row
/// part refining a member's element is not (MOD-149 D4: only a scope row reaches across).
#[tokio::test]
async fn an_earlier_link_reaches_only_from_the_scope_row_to_a_member() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let before = read(&backend, &scope).await;

    let reply = serve(
        &backend,
        &batch(
            &scope,
            vec![
                draft(ids::PROJECT_HTUI, ids::AREA_ENT, "Member.", Refines::None),
                draft(
                    ids::PROJECT_SCOPE_PLATFORM,
                    ids::AREA_PLT,
                    "Scope row under a member.",
                    Refines::Earlier(0),
                ),
            ],
        ),
    )
    .await;

    assert_eq!(
        reply.err(),
        Some(StoreError::Constraint(part_out_of_reach_of_earlier(1)))
    );
    assert_eq!(
        read(&backend, &scope).await,
        before,
        "nothing is minted or claimed"
    );
}

/// MOD-118 M3 D1: a store refusal of a later element rolls the mint back: a second `htui`
/// part, in `STO`, cannot nest under the first, in `ENT` (MOD-149 D4), and neither the head
/// nor a part is left behind, nor a number used. M3 R1 B-L2: the specs claimed before the
/// store's call stay claimed, as the single mint's do: here the scope row's.
#[tokio::test]
async fn a_store_refusal_mid_batch_mints_nothing() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let before = read(&backend, &scope).await;
    assert_eq!(
        before.workspace.as_ref().expect("a scope row").spec,
        None,
        "the scope row starts unclaimed"
    );

    let reply = serve(
        &backend,
        &batch(
            &scope,
            vec![
                draft(
                    ids::PROJECT_SCOPE_PLATFORM,
                    ids::AREA_PLT,
                    "Head.",
                    Refines::None,
                ),
                draft(
                    ids::PROJECT_HTUI,
                    ids::AREA_ENT,
                    "Part.",
                    Refines::Earlier(0),
                ),
                draft(
                    ids::PROJECT_HTUI,
                    ids::AREA_STO,
                    "Nested in another area.",
                    Refines::Earlier(1),
                ),
            ],
        ),
    )
    .await;

    assert_eq!(
        reply.err(),
        Some(StoreError::Constraint(requirement_child_area(
            "R-ENT-3", "ENT"
        )))
    );
    let after = read(&backend, &scope).await;
    let workspace = after.workspace.as_ref().expect("a scope row");
    let held: Vec<&str> = workspace
        .requirements
        .iter()
        .map(|row| row.key.as_str())
        .collect();
    assert_eq!(held, ["W-PLT-1", "W-PLT-1.1"], "no head is left behind");
    assert_eq!(
        keys(&after, ids::PROJECT_HTUI),
        keys(&before, ids::PROJECT_HTUI),
        "no part either"
    );
    assert_eq!(
        workspace.spec.as_ref().map(|spec| spec.owner_id),
        Some(ids::USER),
        "the claim made before the store's call stays"
    );
    let next = serve(
        &backend,
        &mint(&scope, ids::PROJECT_SCOPE_PLATFORM, ids::AREA_PLT, "Next."),
    )
    .await;
    let Ok(StoreReply::RequirementWritten {
        outcome: RequirementWrite::Minted { key, .. },
        ..
    }) = next
    else {
        panic!("a later mint applies, got {next:?}")
    };
    assert_eq!(key, "W-PLT-2", "the refused batch moved no counter");
    assert_eq!(
        before
            .workspace
            .as_ref()
            .map(|entry| entry.requirements.len()),
        Some(2)
    );
}
