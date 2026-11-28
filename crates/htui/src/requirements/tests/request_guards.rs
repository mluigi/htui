//! The `request_guards` topic of `tests`.
#![cfg(test)]

use super::*;

#[test]
fn request_names_match_the_name_arms() {
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI],
    };
    let citation = |make: fn(ItemId, RequirementId, CitationKind) -> StoreRequest| {
        make(ids::HTUI_FEAT_1, ids::REQ_ENT_2, CitationKind::Addresses)
    };
    let samples = [
        StoreRequest::Requirements(scope.clone()),
        StoreRequest::RequirementDetail(ids::REQ_ENT_1),
        StoreRequest::ItemRequirements(ids::HTUI_ANA_1),
        create_area(&scope, ids::PROJECT_HTUI, "API", "Interface"),
        mint(&scope, ids::PROJECT_HTUI, ids::AREA_ENT, "Body."),
        amend(&scope, ids::REQ_ENT_1, 2, "ANA-2"),
        withdraw(&scope, ids::REQ_ENT_1, 2, "ANA-2"),
        citation(|item, requirement, kind| StoreRequest::CiteRequirement {
            item,
            requirement,
            kind,
        }),
        citation(|item, requirement, kind| StoreRequest::UnciteRequirement {
            item,
            requirement,
            kind,
        }),
        citation(|item, requirement, kind| StoreRequest::ReconfirmCitation {
            item,
            requirement,
            kind,
        }),
        StoreRequest::RequirementDraftReview {
            scope: scope.clone(),
            draft: htui_core::model::DraftId::new(),
        },
        StoreRequest::AcceptRequirementDraft {
            scope: scope.clone(),
            draft: htui_core::model::DraftId::new(),
            texts: Vec::new(),
        },
        StoreRequest::RejectRequirementDraft {
            scope: scope.clone(),
            draft: htui_core::model::DraftId::new(),
        },
    ];
    let names: Vec<&str> = samples.iter().map(StoreRequest::name).collect();
    assert_eq!(names, REQUEST_NAMES);

    assert_eq!([READ_NAME, DETAIL_NAME, CITATIONS_NAME], REQUEST_NAMES[..3]);
    for (index, name) in REQUEST_NAMES.iter().enumerate() {
        assert_eq!(is_tab_write(name), (3..7).contains(&index), "{name}");
        assert_eq!(is_citation_write(name), (7..10).contains(&index), "{name}");
        // MOD-118 M4 D15: the drafts' three join neither, and the view absorbs them all.
        assert_eq!(is_draft_request(name), (10..13).contains(&index), "{name}");
        assert_eq!(is_draft_decision(name), (11..13).contains(&index), "{name}");
    }
    assert_eq!(
        [DRAFT_REVIEW_NAME, DRAFT_ACCEPT_NAME, DRAFT_REJECT_NAME],
        REQUEST_NAMES[10..]
    );
    assert!(!is_tab_write("templates") && !is_citation_write("templates"));

    // MOD-59 D4: each outcome names the write it answers, the name the tab's `busy` holds.
    let outcomes = [
        RequirementWrite::Area {
            id: ids::AREA_ENT,
            code: "ENT".to_owned(),
        },
        RequirementWrite::Minted {
            id: ids::REQ_ENT_1,
            key: "R-ENT-1".to_owned(),
            split: Vec::new(),
        },
        RequirementWrite::Amended {
            id: ids::REQ_ENT_1,
            key: "R-ENT-1".to_owned(),
            version: 3,
        },
        RequirementWrite::Withdrawn {
            id: ids::REQ_ENT_1,
            key: "R-ENT-1".to_owned(),
        },
    ];
    for (outcome, request) in outcomes.iter().zip(&samples[3..7]) {
        assert_eq!(outcome.request_name(), request.name(), "{outcome:?}");
    }
}

/// Offline there is no writer: the read answers from the mirror, which a fresh one holds no
/// requirement rows in, with `writable: false`; every write is refused before anything is sent.
/// (The mirror seeds no requirement tables in tests, so the `revisions: None` branch is the
/// detail renderer's unit test, MOD-39 blueprint F-14.)
#[tokio::test]
async fn offline_the_snapshot_is_read_only_and_writes_are_refused() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "requirements-offline", 1)
        .await
        .expect("open a throwaway mirror");
    let backend = Backend::Offline { cache, since: None };
    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    };

    let snapshot = read(&backend, &scope).await;

    assert!(!snapshot.writable);
    assert!(snapshot.is_for(&scope));
    for project in &snapshot.projects {
        assert_eq!(project.spec, None);
        assert!(project.areas.is_empty() && project.requirements.is_empty());
    }

    let citation = (ids::HTUI_FEAT_1, ids::REQ_ENT_2, CitationKind::Addresses);
    let writes = [
        create_area(&scope, ids::PROJECT_HTUI, "API", "Interface"),
        mint(&scope, ids::PROJECT_HTUI, ids::AREA_ENT, "Body."),
        amend(&scope, ids::REQ_ENT_1, 2, "ANA-2"),
        withdraw(&scope, ids::REQ_ENT_1, 2, "ANA-2"),
        StoreRequest::CiteRequirement {
            item: citation.0,
            requirement: citation.1,
            kind: citation.2,
        },
        StoreRequest::UnciteRequirement {
            item: citation.0,
            requirement: citation.1,
            kind: citation.2,
        },
        StoreRequest::ReconfirmCitation {
            item: citation.0,
            requirement: citation.1,
            kind: citation.2,
        },
    ];
    for write in &writes {
        assert_eq!(
            serve(&backend, write).await.err(),
            Some(StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned())),
            "{}",
            write.name()
        );
        match store_worker::serve(&backend, write).await {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, write.name());
                assert!(message.contains(DATABASE_UNREACHABLE), "{message}");
            }
            other => panic!("an offline {} is refused, not {other:?}", write.name()),
        }
    }
}

