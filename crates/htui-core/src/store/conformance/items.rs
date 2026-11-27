//! Item mint, edit, status, links, documents, notes and events, and MOD-2's five write paths.

use super::*;

/// The `Platform` workspace of the fixture: projects `htui` (position 0) then `agy` (position 1).
pub(super) fn platform_scope() -> Scope {
    Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI, ids::PROJECT_AGY],
    }
}

/// A minimal mint request; the id is a fresh UUIDv7, never a fixture id.
pub(super) fn new_item(project_id: ProjectId, kind_id: ItemKindId, title: &str) -> NewItem {
    NewItem {
        id: ItemId::new(),
        project_id,
        kind_id,
        title: title.to_owned(),
        body: String::new(),
        required_tags: Vec::new(),
        touched_paths: Vec::new(),
        priority: 0,
        step_graph_id: None,
        target_id: None,
        created_by: ids::USER,
        box_id: Some(ids::BOX),
    }
}

/// A title-only edit, authored by the fixture user.
pub(super) fn title_patch(title: &str, reason: &str) -> ItemPatch {
    ItemPatch {
        title: Some(title.to_owned()),
        author_id: ids::USER,
        box_id: Some(ids::BOX),
        reason: reason.to_owned(),
        ..ItemPatch::default()
    }
}

/// The ids of a list result, in the store's own order.
pub(super) fn row_ids(rows: &[ItemSummary]) -> Vec<ItemId> {
    rows.iter().map(|row| row.id).collect()
}

/// Three mints with the `FEAT` kind of project `htui` continue the fixture's counter (§4.1).
pub(super) async fn mint_consecutive_keys<S: WriteStore>(store: &S) {
    let mut keys = Vec::new();
    for expected in 4_i32..=6 {
        let item = store
            .mint_item(new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "minted"))
            .await
            .expect("mint_consecutive_keys: mint must succeed");
        assert_eq!(
            item.key_number, expected,
            "mint_consecutive_keys: counter starts above the fixture's highest FEAT"
        );
        keys.push(item.key);
    }
    assert_eq!(
        keys,
        vec!["FEAT-4", "FEAT-5", "FEAT-6"],
        "mint_consecutive_keys: keys are consecutive"
    );
}

/// Counters are per `(project, prefix)`: minting `ANA` does not move `FEAT` (§4.1).
pub(super) async fn mint_prefix_isolation<S: WriteStore>(store: &S) {
    let ana = store
        .mint_item(new_item(
            ids::PROJECT_HTUI,
            ids::KIND_HTUI_ANA,
            "minted analysis",
        ))
        .await
        .expect("mint_prefix_isolation: ANA mint must succeed");
    assert_eq!(
        ana.key, "ANA-3",
        "mint_prefix_isolation: the ANA counter is its own"
    );

    let feat = store
        .mint_item(new_item(
            ids::PROJECT_HTUI,
            ids::KIND_HTUI_FEAT,
            "minted feature",
        ))
        .await
        .expect("mint_prefix_isolation: FEAT mint must succeed");
    assert_eq!(
        feat.key, "FEAT-4",
        "mint_prefix_isolation: the FEAT counter is unchanged"
    );
}

/// A mint writes revision 1 and opens the item (§4.1, §4.2).
pub(super) async fn mint_writes_revision_v1<S: WriteStore>(store: &S) {
    let item = store
        .mint_item(new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "fresh"))
        .await
        .expect("mint_writes_revision_v1: mint must succeed");
    assert_eq!(item.version, 1, "mint_writes_revision_v1: version");
    assert_eq!(item.status, Status::Open, "mint_writes_revision_v1: status");
    assert_eq!(
        item.key_prefix, "FEAT",
        "mint_writes_revision_v1: key_prefix is copied from the kind"
    );

    // The edit can only land if revision 1 exists to be superseded (§4.2).
    let outcome = store
        .update_item(item.id, 1, title_patch("edited", "edited"))
        .await
        .expect("mint_writes_revision_v1: update must not fail");
    match outcome {
        UpdateOutcome::Updated(head) => {
            assert_eq!(
                head.version, 2,
                "mint_writes_revision_v1: version after edit"
            );
        }
        UpdateOutcome::Diverged { .. } => {
            panic!("mint_writes_revision_v1: a freshly minted item cannot diverge at version 1")
        }
    }
}

/// A kind that does not belong to the project is a constraint violation (§4.1).
pub(super) async fn mint_unknown_kind_rejected<S: WriteStore>(store: &S) {
    let cross = store
        .mint_item(new_item(
            ids::PROJECT_HTUI,
            ids::KIND_AGY_FEAT,
            "cross-project",
        ))
        .await;
    assert!(
        matches!(cross, Err(StoreError::Constraint(_))),
        "mint_unknown_kind_rejected: a kind of another project must be rejected, got {cross:?}"
    );

    let absent = store
        .mint_item(new_item(
            ids::PROJECT_HTUI,
            ItemKindId::new(),
            "unknown kind",
        ))
        .await;
    assert!(
        matches!(absent, Err(StoreError::Constraint(_))),
        "mint_unknown_kind_rejected: an unknown kind must be rejected, got {absent:?}"
    );
}

/// A compare-and-set edit at the head version bumps the version and touches nothing else (§4.2).
pub(super) async fn update_cas_success<S: WriteStore>(store: &S) {
    let before = store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("update_cas_success: read must not fail")
        .expect("update_cas_success: the fixture item exists");

    let outcome = store
        .update_item(before.id, before.version, title_patch("Retitled", "edited"))
        .await
        .expect("update_cas_success: update must not fail");
    let UpdateOutcome::Updated(head) = outcome else {
        panic!("update_cas_success: the compare-and-set must match at the head version")
    };

    assert_eq!(
        head.version,
        before.version + 1,
        "update_cas_success: version"
    );
    assert_eq!(head.title, "Retitled", "update_cas_success: title");
    assert_eq!(head.body, before.body, "update_cas_success: body untouched");
    assert_eq!(
        head.kind_id, before.kind_id,
        "update_cas_success: kind_id untouched"
    );
    assert_eq!(
        head.priority, before.priority,
        "update_cas_success: priority untouched"
    );
    assert_eq!(
        head.required_tags, before.required_tags,
        "update_cas_success: required_tags untouched"
    );
    assert_eq!(
        head.status, before.status,
        "update_cas_success: status is not an edit (§4.2)"
    );
    assert_eq!(
        head.closed_at, before.closed_at,
        "update_cas_success: closed_at is not an edit"
    );
    assert_eq!(
        head.key, before.key,
        "update_cas_success: the key is never rewritten (§4.1)"
    );
}

/// Re-kinding keeps the key minted under the old kind and never moves the item between projects
/// (§4.1: `key_prefix` is copied at mint time and never rewritten; §4.2 covers `kind_id`).
pub(super) async fn update_kind_keeps_key_and_project<S: WriteStore>(store: &S) {
    let before = store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("update_kind_keeps_key_and_project: read must not fail")
        .expect("update_kind_keeps_key_and_project: the fixture item exists");

    let outcome = store
        .update_item(
            before.id,
            before.version,
            ItemPatch {
                kind_id: Some(ids::KIND_HTUI_FEAT),
                ..title_patch(&before.title, "edited")
            },
        )
        .await
        .expect("update_kind_keeps_key_and_project: update must not fail");
    let UpdateOutcome::Updated(head) = outcome else {
        panic!("update_kind_keeps_key_and_project: the edit must match at the head version")
    };

    assert_eq!(
        head.kind_id,
        ids::KIND_HTUI_FEAT,
        "update_kind_keeps_key_and_project: kind_id is a covered column (§4.2)"
    );
    assert_eq!(
        head.version,
        before.version + 1,
        "update_kind_keeps_key_and_project: version"
    );
    assert_eq!(
        head.key_prefix, before.key_prefix,
        "update_kind_keeps_key_and_project: key_prefix is never rewritten (§4.1)"
    );
    assert_eq!(
        head.key_number, before.key_number,
        "update_kind_keeps_key_and_project: key_number is never rewritten (§4.1)"
    );
    assert_eq!(
        head.key, before.key,
        "update_kind_keeps_key_and_project: the key is never rewritten (§4.1)"
    );
    assert_eq!(
        head.project_id, before.project_id,
        "update_kind_keeps_key_and_project: an edit never moves an item between projects"
    );

    let cross = store
        .update_item(
            head.id,
            head.version,
            ItemPatch {
                kind_id: Some(ids::KIND_AGY_FEAT),
                ..title_patch(&head.title, "edited")
            },
        )
        .await;
    assert!(
        matches!(cross, Err(StoreError::Constraint(_))),
        "update_kind_keeps_key_and_project: a kind of another project is refused, got {cross:?}"
    );
}

