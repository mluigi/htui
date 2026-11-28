//! The `detail_citations` topic of `tests`.
#![cfg(test)]

use super::*;

#[tokio::test]
async fn the_detail_of_r_ent_1_lists_its_coverage_and_revisions() {
    let backend = demo();

    let detail = detail_of(&backend, ids::REQ_ENT_1).await;

    assert_eq!(detail.requirement.key, "R-ENT-1");
    let coverage: Vec<(&str, CitationKind, bool)> = detail
        .coverage
        .iter()
        .map(|row| (row.item.key.as_str(), row.kind, row.suspect))
        .collect();
    assert_eq!(
        coverage,
        [
            ("ANA-1", CitationKind::Addresses, true),
            ("ANA-2", CitationKind::Amends, false),
        ]
    );
    let revisions: Vec<(i32, Option<&str>)> = detail
        .revisions
        .as_deref()
        .expect("a memory store keeps revisions")
        .iter()
        .map(|row| (row.revision.version, row.deciding_key.as_deref()))
        .collect();
    assert_eq!(revisions, [(1, None), (2, Some("ANA-2"))]);

    let unknown = RequirementId::new();
    assert_eq!(
        serve(&backend, &StoreRequest::RequirementDetail(unknown))
            .await
            .err(),
        Some(StoreError::NotFound {
            entity: "requirement",
            id: unknown.to_string(),
        })
    );
}

#[tokio::test]
async fn item_requirements_of_ana_1_is_suspect_until_reconfirmed() {
    let backend = demo();

    let before = citations_of(&backend, ids::HTUI_ANA_1).await;

    assert_eq!(before.item, ids::HTUI_ANA_1);
    assert_eq!(before.project_id, ids::PROJECT_HTUI);
    assert!(before.writable);
    assert_eq!(
        cited(&before),
        [(ids::REQ_ENT_1, CitationKind::Addresses, true)]
    );
    let candidates: Vec<&str> = before.candidates.iter().map(|r| r.key.as_str()).collect();
    assert_eq!(candidates, ["R-ENT-1", "R-ENT-2", "R-STO-1"]);

    let reply = serve(
        &backend,
        &StoreRequest::ReconfirmCitation {
            item: ids::HTUI_ANA_1,
            requirement: ids::REQ_ENT_1,
            kind: CitationKind::Addresses,
        },
    )
    .await;

    let Ok(StoreReply::ItemCitations(after)) = reply else {
        panic!("a re-confirm answers `ItemCitations`, got {reply:?}")
    };
    assert_eq!(
        cited(&after),
        [(ids::REQ_ENT_1, CitationKind::Addresses, false)]
    );
    assert_eq!(
        after.citations[0].requirement_version, 2,
        "re-stamped at the head"
    );

    let unknown = ItemId::new();
    assert_eq!(
        serve(&backend, &StoreRequest::ItemRequirements(unknown))
            .await
            .err(),
        Some(StoreError::NotFound {
            entity: "item",
            id: unknown.to_string(),
        })
    );
}

#[tokio::test]
async fn cite_then_uncite_on_feat_1() {
    let backend = demo();
    let addresses_ent_2 = (ids::REQ_ENT_2, CitationKind::Addresses, false);

    let cite = serve(
        &backend,
        &StoreRequest::CiteRequirement {
            item: ids::HTUI_FEAT_1,
            requirement: ids::REQ_ENT_2,
            kind: CitationKind::Addresses,
        },
    )
    .await;
    let Ok(StoreReply::ItemCitations(cited_now)) = cite else {
        panic!("a cite answers `ItemCitations`, got {cite:?}")
    };
    assert_eq!(cited_now.item, ids::HTUI_FEAT_1);
    assert!(
        cited(&cited_now).contains(&addresses_ent_2),
        "{cited_now:?}"
    );

    let uncite = serve(
        &backend,
        &StoreRequest::UnciteRequirement {
            item: ids::HTUI_FEAT_1,
            requirement: ids::REQ_ENT_2,
            kind: CitationKind::Addresses,
        },
    )
    .await;
    let Ok(StoreReply::ItemCitations(after)) = uncite else {
        panic!("an uncite answers `ItemCitations`, got {uncite:?}")
    };
    assert!(!cited(&after).contains(&addresses_ent_2), "{after:?}");
    assert_eq!(
        cited(&after),
        [(ids::REQ_STO_1, CitationKind::Addresses, false)],
        "FEAT-1's fixture citation stays"
    );
}

#[tokio::test]
async fn uncite_of_a_decision_citation_is_refused() {
    let backend = demo();
    let request = StoreRequest::UnciteRequirement {
        item: ids::HTUI_ANA_2,
        requirement: ids::REQ_ENT_1,
        kind: CitationKind::Amends,
    };

    match store_worker::serve(&backend, &request).await {
        StoreReply::Failed { request, message } => {
            assert_eq!(request, "uncite_requirement");
            assert!(
                message.contains(&decision_citation_stays(CitationKind::Amends)),
                "{message}"
            );
        }
        other => panic!("an `amends` uncite is refused, not {other:?}"),
    }
    assert_eq!(
        cited(&citations_of(&backend, ids::HTUI_ANA_2).await),
        [(ids::REQ_ENT_1, CitationKind::Amends, false)],
        "the decision stays"
    );
}

/// PRD D4: a hand-made `amends` or `withdraws` citation would be a decision no maintainer
/// made and plan P9 would never let go of; and an item cites its own project's requirements.
#[tokio::test]
async fn a_cite_is_addresses_or_reserves_of_the_items_own_project() {
    let backend = demo();
    let before = citations_of(&backend, ids::HTUI_FEAT_1).await;

    for kind in [CitationKind::Amends, CitationKind::Withdraws] {
        let request = StoreRequest::CiteRequirement {
            item: ids::HTUI_FEAT_1,
            requirement: ids::REQ_ENT_2,
            kind,
        };
        match store_worker::serve(&backend, &request).await {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, "cite_requirement");
                assert!(
                    message.contains(&decision_citation_not_cited(kind)),
                    "{message}"
                );
            }
            other => panic!("a `{kind}` cite is refused, not {other:?}"),
        }
    }
    assert_eq!(
        citations_of(&backend, ids::HTUI_FEAT_1).await,
        before,
        "nothing is cited"
    );

    let elsewhere = serve(
        &backend,
        &StoreRequest::CiteRequirement {
            item: ids::AGY_FEAT_1,
            requirement: ids::REQ_ENT_2,
            kind: CitationKind::Addresses,
        },
    )
    .await;
    assert_eq!(
        elsewhere.err(),
        Some(StoreError::Constraint(requirement_of_another_project(
            "R-ENT-2", "agy"
        )))
    );
    assert!(
        citations_of(&backend, ids::AGY_FEAT_1)
            .await
            .citations
            .is_empty(),
        "agy's FEAT-1 cites nothing"
    );
}