/// MOD-59 re-review L2: the four refusals `serve` gives a mint before its insert, rendered by
/// the worker into `Failed` as the tab receives them, are what `mint_refused` recognises. The
/// insert's own error, and another project's gate, are not.
#[tokio::test]
async fn mint_refused_knows_the_refusals_before_the_insert() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let stranger = stranger_first();
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "requirements-mint-refused", 1)
        .await
        .expect("open a throwaway mirror");
    let offline = Backend::Offline { cache, since: None };
    let refusals = [
        ("offline", &offline, ids::PROJECT_HTUI, "Body."),
        ("a blank body", &backend, ids::PROJECT_HTUI, "  "),
        (
            "another project's area",
            &backend,
            ids::PROJECT_AGY,
            "Body.",
        ),
        ("not the maintainer", &stranger, ids::PROJECT_HTUI, "Body."),
    ];
    for (why, backend, project, body) in refusals {
        let request = mint(&scope, project, ids::AREA_ENT, body);
        let StoreReply::Failed { message, .. } = store_worker::serve(backend, &request).await
        else {
            panic!("{why}: the mint is refused")
        };
        let slug = if project == ids::PROJECT_HTUI {
            "htui"
        } else {
            "agy"
        };
        assert!(
            mint_refused(&message, &[(slug, ids::AREA_ENT, None)]),
            "{why}: {message}"
        );
    }

    assert!(!mint_refused(
        "store unreachable: connection reset",
        &[("htui", ids::AREA_ENT, None)]
    ));
    let theirs = StoreError::Constraint(not_the_maintainer("agy")).to_string();
    assert!(
        !mint_refused(&theirs, &[("htui", ids::AREA_ENT, None)]),
        "another project's gate"
    );
}

/// R1 F5 (MOD-149 D4): the three refusals a nested mint gets before its insert, a parent out
/// of reach, a child in another area than its parent's and a withdrawn parent, are refusals
/// too, named by the parent the form nests under; another parent's are not.
#[tokio::test]
async fn mint_refused_knows_a_nested_mint_s_refusals() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let mut data = fixtures::demo_data();
    for row in &mut data.requirements {
        if row.id == ids::REQ_ENT_2 {
            row.state = RequirementState::Withdrawn;
        }
    }
    let withdrawn = Backend::memory(MemStore::from_demo(data));
    let cases = [
        (
            "a parent out of reach",
            &backend,
            ids::AREA_ENT,
            ids::REQ_DRV_1,
            ("R-DRV-1", "DRV"),
        ),
        (
            "another area than the parent's",
            &backend,
            ids::AREA_STO,
            ids::REQ_ENT_1,
            ("R-ENT-1", "ENT"),
        ),
        (
            "a withdrawn parent",
            &withdrawn,
            ids::AREA_ENT,
            ids::REQ_ENT_2,
            ("R-ENT-2", "ENT"),
        ),
    ];
    for (why, backend, area, parent, named) in cases {
        let request = mint_under(&scope, ids::PROJECT_HTUI, area, parent);
        let StoreReply::Failed { message, .. } = store_worker::serve(backend, &request).await
        else {
            panic!("{why}: the mint is refused")
        };
        assert!(
            mint_refused(&message, &[("htui", area, Some(named))]),
            "{why}: {message}"
        );
        assert!(
            !mint_refused(&message, &[("htui", area, Some(("R-STO-1", "STO")))]),
            "{why}: another parent's"
        );
        assert!(
            !mint_refused(&message, &[("htui", area, None)]),
            "{why}: top-level"
        );
    }
}