/// A second edit at a stale version is refused with both sides and the ancestor (§4.2).
pub(super) async fn update_cas_diverged<S: WriteStore>(store: &S) {
    let before = store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("update_cas_diverged: read must not fail")
        .expect("update_cas_diverged: the fixture item exists");
    let stale = before.version;

    let first = store
        .update_item(before.id, stale, title_patch("Theirs", "edited"))
        .await
        .expect("update_cas_diverged: the first update must not fail");
    assert!(
        matches!(first, UpdateOutcome::Updated(_)),
        "update_cas_diverged: first update lands"
    );

    let second = store
        .update_item(before.id, stale, title_patch("Mine", "edited"))
        .await
        .expect("update_cas_diverged: the second update must not fail");
    let UpdateOutcome::Diverged { head, ancestor } = second else {
        panic!("update_cas_diverged: an edit from a stale version must diverge")
    };

    assert_eq!(head.version, stale + 1, "update_cas_diverged: head version");
    assert_eq!(
        head.title, "Theirs",
        "update_cas_diverged: head is the committed edit"
    );
    assert_eq!(
        ancestor.version, stale,
        "update_cas_diverged: ancestor version"
    );
    assert_eq!(
        ancestor.item_id, before.id,
        "update_cas_diverged: ancestor item"
    );
    assert_eq!(
        ancestor.title, before.title,
        "update_cas_diverged: ancestor is the pre-edit title"
    );
}

/// MOD-13 milestone 2 D10 (A10): the four spec columns the item form edits beyond title and body
/// land on the head, and an explicit `Some(None)` clears the graph back to the kind default (§4.2,
/// §7.2). Asserted on the head: `item_revision` keeps title, body and tags only.
pub(super) async fn update_spec_columns_roundtrip<S: WriteStore>(store: &S) {
    const CASE: &str = "update_spec_columns_roundtrip";
    let before = store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("update_spec_columns_roundtrip: read must not fail")
        .expect("update_spec_columns_roundtrip: the fixture item exists");
    let paths = vec!["src/**".to_owned(), "web:docs/*.md".to_owned()];
    // Already canonical (sorted, deduplicated), so neither store has anything to rewrite.
    let tags = vec!["docker".to_owned(), "rust".to_owned()];
    assert!(
        before.priority != 7
            && before.touched_paths != paths
            && before.required_tags != tags
            && before.step_graph_id.is_none(),
        "{CASE}: fixture precondition, every column starts somewhere else"
    );

    let set = ItemPatch {
        priority: Some(7),
        touched_paths: Some(paths.clone()),
        required_tags: Some(tags.clone()),
        // A non-override `htui` graph, so Postgres's foreign key holds.
        step_graph_id: Some(Some(ids::GRAPH_HTUI_FEAT)),
        author_id: ids::USER,
        box_id: Some(ids::BOX),
        reason: "edited".to_owned(),
        ..ItemPatch::default()
    };
    let outcome = store
        .update_item(before.id, before.version, set)
        .await
        .expect("update_spec_columns_roundtrip: the setting edit must not fail");
    let UpdateOutcome::Updated(head) = outcome else {
        panic!("{CASE}: the setting edit must match at the head version")
    };
    assert_eq!(head.version, before.version + 1, "{CASE}: version");
    assert_eq!(head.priority, 7, "{CASE}: priority is a covered column");
    assert_eq!(
        head.touched_paths, paths,
        "{CASE}: touched_paths is a covered column"
    );
    assert_eq!(
        head.required_tags, tags,
        "{CASE}: required_tags is a covered column"
    );
    assert_eq!(
        head.step_graph_id,
        Some(ids::GRAPH_HTUI_FEAT),
        "{CASE}: step_graph_id is a covered column"
    );
    assert_eq!(head.title, before.title, "{CASE}: title untouched");
    assert_eq!(head.body, before.body, "{CASE}: body untouched");
    assert_eq!(head.kind_id, before.kind_id, "{CASE}: kind_id untouched");
    assert_eq!(
        head.key, before.key,
        "{CASE}: the key is never rewritten (§4.1)"
    );
    assert_eq!(
        head.project_id, before.project_id,
        "{CASE}: an edit never moves an item between projects"
    );

    let reread = store
        .item(before.id)
        .await
        .expect("update_spec_columns_roundtrip: re-read must not fail")
        .expect("update_spec_columns_roundtrip: the item still exists");
    assert_eq!(reread.version, head.version, "{CASE}: re-read version");
    assert_eq!(reread.priority, head.priority, "{CASE}: re-read priority");
    assert_eq!(
        reread.touched_paths, head.touched_paths,
        "{CASE}: re-read touched_paths"
    );
    assert_eq!(
        reread.required_tags, head.required_tags,
        "{CASE}: re-read required_tags"
    );
    assert_eq!(
        reread.step_graph_id, head.step_graph_id,
        "{CASE}: re-read step_graph_id"
    );

    let clear = ItemPatch {
        step_graph_id: Some(None),
        author_id: ids::USER,
        box_id: Some(ids::BOX),
        reason: "edited".to_owned(),
        ..ItemPatch::default()
    };
    let outcome = store
        .update_item(head.id, head.version, clear)
        .await
        .expect("update_spec_columns_roundtrip: the clearing edit must not fail");
    let UpdateOutcome::Updated(cleared) = outcome else {
        panic!("{CASE}: the clearing edit must match at the head version")
    };
    assert_eq!(
        cleared.step_graph_id, None,
        "{CASE}: Some(None) clears the graph back to the kind default"
    );
    assert_eq!(
        cleared.version,
        head.version + 1,
        "{CASE}: clearing version"
    );
    assert_eq!(cleared.priority, 7, "{CASE}: priority survives the clear");
    assert_eq!(
        cleared.touched_paths, paths,
        "{CASE}: touched_paths survives the clear"
    );
    assert_eq!(
        cleared.required_tags, tags,
        "{CASE}: required_tags survives the clear"
    );
}

/// MOD-13 milestone 3 D9: an edit's `reason` is the revision's, on both stores (ANA-9 §4.2 step 3).
/// No trait reads a revision (plan C9), so the reason is read back as the ancestor of a deliberately
/// stale edit, `status_cas_keeps_version`'s trick.
pub(super) async fn item_edit_reason_lands_in_revision<S: WriteStore>(store: &S) {
    const CASE: &str = "item_edit_reason_lands_in_revision";
    let before = store
        .item(ids::HTUI_ANA_2)
        .await
        .unwrap_or_else(|error| panic!("{CASE}: read must not fail: {error}"))
        .unwrap_or_else(|| panic!("{CASE}: the fixture item exists"));

    let resolution = store
        .update_item(
            before.id,
            before.version,
            title_patch("Resolved", EditReason::DivergenceResolution.as_str()),
        )
        .await
        .unwrap_or_else(|error| panic!("{CASE}: the resolution must not fail: {error}"));
    let UpdateOutcome::Updated(resolved) = resolution else {
        panic!("{CASE}: the resolution lands at the current version")
    };
    assert_eq!(
        resolved.version,
        before.version + 1,
        "{CASE}: the resolution bumps the version"
    );

    let edit = store
        .update_item(before.id, resolved.version, title_patch("After", "edited"))
        .await
        .unwrap_or_else(|error| panic!("{CASE}: the edit must not fail: {error}"));
    let UpdateOutcome::Updated(after) = edit else {
        panic!("{CASE}: the edit lands at the resolution's version")
    };
    assert_eq!(
        after.version,
        resolved.version + 1,
        "{CASE}: the edit bumps the version"
    );

    // Stale at the resolution's version: the ancestor it answers is the resolution's revision.
    let stale = store
        .update_item(before.id, resolved.version, title_patch("Stale", "edited"))
        .await
        .unwrap_or_else(|error| panic!("{CASE}: the stale edit must not fail: {error}"));
    let UpdateOutcome::Diverged { head, ancestor } = stale else {
        panic!("{CASE}: the stale edit must diverge")
    };
    assert_eq!(
        ancestor.version, resolved.version,
        "{CASE}: ancestor version"
    );
    assert_eq!(
        ancestor.reason, "divergence_resolution",
        "{CASE}: the resolution's revision keeps its reason"
    );
    assert_eq!(ancestor.title, "Resolved", "{CASE}: ancestor title");
    assert_eq!(ancestor.author_id, ids::USER, "{CASE}: ancestor author");
    assert_eq!(ancestor.box_id, Some(ids::BOX), "{CASE}: ancestor box");
    assert_eq!(
        head.version, after.version,
        "{CASE}: the stale edit wrote nothing"
    );
    assert_eq!(head.title, "After", "{CASE}: head title");
}

/// A status move is its own compare-and-set: it never bumps `version` (§4.2).
pub(super) async fn status_cas_keeps_version<S: WriteStore>(store: &S) {
    let before = store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("status_cas_keeps_version: read must not fail")
        .expect("status_cas_keeps_version: the fixture item exists");
    assert_eq!(
        before.status,
        Status::Open,
        "status_cas_keeps_version: fixture precondition"
    );

    let moved = store
        .transition(before.id, Status::Open, Status::Blocked)
        .await
        .expect("status_cas_keeps_version: transition must not fail");
    assert!(moved, "status_cas_keeps_version: open -> blocked matches");

    let after = store
        .item(before.id)
        .await
        .expect("status_cas_keeps_version: read must not fail")
        .expect("status_cas_keeps_version: the item still exists");
    assert_eq!(
        after.status,
        Status::Blocked,
        "status_cas_keeps_version: status moved"
    );
    assert_eq!(
        after.version, before.version,
        "status_cas_keeps_version: version unchanged"
    );

    // The same sanctioned pair again: the row has moved on, so `from` is stale while `(from, to)`
    // is still legal (MOD-144: `open <-> blocked`). The staleness is what this leg tests, so the
    // pair must be legal or the guard would pre-empt the compare-and-set with `Constraint`.
    let stale = store
        .transition(before.id, Status::Open, Status::Blocked)
        .await
        .expect("status_cas_keeps_version: transition must not fail");
    assert!(
        !stale,
        "status_cas_keeps_version: a stale `from` is refused even on a legal pair"
    );
    let unmoved = store
        .item(before.id)
        .await
        .expect("status_cas_keeps_version: read must not fail")
        .expect("status_cas_keeps_version: the item still exists");
    assert_eq!(
        unmoved.status,
        Status::Blocked,
        "status_cas_keeps_version: a refused move is a no-op"
    );
    assert_eq!(
        unmoved.closed_at, None,
        "status_cas_keeps_version: transition never touches closed_at (MOD-144)"
    );

    assert!(
        store
            .transition(before.id, Status::Blocked, Status::Open)
            .await
            .expect("status_cas_keeps_version: transition must not fail"),
        "status_cas_keeps_version: blocked -> open matches"
    );
    let reopened = store
        .item(before.id)
        .await
        .expect("status_cas_keeps_version: read must not fail")
        .expect("status_cas_keeps_version: the item still exists");
    assert_eq!(
        reopened.closed_at, None,
        "status_cas_keeps_version: closed_at stays unset"
    );
    assert_eq!(
        reopened.version, before.version,
        "status_cas_keeps_version: no move bumped the version"
    );

    // No revision was written: the edit at the pre-transition version still lands, and the
    // ancestor it leaves behind is still the creation revision.
    let outcome = store
        .update_item(
            before.id,
            before.version,
            title_patch("After the move", "edited"),
        )
        .await
        .expect("status_cas_keeps_version: update must not fail");
    assert!(
        matches!(outcome, UpdateOutcome::Updated(_)),
        "status_cas_keeps_version: the transition left the version line alone"
    );
    let diverged = store
        .update_item(before.id, before.version, title_patch("Mine", "edited"))
        .await
        .expect("status_cas_keeps_version: update must not fail");
    let UpdateOutcome::Diverged { ancestor, .. } = diverged else {
        panic!("status_cas_keeps_version: the stale edit must diverge")
    };
    assert_eq!(
        ancestor.version, before.version,
        "status_cas_keeps_version: ancestor version"
    );
    assert_eq!(
        ancestor.reason, "created",
        "status_cas_keeps_version: the transition wrote no revision"
    );
}

/// Items are never deleted; closing is a status (§4.1).
pub(super) async fn no_delete_path<S: WriteStore>(store: &S) {
    // Close-out is the only way into `closed` (MOD-38 PRD D1), and an `open` item closes as one
    // of the four non-success resolutions (ANA-11 §4.2), so the item closes straight from `open`.
    store
        .close_out(
            ids::HTUI_ANA_2,
            Resolution::Withdrawn,
            None,
            new_document(ids::HTUI_ANA_2, "summary", None),
            &[],
        )
        .await
        .expect("no_delete_path: open closes out as withdrawn");

    let still_there = store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("no_delete_path: read must not fail");
    assert!(
        still_there.is_some(),
        "no_delete_path: a closed item is still readable"
    );

    let filter = ItemFilter {
        statuses: Some(vec![Status::Closed]),
        ..ItemFilter::default()
    };
    let rows = store
        .items(&platform_scope(), &filter)
        .await
        .expect("no_delete_path: list must not fail");
    assert!(
        row_ids(&rows).contains(&ids::HTUI_ANA_2),
        "no_delete_path: a closed item is still listed when the filter asks for closed"
    );
}

/// The link traversal of §7.3: live edges only, both directions, across projects.
pub(super) async fn links_hops_1_vs_2<S: WriteStore>(store: &S) {
    let hop0 = store
        .links(ids::HTUI_FEAT_2, 0)
        .await
        .expect("links_hops_1_vs_2: hops 0 must not fail");
    assert_eq!(
        hop0.nodes.len(),
        1,
        "links_hops_1_vs_2: hops 0 is the root alone"
    );
    assert_eq!(
        hop0.nodes[0].item_id,
        ids::HTUI_FEAT_2,
        "links_hops_1_vs_2: hops 0 root"
    );
    assert_eq!(
        hop0.nodes[0].depth, 0,
        "links_hops_1_vs_2: the root sits at depth 0"
    );
    assert!(
        hop0.edges.is_empty(),
        "links_hops_1_vs_2: hops 0 has no edges"
    );

    let hop1 = store
        .links(ids::HTUI_FEAT_2, 1)
        .await
        .expect("links_hops_1_vs_2: hops 1 must not fail");
    let mut got = hop1
        .nodes
        .iter()
        .map(|node| node.item_id)
        .collect::<Vec<_>>();
    got.sort_unstable();
    let mut want = vec![ids::HTUI_FEAT_2, ids::HTUI_FEAT_1, ids::AGY_FEAT_1];
    want.sort_unstable();
    assert_eq!(got, want, "links_hops_1_vs_2: hops 1 nodes");
    assert_eq!(
        hop1.node(ids::HTUI_FEAT_1).map(|node| node.depth),
        Some(1),
        "links_hops_1_vs_2: the blocked_by target is one hop out"
    );

    let cross = hop1
        .node(ids::AGY_FEAT_1)
        .expect("links_hops_1_vs_2: the cross-project neighbour is here");
    assert_eq!(
        cross.depth, 1,
        "links_hops_1_vs_2: the incoming edge is followed too"
    );
    assert_eq!(
        cross.project_id,
        ids::PROJECT_AGY,
        "links_hops_1_vs_2: a cross-project node carries its own project_id"
    );
    assert_eq!(
        cross.project_slug, "agy",
        "links_hops_1_vs_2: the node is labelled by its project"
    );

    let hop2 = store
        .links(ids::HTUI_FEAT_2, 2)
        .await
        .expect("links_hops_1_vs_2: hops 2 must not fail");
    let mut got2 = hop2
        .nodes
        .iter()
        .map(|node| node.item_id)
        .collect::<Vec<_>>();
    got2.sort_unstable();
    let mut want2 = vec![
        ids::HTUI_FEAT_2,
        ids::HTUI_FEAT_1,
        ids::AGY_FEAT_1,
        ids::HTUI_ANA_1,
        ids::HTUI_FEAT_3,
    ];
    want2.sort_unstable();
    assert_eq!(
        got2, want2,
        "links_hops_1_vs_2: hops 2 adds the second ring"
    );
    assert_eq!(
        hop2.node(ids::HTUI_ANA_1).map(|node| node.depth),
        Some(2),
        "links_hops_1_vs_2: depth of the origin target"
    );
    assert_eq!(
        hop2.node(ids::HTUI_FEAT_3).map(|node| node.depth),
        Some(2),
        "links_hops_1_vs_2: depth of the incoming relates source"
    );

    assert!(
        hop2.node(ids::HTUI_TOOL_1).is_none(),
        "links_hops_1_vs_2: the tombstoned TOOL-1 -> FEAT-1 edge is not traversed"
    );
    assert!(
        !hop2
            .edges
            .iter()
            .any(|edge| edge.from_item_id == ids::HTUI_TOOL_1),
        "links_hops_1_vs_2: a tombstoned edge is never returned"
    );
    assert!(
        hop2.edges
            .iter()
            .any(|edge| edge.from_item_id == ids::HTUI_FEAT_2
                && edge.to_item_id == ids::HTUI_FEAT_1
                && edge.kind == LinkKind::BlockedBy),
        "links_hops_1_vs_2: the blocked_by edge is returned with its kind"
    );
}