/// MOD-118 M3 D12: every refusal `serve` gives a batch before its insert is recognised from
/// the batch's parts, whichever element it names; one naming an element the parts do not hold
/// is not.
#[tokio::test]
async fn mint_refused_knows_every_pre_insert_refusal() {
    let backend = demo();
    let scope = platform_scope(&backend).await;
    let foreign = agy_maintained_by_a_stranger().await;
    // M3 R1 B-L4: the worker names the scope row by its slug, `@platform`.
    let foreign_scope_row = maintained_by_a_stranger(ids::PROJECT_SCOPE_PLATFORM).await;
    let vulkan = demo();
    let gfx = vulkan_area(&vulkan, &scope).await;
    let head = || {
        draft(
            ids::PROJECT_SCOPE_PLATFORM,
            ids::AREA_PLT,
            "Head.",
            Refines::None,
        )
    };
    let part = |project, area, earlier| draft(project, area, "Part.", Refines::Earlier(earlier));
    // `(why, backend, drafts, parts, whether the head alone recognises the refusal)`.
    let cases = [
        ("an empty batch", &backend, Vec::new(), Vec::new(), false),
        (
            "a blank body in a part",
            &backend,
            vec![
                head(),
                draft(ids::PROJECT_HTUI, ids::AREA_ENT, " ", Refines::Earlier(0)),
            ],
            vec![
                ("@platform", ids::AREA_PLT, None),
                ("htui", ids::AREA_ENT, None),
            ],
            true,
        ),
        (
            "a part's area of another project",
            &backend,
            vec![head(), part(ids::PROJECT_AGY, ids::AREA_ENT, 0)],
            vec![
                ("@platform", ids::AREA_PLT, None),
                ("agy", ids::AREA_ENT, None),
            ],
            false,
        ),
        (
            "an index not before its element",
            &backend,
            vec![head(), part(ids::PROJECT_HTUI, ids::AREA_ENT, 1)],
            vec![
                ("@platform", ids::AREA_PLT, None),
                ("htui", ids::AREA_ENT, None),
            ],
            false,
        ),
        (
            "an index past the batch",
            &backend,
            vec![head(), part(ids::PROJECT_HTUI, ids::AREA_ENT, 7)],
            vec![
                ("@platform", ids::AREA_PLT, None),
                ("htui", ids::AREA_ENT, None),
            ],
            false,
        ),
        (
            "a part out of reach of the element it refines",
            &vulkan,
            vec![head(), part(ids::PROJECT_VULKAN, gfx, 0)],
            vec![
                ("@platform", ids::AREA_PLT, None),
                ("vulkan-tutorials", gfx, None),
            ],
            false,
        ),
        (
            "a part's project maintained by someone else",
            &foreign,
            vec![head(), part(ids::PROJECT_AGY, ids::AREA_DRV, 0)],
            vec![
                ("@platform", ids::AREA_PLT, None),
                ("agy", ids::AREA_DRV, None),
            ],
            false,
        ),
        (
            "the scope row maintained by someone else",
            &foreign_scope_row,
            vec![head(), part(ids::PROJECT_AGY, ids::AREA_DRV, 0)],
            vec![
                ("@platform", ids::AREA_PLT, None),
                ("agy", ids::AREA_DRV, None),
            ],
            true,
        ),
    ];
    for (why, backend, drafts, parts, names_head) in cases {
        let request = batch(&scope, drafts);
        let StoreReply::Failed {
            request: name,
            message,
        } = store_worker::serve(backend, &request).await
        else {
            panic!("{why}: the batch is refused")
        };
        assert_eq!(name, "mint_requirements");
        assert!(mint_refused(&message, &parts), "{why}: {message}");
        // A part's refusal names the part, so the head alone does not recognise it.
        if let [head, _] = parts.as_slice() {
            assert_eq!(
                mint_refused(&message, &[*head]),
                names_head,
                "{why}: {message}"
            );
        }
    }

    // M3 R1 B-L3: a batch the store answered with no row may have committed.
    assert!(!mint_refused(
        &batch_answered_no_row().to_string(),
        &[("@platform", ids::AREA_PLT, None)]
    ));
    assert!(!mint_refused(
        "store unreachable: connection reset",
        &[("htui", ids::AREA_ENT, None)]
    ));
}

#[tokio::test]
async fn matches_filter_is_case_insensitive_over_key_and_body() {
    let backend = demo();
    let row = detail_of(&backend, ids::REQ_ENT_1).await.requirement;

    for needle in ["", "  ", "r-ent-1", "ENT", "STABLE KEY", " prefix-n "] {
        assert!(matches_filter(&row, needle), "{needle:?}");
    }
    for needle in ["R-STO", "storage", "people type"] {
        assert!(
            !matches_filter(&row, needle),
            "{needle:?} (the rationale is not searched)"
        );
    }
}

#[tokio::test]
async fn a_request_of_another_family_is_refused_by_name() {
    let backend = demo();

    assert_eq!(
        serve(&backend, &StoreRequest::Workspaces).await.err(),
        Some(StoreError::Backend(
            "not a requirement request: workspaces".to_owned()
        ))
    );
}