/// Every [`ItemFilter`] field, against the fixture's `Platform` workspace.
pub(super) async fn filter_status_project_tags_ready<S: WriteStore>(store: &S) {
    let scope = platform_scope();

    let by_status = store
        .items(
            &scope,
            &ItemFilter {
                statuses: Some(vec![Status::Open]),
                ..ItemFilter::default()
            },
        )
        .await
        .expect("filter_status_project_tags_ready: list must not fail");
    assert_eq!(
        row_ids(&by_status),
        vec![
            ids::HTUI_ANA_1,
            ids::HTUI_ANA_2,
            ids::HTUI_CLEAN_1,
            ids::HTUI_FEAT_1,
            ids::HTUI_FEAT_3,
            ids::HTUI_TOOL_1,
            ids::AGY_ANA_1,
            ids::AGY_FEAT_1,
            ids::AGY_FIX_1,
        ],
        "filter_status_project_tags_ready: statuses (the stored value, MOD-144: every `open` item \
         whatever its runs did), ordered by scope position then key"
    );

    // MOD-144: `states` filters on the derived state, the latest graph run's.
    let by_state = store
        .items(
            &scope,
            &ItemFilter {
                states: Some(vec![ItemState::Open]),
                ..ItemFilter::default()
            },
        )
        .await
        .expect("filter_status_project_tags_ready: list must not fail");
    assert_eq!(
        row_ids(&by_state),
        vec![ids::HTUI_ANA_2, ids::AGY_FEAT_1, ids::AGY_FIX_1],
        "filter_status_project_tags_ready: states [open] keeps the items with no run"
    );
    let by_states = store
        .items(
            &scope,
            &ItemFilter {
                states: Some(vec![
                    ItemState::Done,
                    ItemState::NeedsYou,
                    ItemState::Blocked,
                ]),
                ..ItemFilter::default()
            },
        )
        .await
        .expect("filter_status_project_tags_ready: list must not fail");
    assert_eq!(
        row_ids(&by_states),
        vec![
            ids::HTUI_ANA_1,
            ids::HTUI_FEAT_2,
            ids::HTUI_TOOL_1,
            ids::AGY_ANA_1
        ],
        "filter_status_project_tags_ready: states is a set, rows in the list's own order"
    );

    let by_project = store
        .items(
            &scope,
            &ItemFilter {
                project_ids: Some(vec![ids::PROJECT_AGY]),
                ..ItemFilter::default()
            },
        )
        .await
        .expect("filter_status_project_tags_ready: list must not fail");
    assert_eq!(
        row_ids(&by_project),
        vec![ids::AGY_ANA_1, ids::AGY_FEAT_1, ids::AGY_FIX_1],
        "filter_status_project_tags_ready: project_ids narrows the scope"
    );

    let by_tag = store
        .items(
            &scope,
            &ItemFilter {
                tags: Some(vec!["rust".to_owned()]),
                ..ItemFilter::default()
            },
        )
        .await
        .expect("filter_status_project_tags_ready: list must not fail");
    assert_eq!(
        row_ids(&by_tag),
        vec![
            ids::HTUI_FEAT_1,
            ids::HTUI_FEAT_2,
            ids::HTUI_FEAT_3,
            ids::AGY_FEAT_1
        ],
        "filter_status_project_tags_ready: tags are matched against required_tags"
    );

    let ready = store
        .items(
            &scope,
            &ItemFilter {
                ready: Some(true),
                ..ItemFilter::default()
            },
        )
        .await
        .expect("filter_status_project_tags_ready: list must not fail");
    assert_eq!(
        row_ids(&ready),
        vec![ids::HTUI_ANA_2, ids::AGY_FEAT_1, ids::AGY_FIX_1],
        "filter_status_project_tags_ready: ready excludes every non-open item"
    );
    assert!(
        !row_ids(&ready).contains(&ids::HTUI_FEAT_2),
        "filter_status_project_tags_ready: FEAT-2 is blocked, and by the running FEAT-1"
    );

    // The blocked_by half of §7.4 on its own: open FEAT-2 up and it is still not ready, because
    // FEAT-1's latest graph run (the rework RUN_4) is running, so FEAT-1 is not released.
    let opened = store
        .transition(ids::HTUI_FEAT_2, Status::Blocked, Status::Open)
        .await
        .expect("filter_status_project_tags_ready: transition must not fail");
    assert!(
        opened,
        "filter_status_project_tags_ready: blocked -> open matches"
    );
    let ready_again = store
        .items(
            &scope,
            &ItemFilter {
                ready: Some(true),
                ..ItemFilter::default()
            },
        )
        .await
        .expect("filter_status_project_tags_ready: list must not fail");
    assert!(
        !row_ids(&ready_again).contains(&ids::HTUI_FEAT_2),
        "filter_status_project_tags_ready: a live blocked_by to an unreleased item blocks (§7.4)"
    );
}

/// Documents are grouped by kind and ascend by version (§5.5, append-only).
pub(super) async fn documents_ordered_by_version<S: WriteStore>(store: &S) {
    let docs = store
        .documents(ids::HTUI_FEAT_1)
        .await
        .expect("documents_ordered_by_version: read must not fail");
    let shape = docs
        .iter()
        .map(|doc| (doc.kind.as_str(), doc.version))
        .collect::<Vec<_>>();
    assert_eq!(
        shape,
        vec![("plan", 1), ("plan", 2), ("prd", 1)],
        "documents_ordered_by_version: ordered by (kind, version)"
    );
    assert!(
        docs.iter().all(|doc| doc.item_id == ids::HTUI_FEAT_1),
        "documents_ordered_by_version: only the item's own documents"
    );
    assert!(
        docs.iter().any(|doc| doc.produced_by_step_id.is_some()),
        "documents_ordered_by_version: a step-produced document is distinguishable"
    );
    assert!(
        docs.iter().any(|doc| doc.produced_by_step_id.is_none()),
        "documents_ordered_by_version: a hand-written document is distinguishable"
    );
}

/// Notes ascend by `created_at` and the order is stable (§5.5, append-only).
pub(super) async fn notes_ordered_by_created_at<S: WriteStore>(store: &S) {
    let notes = store
        .notes(ids::HTUI_FEAT_1)
        .await
        .expect("notes_ordered_by_created_at: read must not fail");
    assert_eq!(
        notes.iter().map(|note| note.id).collect::<Vec<_>>(),
        vec![ids::NOTE_1, ids::NOTE_2],
        "notes_ordered_by_created_at: ascending"
    );
    assert!(
        notes
            .windows(2)
            .all(|pair| pair[0].created_at <= pair[1].created_at),
        "notes_ordered_by_created_at: created_at never decreases"
    );

    let again = store
        .notes(ids::HTUI_FEAT_1)
        .await
        .expect("notes_ordered_by_created_at: read must not fail");
    assert_eq!(
        notes, again,
        "notes_ordered_by_created_at: stable across reads"
    );
}

/// A step's replay log is ordered by `seq`, and an uncached step reads as `None` (§4.3, §7.5).
pub(super) async fn events_ordered_by_seq<S: WriteStore>(store: &S) {
    let events = store
        .step_events(ids::STEP_PLAN)
        .await
        .expect("events_ordered_by_seq: read must not fail")
        .expect("events_ordered_by_seq: the plan step has a cached log");
    assert_eq!(
        events.iter().map(|event| event.seq).collect::<Vec<_>>(),
        (0..8).collect::<Vec<i32>>(),
        "events_ordered_by_seq: seq 0..7 in order"
    );
    assert_eq!(
        events[0].kind,
        EventKind::Prompt,
        "events_ordered_by_seq: seq 0 is the prompt"
    );
    assert_eq!(
        events[0].role,
        EventRole::Htui,
        "events_ordered_by_seq: htui assembles the prompt"
    );
    assert_eq!(
        events[0].turn, 0,
        "events_ordered_by_seq: the prompt opens turn 0"
    );
    assert!(
        events
            .iter()
            .all(|event| event.run_step_id == ids::STEP_PLAN),
        "events_ordered_by_seq: only the step's own events"
    );
    assert_eq!(
        events[3].tool_call_id, events[4].tool_call_id,
        "events_ordered_by_seq: a tool_result carries its call's tool_call_id (§4.3)"
    );
    assert!(
        events.iter().all(|event| event.raw.is_none()),
        "events_ordered_by_seq: keep_raw_events is off in the fixture"
    );

    let uncached = store
        .step_events(StepId::new())
        .await
        .expect("events_ordered_by_seq: read must not fail");
    assert!(
        uncached.is_none(),
        "events_ordered_by_seq: an uncached step is None, not an error"
    );
}

/// A revision author must name a real `app_user` row: the nil UUID that `UserId::default()`
/// yields is refused on both write paths (§5.5 `author_id REFERENCES app_user(id)`).
pub(super) async fn nil_author_rejected<S: WriteStore>(store: &S) {
    let minted = store
        .mint_item(NewItem {
            created_by: UserId::default(),
            ..new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "no author")
        })
        .await;
    assert!(
        matches!(minted, Err(StoreError::Constraint(_))),
        "nil_author_rejected: a mint without a known author is refused, got {minted:?}"
    );

    // The refused mint consumed no key number: a §4.1 counter only moves for a mint that lands.
    let landed = store
        .mint_item(new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "authored"))
        .await
        .expect("nil_author_rejected: an authored mint must succeed");
    assert_eq!(
        landed.key, "FEAT-4",
        "nil_author_rejected: the refused mint left the counter alone"
    );

    let before = store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("nil_author_rejected: read must not fail")
        .expect("nil_author_rejected: the fixture item exists");
    let edited = store
        .update_item(
            before.id,
            before.version,
            ItemPatch {
                author_id: UserId::default(),
                ..title_patch("Retitled", "edited")
            },
        )
        .await;
    assert!(
        matches!(edited, Err(StoreError::Constraint(_))),
        "nil_author_rejected: an edit without a known author is refused, got {edited:?}"
    );

    let after = store
        .item(before.id)
        .await
        .expect("nil_author_rejected: read must not fail")
        .expect("nil_author_rejected: the item still exists");
    assert_eq!(
        after.version, before.version,
        "nil_author_rejected: the refused edit left no half-applied change"
    );
    assert_eq!(
        after.title, before.title,
        "nil_author_rejected: the refused edit wrote no field"
    );
}

// ------------------------------------------------------------------------------------------
// MOD-2 (plan D3, D4, D15): the five write paths the driver records through.
//
// Every assertion below goes through [`WriteStore`] / [`ReadStore`] alone, which is what the
// suite is for. Three of the six methods write columns no §6.1 read returns - `run_step.usage`,
// `run_step.prompt_digest` and the `agent` / `agent_box` rows, which `agents()` answers *inherently*
// rather than through `ReadStore` (D3) - so the cases pin the *rules* (idempotence, ordering,
// uniqueness, refusals) and the per-backend tests pin the *column values*:
// `crates/htui-store/tests/pg_criteria.rs` reads them back in SQL and `store::mem`'s own unit tests
// read them out of `State`. D15(a) defers a `ReadStore`-shaped suite to milestone 9; adding a read
// method here to make a case observable is exactly what that ruling forbids.
// ------------------------------------------------------------------------------------------

/// One `assistant_text` row for `step` at `seq`, in the §4.3 payload shape.
pub(super) fn chat_event(step: StepId, seq: i32) -> SessionEvent {
    SessionEvent {
        run_step_id: step,
        seq,
        turn: 0,
        kind: EventKind::AssistantText,
        role: EventRole::Agent,
        tool_call_id: None,
        payload: json!({ "text": format!("chunk {seq}") }),
        raw: None,
        at: Utc::now(),
    }
}

/// A registry row with the given id and name; every other column is a legal §5.7 value.
pub(super) fn test_agent(id: AgentId, name: &str, model: &str) -> Agent {
    let now = Utc::now();
    Agent {
        id,
        name: name.to_owned(),
        transport: Transport::Cli,
        launch: json!({ "command": "tester", "args": [], "env": {} }),
        models: vec![model.to_owned()],
        default_model: Some(model.to_owned()),
        billing: Billing::PerToken,
        enabled: true,
        settings: json!({ "cli": { "stream": "fake" } }),
        created_at: now,
        updated_at: now,
    }
}

/// `append_events` is idempotent on `(run_step_id, seq)`, returns the number of rows it actually
/// inserted, orders by `seq` on the way out, and refuses a step that does not exist (§4.3, D3).
pub(super) async fn append_events_idempotent_and_ordered<S: WriteStore>(store: &S) {
    let step = ids::STEP_IMPL;
    assert!(
        store
            .step_events(step)
            .await
            .expect("append_events_idempotent_and_ordered: read must not fail")
            .is_none(),
        "append_events_idempotent_and_ordered: the fixture caches no log for the implement step"
    );

    let first: Vec<SessionEvent> = (0..5).map(|seq| chat_event(step, seq)).collect();
    assert_eq!(
        store
            .append_events(StepFence::Unleased, &first)
            .await
            .expect("append_events_idempotent_and_ordered: the first append must land"),
        5,
        "append_events_idempotent_and_ordered: five new rows are five inserts"
    );

    // The same five plus two more: the primary key swallows the replay and only the new pair lands.
    let mut again = first.clone();
    again.push(chat_event(step, 5));
    again.push(chat_event(step, 6));
    assert_eq!(
        store
            .append_events(StepFence::Unleased, &again)
            .await
            .expect("append_events_idempotent_and_ordered: the replay must not fail"),
        2,
        "append_events_idempotent_and_ordered: a replayed row is skipped, not counted (§4.3)"
    );

    let events = store
        .step_events(step)
        .await
        .expect("append_events_idempotent_and_ordered: read must not fail")
        .expect("append_events_idempotent_and_ordered: the step now has a log");
    assert_eq!(
        events.iter().map(|event| event.seq).collect::<Vec<i32>>(),
        (0..7).collect::<Vec<i32>>(),
        "append_events_idempotent_and_ordered: seq 0..7 in order, no duplicate"
    );
    assert_eq!(
        events[0].payload,
        json!({ "text": "chunk 0" }),
        "append_events_idempotent_and_ordered: the replay did not overwrite the first write"
    );

    // A step that does not exist is a constraint violation, and the whole batch is refused: the
    // statement is one `INSERT`, so a bad row cannot leave the good ones behind (§5.8 FK).
    let orphan = StepId::new();
    let mixed = vec![chat_event(step, 7), chat_event(orphan, 0)];
    let refused = store.append_events(StepFence::Unleased, &mixed).await;
    assert!(
        matches!(refused, Err(StoreError::Constraint(_))),
        "append_events_idempotent_and_ordered: an unknown run_step_id is refused, got {refused:?}"
    );
    let after = store
        .step_events(step)
        .await
        .expect("append_events_idempotent_and_ordered: read must not fail")
        .expect("append_events_idempotent_and_ordered: the step still has its log");
    assert_eq!(
        after.len(),
        7,
        "append_events_idempotent_and_ordered: a refused batch writes none of its rows"
    );

    assert_eq!(
        store
            .append_events(StepFence::Unleased, &[])
            .await
            .expect("append_events_idempotent_and_ordered: an empty batch must not fail"),
        0,
        "append_events_idempotent_and_ordered: an empty batch inserts nothing"
    );
}

/// `set_step_usage` writes `run_step.usage` every time and `run_step.prompt_digest` only when the
/// caller supplies one; an unknown step is [`StoreError::NotFound`] (ANA-4 §4.1, D15(b)).
///
/// Neither column is readable through §6.1, so the values are asserted per backend: `store::mem`'s
/// `set_step_usage_writes_usage_every_time_and_the_digest_only_when_supplied` and
/// `pg_criteria.rs::set_step_usage_keeps_the_digest_a_none_call_does_not_supply`, each of which
/// makes both writes below and then reads the two columns back. The names are checked by
/// `every_cross_referenced_test_name_exists` in this module's `tests`.
pub(super) async fn set_step_usage_writes_usage_and_digest<S: WriteStore>(store: &S) {
    let step = ids::STEP_IMPL;
    store
        .set_step_usage(
            StepFence::Unleased,
            step,
            json!({ "input_tokens": 10, "output_tokens": 20 }),
            Some("9f8e7d".to_owned()),
        )
        .await
        .expect("set_step_usage_writes_usage_and_digest: the first write must land");
    store
        .set_step_usage(
            StepFence::Unleased,
            step,
            json!({ "input_tokens": 30 }),
            None,
        )
        .await
        .expect("set_step_usage_writes_usage_and_digest: a digest-free write must land");

    let unknown = store
        .set_step_usage(StepFence::Unleased, StepId::new(), json!({}), None)
        .await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "set_step_usage_writes_usage_and_digest: an unknown step is NotFound, got {unknown:?}"
    );
}

/// `start_chat_run` mints the `run` / `run_step` pair a free-standing chat records into, is a
/// no-op on replay, leaves every item's run list alone, and `finish_chat_run` closes both rows
/// (plan D4).
pub(super) async fn start_chat_run_mints_chat_rows<S: WriteStore>(store: &S) {
    use crate::model::run::{CHAT_PHASE, EDIT_HELP_PHASE};

    let before = store
        .runs(ids::HTUI_FEAT_1)
        .await
        .expect("start_chat_run_mints_chat_rows: read must not fail");

    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );

    // Nothing to record into yet: the step row is what the event FK points at.
    let early = store
        .append_events(StepFence::Unleased, &[chat_event(chat.step_id, 0)])
        .await;
    assert!(
        matches!(early, Err(StoreError::Constraint(_))),
        "start_chat_run_mints_chat_rows: no step exists before the mint, got {early:?}"
    );

    store
        .start_chat_run(&chat)
        .await
        .expect("start_chat_run_mints_chat_rows: the mint must land");
    let steps = store
        .run_steps(chat.run_id)
        .await
        .expect("start_chat_run_mints_chat_rows: read must not fail");
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.id, step.phase_name.as_str()))
            .collect::<Vec<_>>(),
        vec![(chat.step_id, CHAT_PHASE)],
        "start_chat_run_mints_chat_rows: a chat's one step carries the chat phase"
    );
    let rows: Vec<SessionEvent> = (0..3).map(|seq| chat_event(chat.step_id, seq)).collect();
    assert_eq!(
        store
            .append_events(StepFence::Unleased, &rows)
            .await
            .expect("start_chat_run_mints_chat_rows: the chat's events must land"),
        3,
        "start_chat_run_mints_chat_rows: the minted step accepts events"
    );

    // `ON CONFLICT (id) DO NOTHING` on both rows: a second start is a no-op, not a duplicate-key
    // error and not a truncation of what the first one recorded (D4).
    store
        .start_chat_run(&chat)
        .await
        .expect("start_chat_run_mints_chat_rows: a replayed mint must not fail");
    assert_eq!(
        store
            .step_events(chat.step_id)
            .await
            .expect("start_chat_run_mints_chat_rows: read must not fail")
            .expect("start_chat_run_mints_chat_rows: the chat step has a log")
            .len(),
        3,
        "start_chat_run_mints_chat_rows: the replayed mint left the recorded rows alone"
    );

    // `item_id` is NULL, so a chat never shows up under an item (§5.8).
    assert_eq!(
        store
            .runs(ids::HTUI_FEAT_1)
            .await
            .expect("start_chat_run_mints_chat_rows: read must not fail"),
        before,
        "start_chat_run_mints_chat_rows: a chat run belongs to no item"
    );

    store
        .finish_chat_run(chat.run_id, chat.step_id, RunStatus::Done, Utc::now())
        .await
        .expect("start_chat_run_mints_chat_rows: the close must land");

    let missing = store
        .finish_chat_run(RunId::new(), StepId::new(), RunStatus::Done, Utc::now())
        .await;
    assert!(
        matches!(missing, Err(StoreError::NotFound { entity: "run", .. })),
        "start_chat_run_mints_chat_rows: closing an unknown run is NotFound, got {missing:?}"
    );

    // `RunStatus` and `StepStatus` share only `done | failed | cancelled`; a live status has no
    // `run_step` counterpart, so it is refused rather than half-written (D4).
    let live = store
        .finish_chat_run(chat.run_id, chat.step_id, RunStatus::Queued, Utc::now())
        .await;
    assert!(
        matches!(live, Err(StoreError::Constraint(_))),
        "start_chat_run_mints_chat_rows: a non-terminal finish status is refused, got {live:?}"
    );

    // MOD-55 plan P5: an editor's help turn is the same pair, marked by its step's phase name
    // (amendment A-10 extends this case rather than adding one).
    let help = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        None,
    )
    .for_edit_help();
    store
        .start_chat_run(&help)
        .await
        .expect("start_chat_run_mints_chat_rows: the help mint must land");
    let run = store
        .run(help.run_id)
        .await
        .expect("start_chat_run_mints_chat_rows: read must not fail")
        .expect("start_chat_run_mints_chat_rows: the help run exists");
    assert_eq!(
        (run.kind, run.item_id),
        (RunKind::Chat, None),
        "start_chat_run_mints_chat_rows: a help turn is still a free-standing chat run"
    );
    let steps = store
        .run_steps(help.run_id)
        .await
        .expect("start_chat_run_mints_chat_rows: read must not fail");
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.id, step.phase_name.as_str()))
            .collect::<Vec<_>>(),
        vec![(help.step_id, EDIT_HELP_PHASE)],
        "start_chat_run_mints_chat_rows: a help turn's step carries the edit_help phase"
    );
    store
        .finish_chat_run(help.run_id, help.step_id, RunStatus::Done, Utc::now())
        .await
        .expect("start_chat_run_mints_chat_rows: the help close must land");
    let steps = store
        .run_steps(help.run_id)
        .await
        .expect("start_chat_run_mints_chat_rows: read must not fail");
    assert_eq!(
        steps
            .iter()
            .map(|step| (step.phase_name.as_str(), step.status))
            .collect::<Vec<_>>(),
        vec![(EDIT_HELP_PHASE, StepStatus::Done)],
        "start_chat_run_mints_chat_rows: finish_chat_run closes a help turn like any chat"
    );
}

/// `upsert_agent` keys on `agent.id` and keeps `agent.name` unique (§5.7 `name TEXT NOT NULL
/// UNIQUE`): a second write of the same id is an update, a second id under a taken name is refused.
///
/// Since MOD-40 plan D5 the write answers the row it stored, so the update-in-place and the kept
/// `created_at` are asserted here; `pg_criteria.rs::upsert_agent_updates_in_place_and_keeps_created_at`
/// keeps the registry read-back as a second reader.
pub(super) async fn upsert_agent_by_id_name_unique<S: WriteStore>(store: &S) {
    const CASE: &str = "upsert_agent_by_id_name_unique";
    let id = AgentId::new();
    let first = applied(
        CASE,
        store
            .upsert_agent(&test_agent(id, "tester", "small"), None)
            .await
            .expect("upsert_agent_by_id_name_unique: the insert must land"),
    );

    // Same id, different columns: an update in place, not a duplicate-key refusal.
    let second = applied(
        CASE,
        store
            .upsert_agent(&test_agent(id, "tester", "large"), Some(first.updated_at))
            .await
            .expect("upsert_agent_by_id_name_unique: the update must land"),
    );
    assert_eq!(
        second.models,
        ["large"],
        "{CASE}: the second write updated the row in place"
    );
    assert_eq!(
        second.created_at, first.created_at,
        "{CASE}: and kept the creation stamp the insert wrote"
    );

    let stolen = store
        .upsert_agent(&test_agent(AgentId::new(), "tester", "small"), None)
        .await;
    assert!(
        matches!(stolen, Err(StoreError::Constraint(_))),
        "upsert_agent_by_id_name_unique: a second id under a taken name is refused, got {stolen:?}"
    );

    let seeded = store
        .upsert_agent(&test_agent(AgentId::new(), "claude", "small"), None)
        .await;
    assert!(
        matches!(seeded, Err(StoreError::Constraint(_))),
        "upsert_agent_by_id_name_unique: the fixture's own names are taken too, got {seeded:?}"
    );

    // The refused writes left the row that did land alone: it still answers to its own id.
    applied(
        CASE,
        store
            .upsert_agent(
                &test_agent(id, "tester", "largest"),
                Some(second.updated_at),
            )
            .await
            .expect("upsert_agent_by_id_name_unique: the row is still updatable by its id"),
    );
}

/// `upsert_agent_box` keys on the composite primary key `(agent_id, box_id)` and needs both
/// referents to exist (§5.7).
///
/// The `probe` snapshot (`docs/ANA-4.md` §4.6, MOD-2 D44) rides the same three writes: it lands on
/// the insert, a second upsert replaces it, and a third clears it with `None`. Only the writes are
/// asserted here - [`WriteStore`] has no registry read, so the read-back lives where a concrete
/// store can be named (`MemStore`'s `agents_join_this_box_only` and `pg_criteria.rs`).
pub(super) async fn upsert_agent_box_by_pk<S: WriteStore>(store: &S) {
    let row = AgentBox {
        agent_id: ids::AGENT_CLAUDE,
        box_id: ids::BOX,
        enabled: true,
        version: Some("1.2.3".to_owned()),
        path: Some("/usr/bin/claude".to_owned()),
        probed_at: Some(Utc::now()),
        quota: Some(json!({ "remaining": 100 })),
        quota_at: Some(Utc::now()),
        updated_at: Utc::now(),
        probe: Some(json!({ "status": "ready", "source": "probe" })),
    };
    store
        .upsert_agent_box(&row)
        .await
        .expect("upsert_agent_box_by_pk: the insert must land");

    store
        .upsert_agent_box(&AgentBox {
            enabled: false,
            version: Some("1.3.0".to_owned()),
            quota: None,
            quota_at: None,
            probe: Some(json!({ "status": "unauthenticated", "source": "probe" })),
            ..row.clone()
        })
        .await
        .expect("upsert_agent_box_by_pk: the same primary key is an update, not a duplicate");

    store
        .upsert_agent_box(&AgentBox {
            probe: None,
            ..row.clone()
        })
        .await
        .expect("upsert_agent_box_by_pk: a `None` probe clears the column, it does not refuse");

    let orphan = store
        .upsert_agent_box(&AgentBox {
            agent_id: AgentId::new(),
            ..row
        })
        .await;
    assert!(
        matches!(orphan, Err(StoreError::Constraint(_))),
        "upsert_agent_box_by_pk: a row for an unknown agent is refused, got {orphan:?}"
    );
}

/// `set_agent_box_quota` writes the two quota columns of an **existing** row and refuses a key it
/// does not hold (MOD-2 plan D67).
///
/// The narrow setter has no insert path: a row that has never been probed has no columns to latch
/// into, so an unknown `(agent_id, box_id)` is
/// [`StoreError::NotFound`], never a silent no-op and never a fresh row. What the write leaves
/// alone - `probe` above all - is asserted where a concrete store can be named and read back
/// (`mem.rs::set_agent_box_quota_leaves_probe_and_version_alone` and
/// `pg_criteria.rs::set_agent_box_quota_leaves_probe_byte_identical`), because [`WriteStore`]
/// carries no registry read.
pub(super) async fn set_agent_box_quota_updates_two_columns_or_not_found<S: WriteStore>(store: &S) {
    store
        .upsert_agent_box(&AgentBox {
            agent_id: ids::AGENT_CLAUDE,
            box_id: ids::BOX,
            enabled: true,
            version: Some("1.2.3".to_owned()),
            path: Some("/usr/bin/claude".to_owned()),
            probed_at: Some(Utc::now()),
            quota: None,
            quota_at: None,
            updated_at: Utc::now(),
            probe: Some(json!({ "status": "ready", "source": "probe" })),
        })
        .await
        .expect("set_agent_box_quota_updates_two_columns_or_not_found: the probed row must land");

    assert!(
        store
            .set_agent_box_quota(
                ids::AGENT_CLAUDE,
                ids::BOX,
                json!({ "source": "none", "spend": { "session_micros": 7, "currency": "USD" } }),
                Utc::now(),
            )
            .await
            .expect(
                "set_agent_box_quota_updates_two_columns_or_not_found: the latch lands on a row"
            ),
        "set_agent_box_quota_updates_two_columns_or_not_found: a first latch writes"
    );

    let missing = store
        .set_agent_box_quota(
            AgentId::new(),
            ids::BOX,
            json!({ "source": "none" }),
            Utc::now(),
        )
        .await;
    assert!(
        matches!(
            missing,
            Err(StoreError::NotFound {
                entity: "agent_box",
                ..
            })
        ),
        "set_agent_box_quota_updates_two_columns_or_not_found: an unprobed row has nothing to \
         latch into, got {missing:?}"
    );
}

/// `upsert_agent_box` neither sets nor clears `quota` / `quota_at`: since MOD-2 plan D74 the two
/// columns are [`WriteStore::set_agent_box_quota`]'s alone.
///
/// This case pins the **sharp edge** the design keeps: an [`AgentBox`] still *carries* both
/// fields, and handing an upsert a populated `quota` is neither an error nor a write. It is
/// accepted and ignored, on the insert path and on the conflict path alike, so a probe that read a
/// row seconds ago cannot write a stale allowance back over a latch that landed in between - the
/// lost update D74 exists to remove.
///
/// What the *stored* values then are is asserted where a store can be read back, because
/// [`WriteStore`] carries no `agent_box` read: `mem.rs::upsert_agent_box_cannot_write_the_quota_columns`
/// in-module, and `pg_criteria.rs::an_upsert_can_neither_set_nor_clear_the_quota_columns` with a
/// raw `SELECT`. That one has to be SQL-level: the thing being removed is an `EXCLUDED.quota`
/// line, and no trait call can see it.
pub(super) async fn upsert_agent_box_cannot_write_quota<S: WriteStore>(store: &S) {
    let probed = AgentBox {
        agent_id: ids::AGENT_CLAUDE,
        box_id: ids::BOX,
        enabled: true,
        version: Some("1.2.3".to_owned()),
        path: Some("/usr/bin/claude".to_owned()),
        probed_at: Some(Utc::now()),
        // The insert path: a probe seeding an allowance it never observed. Accepted, not written.
        quota: Some(json!({ "invented": "by the probe" })),
        quota_at: Some(Utc::now()),
        updated_at: Utc::now(),
        probe: Some(json!({ "status": "ready", "source": "probe" })),
    };
    store.upsert_agent_box(&probed).await.expect(
        "upsert_agent_box_cannot_write_quota: an `AgentBox` carrying a quota is not an error - the \
         column is simply not in the INSERT list",
    );

    // The latch is the only writer, and it finds the row the upsert inserted.
    store
        .set_agent_box_quota(
            ids::AGENT_CLAUDE,
            ids::BOX,
            json!({ "source": "acp_meta_rate_limit", "spend": { "session_micros": 351 } }),
            Utc::now(),
        )
        .await
        .expect("upsert_agent_box_cannot_write_quota: the latch lands");

    // The conflict path, twice: a re-probe carrying a *different* document, then one carrying
    // `None`. Neither is a write, so neither can discard the latch above.
    store
        .upsert_agent_box(&AgentBox {
            version: Some("1.3.0".to_owned()),
            quota: Some(json!({ "stale": "read before the latch" })),
            quota_at: None,
            ..probed.clone()
        })
        .await
        .expect(
            "upsert_agent_box_cannot_write_quota: a re-probe carrying a stale quota is accepted \
             and ignored, not refused",
        );
    store
        .upsert_agent_box(&AgentBox {
            quota: None,
            quota_at: None,
            ..probed.clone()
        })
        .await
        .expect(
            "upsert_agent_box_cannot_write_quota: nor does a `None` quota clear the column the \
             way a `None` probe clears its own",
        );

    // The row is still one row under one key, and still latchable: the upserts updated it rather
    // than replacing or removing it.
    store
        .set_agent_box_quota(
            ids::AGENT_CLAUDE,
            ids::BOX,
            json!({ "source": "none" }),
            Utc::now(),
        )
        .await
        .expect(
            "upsert_agent_box_cannot_write_quota: the latch still finds the row after two upserts",
        );
}

/// MOD-23 (plan D242, blueprint D249): `set_agent_box_enabled`, the per-box switch. It writes an
/// absent pair bare, switches an existing pair off and back on, re-derives `enabled` from the
/// stored probe when switching on (a status-less probe is not ready and is not an error), and
/// refuses an unknown agent or box with `Constraint`. What the switch leaves alone, and that an
/// upsert cannot undo it, is read back where a concrete store can be named
/// (`mem.rs::a_switched_off_row_stays_off_under_an_upsert_that_says_enabled` and
/// `pg_criteria.rs::a_switched_off_row_survives_a_re_probe_on_postgres`), because [`WriteStore`]
/// has no registry read.
pub(super) async fn set_agent_box_enabled_switches_one_row_or_refuses<S: WriteStore>(store: &S) {
    const CASE: &str = "set_agent_box_enabled_switches_one_row_or_refuses";

    // The demo holds no `agent_box` row (blueprint F-19), so this pair is absent: the switch
    // writes it rather than refusing it.
    store
        .set_agent_box_enabled(ids::AGENT_AGY, ids::BOX, false)
        .await
        .expect(CASE);

    // A probe still lands on a switched-off row; it only cannot turn it back on.
    let probed = AgentBox {
        agent_id: ids::AGENT_AGY,
        box_id: ids::BOX,
        enabled: true,
        version: Some("0.9.0".to_owned()),
        path: Some("/usr/bin/agy".to_owned()),
        probed_at: Some(Utc::now()),
        quota: None,
        quota_at: None,
        updated_at: Utc::now(),
        probe: Some(json!({ "status": "ready", "source": "probe" })),
    };
    store.upsert_agent_box(&probed).await.expect(CASE);

    // An existing pair, on and then off.
    store
        .set_agent_box_enabled(ids::AGENT_AGY, ids::BOX, true)
        .await
        .expect(CASE);
    store
        .set_agent_box_enabled(ids::AGENT_AGY, ids::BOX, false)
        .await
        .expect(CASE);

    // D249: a probe document without `status` switched on is "not ready", not a NOT NULL
    // violation (`true AND NULL` on Postgres without the `COALESCE`).
    store
        .upsert_agent_box(&AgentBox {
            probe: Some(json!({ "source": "probe" })),
            ..probed
        })
        .await
        .expect(CASE);
    let status_less = store
        .set_agent_box_enabled(ids::AGENT_AGY, ids::BOX, true)
        .await;
    assert!(
        status_less.is_ok(),
        "{CASE}: switching on over a status-less probe is not an error, got {status_less:?}"
    );

    let unknown_agent = store
        .set_agent_box_enabled(AgentId::new(), ids::BOX, false)
        .await;
    assert!(
        matches!(unknown_agent, Err(StoreError::Constraint(_))),
        "{CASE}: an unknown agent is refused, got {unknown_agent:?}"
    );
    let unknown_box = store
        .set_agent_box_enabled(ids::AGENT_AGY, BoxId::new(), true)
        .await;
    assert!(
        matches!(unknown_box, Err(StoreError::Constraint(_))),
        "{CASE}: an unknown box is refused, got {unknown_box:?}"
    );
}

/// `set_step_prompt` writes `run_step.prompt_digest` and `run_step.trim_record`, both, on an
/// existing step and answers `NotFound` on one that does not exist (`docs/ANA-5.md` §4.4).
///
/// The write is observed through [`ReadStore::runs`], because §6.1 returns neither column: the two
/// fields plan D106 put on `RunStepSummary` — `prompt_tokens` and `trimmed` — are the read seam's
/// whole trace of the record, so this case pins the projection and the write at once. That the
/// **only** columns written are those two is asserted per backend, where the columns can be read
/// back: `mem.rs::set_step_prompt_writes_both_columns` here, and
/// `pg_criteria.rs::set_step_prompt_writes_only_the_digest_and_the_record` for Postgres, which
/// diffs the whole row as `jsonb` either side of the write. The names are checked by
/// `every_cross_referenced_test_name_exists` in this module's `tests`.
///
/// The second write is what makes it an overwrite rather than an append: a re-run of the same step
/// assembles a new prompt, and a record that kept the first `trimmed` would report a trim that no
/// longer happened.
pub(super) async fn set_step_prompt_writes_digest_and_trim<S: WriteStore>(store: &S) {
    let tokens_of = |runs: &[crate::model::RunSummary], step: StepId| {
        runs.iter()
            .flat_map(|run| run.steps.iter())
            .find(|row| row.id == step)
            .map(|row| (row.prompt_tokens, row.trimmed))
    };

    store
        .set_step_prompt(
            StepFence::Unleased,
            ids::STEP_IMPL,
            "9f8e",
            &json!({
                "estimated_after": 34_000,
                "sections": [
                    { "name": "template", "trimmed": false },
                    { "name": "excerpts", "trimmed": true },
                ],
                "v": 1,
            }),
        )
        .await
        .expect("set_step_prompt_writes_digest_and_trim: the first write must land");

    let after_first = store
        .runs(ids::HTUI_FEAT_1)
        .await
        .expect("set_step_prompt_writes_digest_and_trim: the read must not fail");
    assert_eq!(
        tokens_of(&after_first, ids::STEP_IMPL),
        Some((Some(34_000), true)),
        "set_step_prompt_writes_digest_and_trim: estimated_after, and one trimmed section is enough"
    );
    assert_eq!(
        tokens_of(&after_first, ids::STEP_PLAN),
        Some((None, false)),
        "set_step_prompt_writes_digest_and_trim: a step nobody wrote has no figure"
    );

    store
        .set_step_prompt(
            StepFence::Unleased,
            ids::STEP_IMPL,
            "0a1b",
            &json!({ "estimated_after": 12, "sections": [], "v": 1 }),
        )
        .await
        .expect("set_step_prompt_writes_digest_and_trim: the second write must land");
    assert_eq!(
        tokens_of(
            &store
                .runs(ids::HTUI_FEAT_1)
                .await
                .expect("set_step_prompt_writes_digest_and_trim: the second read must not fail"),
            ids::STEP_IMPL,
        ),
        Some((Some(12), false)),
        "set_step_prompt_writes_digest_and_trim: the second record replaces the first, trim and all"
    );

    // `trim_record` is an untyped JSON column, so "the three projections agree" has to hold for
    // documents no assembler would write as well as for the one it does (T68, F-52). Each of
    // these made one backend disagree with `prompt_summary` before T68: the SQL casts raised, and
    // an error is not a projection — it fails the whole Runs read over one bad row.
    //
    // Every shape carries its **expected** pair rather than sharing one hard-coded `(None, false)`
    // (T68, F-52 review, M1). The old shape of this loop could only hold shapes that project to
    // nothing, and "projects to nothing" is exactly the answer a backend gives by accident: a
    // jsonpath that matches the wrong thing and a jsonpath that matches nothing are told apart only
    // by a shape whose right answer is `true`. The `prompt_summary` equality below is kept as the
    // second assertion, so a shape pins the projection against the reference *and* against a
    // literal, and a wrong `prompt_summary` cannot make a wrong backend look right.
    for (label, record, expected) in [
        (
            "a string where a number belongs",
            json!({ "estimated_after": "34000" }),
            (None, false),
        ),
        (
            "a fractional float",
            json!({ "estimated_after": 35_988.5 }),
            (None, false),
        ),
        // The float whose fractional part is zero, which is not the same shape as the one above:
        // it satisfies every numeric predicate an integer does — `floor(v) == v`, in `i32` range —
        // and is still a float, so `Value::as_i64` rejects it. A backend that tests the *value*
        // rather than the *type* admits it and then has `35988.0` to turn into an integer.
        (
            "an integral float",
            json!({ "estimated_after": 35_988.0_f64 }),
            (None, false),
        ),
        (
            "a number past i32",
            json!({ "estimated_after": 3_000_000_000_i64 }),
            (None, false),
        ),
        (
            "a number past -i32",
            json!({ "estimated_after": -3_000_000_000_i64 }),
            (None, false),
        ),
        (
            "sections as an object",
            json!({ "sections": { "a": { "trimmed": true } } }),
            (None, false),
        ),
        // `sections` as the section itself, and `sections` nested one array too deep. Both are
        // `false`: `Value::as_array` refuses the first outright, and the second's one element is an
        // array, whose `trimmed` is absent. They are here because a *lax* jsonpath `$.sections[*]`
        // auto-wraps a non-array and unwraps a nested one, so both used to read `true` on Postgres
        // alone (T68, F-52 review, H2).
        (
            "sections as the section",
            json!({ "sections": { "trimmed": true } }),
            (None, false),
        ),
        (
            "sections nested one array too deep",
            json!({ "sections": [[{ "trimmed": true }]] }),
            (None, false),
        ),
        // The mixed array, the one shape in this loop whose answer is `true`: a projection that
        // walks the elements finds the trimmed one past the scalar, and one that gives up on the
        // first non-object does not. The three agree today and nothing pinned it.
        (
            "a scalar beside a trimmed section",
            json!({ "sections": [5, { "trimmed": true }] }),
            (None, true),
        ),
        (
            "a trimmed that is a string",
            json!({ "sections": [{ "trimmed": "nope" }] }),
            (None, false),
        ),
        (
            "a trimmed that is the integer 1",
            json!({ "sections": [{ "trimmed": 1 }] }),
            (None, false),
        ),
        // `[true]` is not `true`, and it is the third shape lax auto-unwrapping used to admit:
        // `@.trimmed == true` unwrapped the one-element array before comparing (F-90).
        (
            "a trimmed that is a one-element array",
            json!({ "sections": [{ "trimmed": [true] }] }),
            (None, false),
        ),
        (
            "sections of scalars",
            json!({ "sections": [5, "x"] }),
            (None, false),
        ),
        ("an empty record", json!({}), (None, false)),
    ] {
        store
            .set_step_prompt(StepFence::Unleased, ids::STEP_IMPL, "dead", &record)
            .await
            .unwrap_or_else(|error| {
                panic!("set_step_prompt_writes_digest_and_trim: writing {label} must land: {error}")
            });
        let read = store.runs(ids::HTUI_FEAT_1).await.unwrap_or_else(|error| {
            panic!(
                "set_step_prompt_writes_digest_and_trim: {label} must project, not fail the \
                 whole read: {error}"
            )
        });
        assert_eq!(
            tokens_of(&read, ids::STEP_IMPL),
            Some(expected),
            "set_step_prompt_writes_digest_and_trim: {label} projects as {expected:?}"
        );
        assert_eq!(
            tokens_of(&read, ids::STEP_IMPL),
            Some(crate::model::prompt_summary(Some(&record))),
            "set_step_prompt_writes_digest_and_trim: {label} projects as `prompt_summary` does"
        );
    }

    let unknown = store
        .set_step_prompt(StepFence::Unleased, StepId::new(), "9f8e", &json!({}))
        .await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "set_step_prompt_writes_digest_and_trim: an unknown step is NotFound, got {unknown:?}"
    );
}
