//! MOD-150 M1 to M3 link kinds.

use super::*;

// ------------------------------------------------------------------------------------------
// MOD-150 M1: link kinds (plan D2-D7). `parent` and `duplicates` are single-valued, a `parent`
// closes no cycle and makes no chain deeper than `MAX_PARENT_DEPTH`, `implements` links like
// `relates`, `parent` walks upstream, and none of the three gates readiness.
// ------------------------------------------------------------------------------------------

/// MOD-150: a fresh `htui` FEAT item, its id.
pub(super) async fn feat<S: WriteStore>(case: &str, store: &S, title: &str) -> ItemId {
    store
        .mint_item(new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, title))
        .await
        .expect(case)
        .id
}

/// MOD-150 D4: proposes `from --kind--> to` under the unleased fence a run of
/// `agent_step(.., None)` writes under.
pub(super) async fn propose_unleased<S: WriteStore>(
    store: &S,
    from: ItemId,
    kind: LinkKind,
    to: ItemId,
    step: StepId,
) -> Result<crate::model::link::ItemLink, StoreError> {
    store
        .propose_link(
            StepFence::Unleased,
            ProposeLink {
                from,
                to,
                kind,
                step,
            },
        )
        .await
}

/// MOD-150 D4: tombstones `from --kind--> to`, which `step` proposed.
pub(super) async fn withdraw_unleased<S: WriteStore>(
    case: &str,
    store: &S,
    from: ItemId,
    kind: LinkKind,
    to: ItemId,
    step: StepId,
) {
    let row = store
        .withdraw_link(
            StepFence::Unleased,
            WithdrawLink {
                from,
                to,
                kind,
                step,
            },
        )
        .await
        .expect(case);
    assert!(
        row.deleted_at.is_some(),
        "{case}: the withdraw tombstoned {from} {kind} {to}"
    );
}

/// MOD-150 D4: the single-value rule of `kind` (`parent` or `duplicates`) on `HTUI_ANA_2`. A
/// second live `to` is refused with `sentence(from, current)`; the same `to` again is an upsert;
/// after the live one is withdrawn another goes live, and reviving the first one's tombstone
/// while that one is live is refused like an insert.
pub(super) async fn single_valued<S: WriteStore>(
    case: &str,
    store: &S,
    kind: LinkKind,
    sentence: fn(ItemId, ItemId) -> String,
) -> StepId {
    let x = ids::HTUI_ANA_2;
    let (_run, step) = agent_step(case, store, ids::PROJECT_HTUI, x, None).await;

    let first = propose_unleased(store, x, kind, ids::HTUI_FEAT_1, step)
        .await
        .expect(case);
    assert!(
        live_link(case, store, x, ids::HTUI_FEAT_1, kind).await,
        "{case}: the first {kind} link is live"
    );
    let again = propose_unleased(store, x, kind, ids::HTUI_FEAT_1, step)
        .await
        .expect(case);
    assert_eq!(
        (again.created_at, again.deleted_at),
        (first.created_at, None),
        "{case}: the same {kind} again is an upsert of the live row, never a second one"
    );

    constraint_exactly(
        case,
        propose_unleased(store, x, kind, ids::HTUI_FEAT_3, step).await,
        &sentence(x, ids::HTUI_FEAT_1),
        "a second live link of a single-valued kind",
    );
    assert!(
        !live_link(case, store, x, ids::HTUI_FEAT_3, kind).await,
        "{case}: the refused {kind} link wrote nothing"
    );

    withdraw_unleased(case, store, x, kind, ids::HTUI_FEAT_1, step).await;
    propose_unleased(store, x, kind, ids::HTUI_FEAT_3, step)
        .await
        .expect(case);
    assert!(
        live_link(case, store, x, ids::HTUI_FEAT_3, kind).await,
        "{case}: with the first withdrawn, another {kind} link goes live"
    );

    constraint_exactly(
        case,
        propose_unleased(store, x, kind, ids::HTUI_FEAT_1, step).await,
        &sentence(x, ids::HTUI_FEAT_3),
        "reviving a withdrawn link while another of its kind is live",
    );
    assert!(
        !live_link(case, store, x, ids::HTUI_FEAT_1, kind).await,
        "{case}: the refused revival left the tombstone a tombstone"
    );
    step
}

/// MOD-150 D4: an item has at most one live `parent`. The rule binds the kind only: a `relates`
/// to the withdrawn parent is still fine.
pub(super) async fn parent_is_single_valued<S: WriteStore>(store: &S) {
    const CASE: &str = "parent_is_single_valued";
    let step = single_valued(CASE, store, LinkKind::Parent, second_parent).await;
    propose_unleased(
        store,
        ids::HTUI_ANA_2,
        LinkKind::Relates,
        ids::HTUI_FEAT_1,
        step,
    )
    .await
    .expect(CASE);
}

/// MOD-150 D4: an item duplicates at most one live canonical item. A `parent` beside the live
/// `duplicates` link is fine: kinds do not interfere.
pub(super) async fn duplicates_is_single_valued<S: WriteStore>(store: &S) {
    const CASE: &str = "duplicates_is_single_valued";
    let step = single_valued(CASE, store, LinkKind::Duplicates, second_canonical).await;
    propose_unleased(
        store,
        ids::HTUI_ANA_2,
        LinkKind::Parent,
        ids::HTUI_FEAT_1,
        step,
    )
    .await
    .expect(CASE);
    assert!(
        live_link(
            CASE,
            store,
            ids::HTUI_ANA_2,
            ids::HTUI_FEAT_3,
            LinkKind::Duplicates
        )
        .await,
        "{CASE}: the duplicates link stays live beside the parent"
    );
}

/// MOD-150 D4: a `parent` that would make an item its own ancestor is refused, two-long and
/// three-long; the walk follows live links only, so a withdrawn parent closes no cycle (review
/// R1); only `parent` walks, so a `relates` back up is fine.
pub(super) async fn parent_refuses_a_cycle<S: WriteStore>(store: &S) {
    const CASE: &str = "parent_refuses_a_cycle";
    let mut items = Vec::new();
    for title in ["a", "b", "c"] {
        let item = feat(CASE, store, title).await;
        let (_run, step) = agent_step(CASE, store, ids::PROJECT_HTUI, item, None).await;
        items.push((item, step));
    }
    let [(a, step_a), (b, step_b), (c, step_c)] = items[..] else {
        unreachable!("{CASE}: three items")
    };

    propose_unleased(store, a, LinkKind::Parent, b, step_a)
        .await
        .expect(CASE);
    constraint_exactly(
        CASE,
        propose_unleased(store, b, LinkKind::Parent, a, step_b).await,
        &parent_cycle(b, a),
        "b parent a while a parent b",
    );
    assert!(
        !live_link(CASE, store, b, a, LinkKind::Parent).await,
        "{CASE}: the two-long cycle wrote nothing"
    );

    withdraw_unleased(CASE, store, a, LinkKind::Parent, b, step_a).await;
    propose_unleased(store, b, LinkKind::Parent, a, step_b)
        .await
        .unwrap_or_else(|err| {
            panic!("{CASE}: a parent b withdrawn, b parent a closes no cycle: {err:?}")
        });
    withdraw_unleased(CASE, store, b, LinkKind::Parent, a, step_b).await;
    propose_unleased(store, a, LinkKind::Parent, b, step_a)
        .await
        .expect(CASE);

    propose_unleased(store, b, LinkKind::Parent, c, step_b)
        .await
        .expect(CASE);
    constraint_exactly(
        CASE,
        propose_unleased(store, c, LinkKind::Parent, a, step_c).await,
        &parent_cycle(c, a),
        "c parent a under a parent b parent c",
    );
    assert!(
        !live_link(CASE, store, c, a, LinkKind::Parent).await,
        "{CASE}: the three-long cycle wrote nothing"
    );

    propose_unleased(store, c, LinkKind::Relates, a, step_c)
        .await
        .expect(CASE);
}

/// MOD-150 D2: a parent chain holds at most eight items. Attaching a subtree counts its height:
/// a two-high subtree fits under a six-deep chain and not under a seven-deep one, and a
/// three-high subtree of four items fits under a five-deep chain, its size being no part of the
/// sum (review R1).
pub(super) async fn parent_depth_is_at_most_eight<S: WriteStore>(store: &S) {
    const CASE: &str = "parent_depth_is_at_most_eight";
    assert_eq!(MAX_PARENT_DEPTH, 8, "{CASE}: the case is written for eight");
    let mut chain = Vec::new();
    for index in 0..9 {
        let item = feat(CASE, store, &format!("chain {index}")).await;
        let (_run, step) = agent_step(CASE, store, ids::PROJECT_HTUI, item, None).await;
        chain.push((item, step));
    }
    for k in 1..8 {
        propose_unleased(
            store,
            chain[k].0,
            LinkKind::Parent,
            chain[k - 1].0,
            chain[k].1,
        )
        .await
        .unwrap_or_else(|err| panic!("{CASE}: link {k} of the chain: {err:?}"));
    }
    constraint_exactly(
        CASE,
        propose_unleased(store, chain[8].0, LinkKind::Parent, chain[7].0, chain[8].1).await,
        &parent_too_deep(9),
        "a ninth item under a chain of eight",
    );
    assert!(
        !live_link(CASE, store, chain[8].0, chain[7].0, LinkKind::Parent).await,
        "{CASE}: the too-deep link wrote nothing"
    );

    let j1 = feat(CASE, store, "subtree top").await;
    let (_run, step_j1) = agent_step(CASE, store, ids::PROJECT_HTUI, j1, None).await;
    let j2 = feat(CASE, store, "subtree child").await;
    let (_run, step_j2) = agent_step(CASE, store, ids::PROJECT_HTUI, j2, None).await;
    propose_unleased(store, j2, LinkKind::Parent, j1, step_j2)
        .await
        .expect(CASE);
    constraint_exactly(
        CASE,
        propose_unleased(store, j1, LinkKind::Parent, chain[6].0, step_j1).await,
        &parent_too_deep(9),
        "a two-high subtree under the seventh item",
    );
    propose_unleased(store, j1, LinkKind::Parent, chain[5].0, step_j1)
        .await
        .expect(CASE);
    assert!(
        live_link(CASE, store, j1, chain[5].0, LinkKind::Parent).await
            && !live_link(CASE, store, j1, chain[6].0, LinkKind::Parent).await,
        "{CASE}: six plus two is eight, the boundary, and only that link is live"
    );

    let mut wide = Vec::new();
    for title in ["wide top", "wide left", "wide right", "wide grandchild"] {
        let item = feat(CASE, store, title).await;
        let (_run, step) = agent_step(CASE, store, ids::PROJECT_HTUI, item, None).await;
        wide.push((item, step));
    }
    let [
        (top, step_top),
        (left, step_left),
        (right, step_right),
        (low, step_low),
    ] = wide[..]
    else {
        unreachable!("{CASE}: four subtree items")
    };
    for (child, step, parent) in [
        (left, step_left, top),
        (right, step_right, top),
        (low, step_low, left),
    ] {
        propose_unleased(store, child, LinkKind::Parent, parent, step)
            .await
            .expect(CASE);
    }
    propose_unleased(store, top, LinkKind::Parent, chain[4].0, step_top)
        .await
        .unwrap_or_else(|err| {
            panic!("{CASE}: five plus a three-high subtree of four items is eight: {err:?}")
        });
}

/// MOD-150 D4: `implements` follows `relates`' rules: many live per item, an upsert keeps the
/// row and its proposer, reach is checked, and a withdraw tombstones.
pub(super) async fn implements_links_like_relates<S: WriteStore>(store: &S) {
    const CASE: &str = "implements_links_like_relates";
    let x = ids::HTUI_ANA_2;
    let (run, step) = agent_step(CASE, store, ids::PROJECT_HTUI, x, None).await;
    let feat_1 = propose_unleased(store, x, LinkKind::Implements, ids::HTUI_FEAT_1, step)
        .await
        .expect(CASE);
    propose_unleased(store, x, LinkKind::Implements, ids::HTUI_FEAT_3, step)
        .await
        .expect(CASE);
    assert!(
        live_link(CASE, store, x, ids::HTUI_FEAT_1, LinkKind::Implements).await
            && live_link(CASE, store, x, ids::HTUI_FEAT_3, LinkKind::Implements).await,
        "{CASE}: implements is not single-valued"
    );

    let later = store
        .create_step(new_run_step(run, 1, 1, 0))
        .await
        .expect(CASE)
        .id;
    let again = propose_unleased(store, x, LinkKind::Implements, ids::HTUI_FEAT_1, later)
        .await
        .expect(CASE);
    assert_eq!(
        (
            again.created_at,
            again.proposed_by_step_id,
            again.deleted_at
        ),
        (feat_1.created_at, Some(step), None),
        "{CASE}: re-proposing upserts the live row and keeps its proposer"
    );

    constraint_exactly(
        CASE,
        propose_unleased(store, x, LinkKind::Implements, ids::VULKAN_FEAT_1, step).await,
        &link_outside_reach(ids::VULKAN_FEAT_1),
        "an implements link outside the run's reach",
    );

    withdraw_unleased(CASE, store, x, LinkKind::Implements, ids::HTUI_FEAT_3, step).await;
    assert!(
        !live_link(CASE, store, x, ids::HTUI_FEAT_3, LinkKind::Implements).await
            && live_link(CASE, store, x, ids::HTUI_FEAT_1, LinkKind::Implements).await,
        "{CASE}: the withdraw tombstoned one link and left the other"
    );
}

/// MOD-150 D6: the upstream walk follows `parent` like `blocked_by` and `origin`, two hops out;
/// an item reached both as an ancestor and as a blocker appears once, at its minimum depth.
pub(super) async fn upstream_follows_parent<S: WriteStore>(store: &S) {
    const CASE: &str = "upstream_follows_parent";
    let mut items = Vec::new();
    for title in ["child", "parent", "grandparent", "great-grandparent"] {
        items.push(feat(CASE, store, title).await);
    }
    let [c, p, g, gg] = items[..] else {
        unreachable!("{CASE}: four items")
    };
    let mut steps = Vec::new();
    for (from, to) in [(c, p), (p, g), (g, gg)] {
        let (_run, step) = agent_step(CASE, store, ids::PROJECT_HTUI, from, None).await;
        propose_unleased(store, from, LinkKind::Parent, to, step)
            .await
            .expect(CASE);
        steps.push(step);
    }
    let scope = PromptScope::project_only(ids::PROJECT_HTUI);
    let up = async |hops: u8| -> Vec<(ItemId, u8)> {
        store
            .upstream_summaries(c, hops, &scope)
            .await
            .expect(CASE)
            .iter()
            .map(|entry| (entry.item_id, entry.depth))
            .collect()
    };

    assert_eq!(
        up(2).await,
        [(p, 1), (g, 2)],
        "{CASE}: the parent and the grandparent; the great-grandparent is three hops out"
    );
    assert_eq!(up(1).await, [(p, 1)], "{CASE}: one hop is the parent");

    for to in [g, p] {
        propose_unleased(store, c, LinkKind::BlockedBy, to, steps[0])
            .await
            .expect(CASE);
    }
    assert_eq!(
        up(2).await,
        [(p, 1), (g, 1), (gg, 2)],
        "{CASE}: an item reached as an ancestor and as a blocker appears once, at its minimum \
         depth, in canonical order; the great-grandparent is now two hops out, through g"
    );
}

/// MOD-150 D6: `parent`, `duplicates` and `implements` never gate readiness. The control, a
/// `blocked_by` to the same running item, does, so the case can see gating.
pub(super) async fn new_kinds_never_gate_readiness<S: WriteStore>(store: &S) {
    const CASE: &str = "new_kinds_never_gate_readiness";
    let scope = platform_scope();
    let ready = async || {
        row_ids(
            &store
                .items(
                    &scope,
                    &ItemFilter {
                        ready: Some(true),
                        ..ItemFilter::default()
                    },
                )
                .await
                .expect(CASE),
        )
    };
    let states = async || {
        store
            .items(&scope, &ItemFilter::default())
            .await
            .expect(CASE)
    };
    let ready_before = ready().await;
    let states_before = states().await;
    assert_eq!(
        ready_before,
        [ids::HTUI_ANA_2, ids::AGY_FEAT_1, ids::AGY_FIX_1],
        "{CASE}: the fixture's ready items"
    );

    // HTUI_FEAT_1 is running and FEAT_2 blocked: a `blocked_by` to either would gate.
    for (from, project, kind, to) in [
        (
            ids::AGY_FEAT_1,
            ids::PROJECT_AGY,
            LinkKind::Parent,
            ids::HTUI_FEAT_1,
        ),
        (
            ids::AGY_FIX_1,
            ids::PROJECT_AGY,
            LinkKind::Duplicates,
            ids::HTUI_FEAT_2,
        ),
        (
            ids::HTUI_ANA_2,
            ids::PROJECT_HTUI,
            LinkKind::Implements,
            ids::HTUI_FEAT_1,
        ),
    ] {
        let (run, step) = agent_step(CASE, store, project, from, None).await;
        propose_unleased(store, from, kind, to, step)
            .await
            .expect(CASE);
        store
            .finish_run(run, RunStatus::Cancelled, None, seam_clock())
            .await
            .expect(CASE);
    }
    assert_eq!(
        ready().await,
        ready_before,
        "{CASE}: the new kinds leave the ready items alone"
    );
    assert_eq!(
        states().await,
        states_before,
        "{CASE}: the new kinds leave every row and its derived state alone"
    );

    let (run, step) = agent_step(CASE, store, ids::PROJECT_AGY, ids::AGY_FEAT_1, None).await;
    propose_unleased(
        store,
        ids::AGY_FEAT_1,
        LinkKind::BlockedBy,
        ids::HTUI_FEAT_1,
        step,
    )
    .await
    .expect(CASE);
    store
        .finish_run(run, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(CASE);
    assert_eq!(
        ready().await,
        [ids::HTUI_ANA_2, ids::AGY_FIX_1],
        "{CASE}: control: a blocked_by to the running FEAT-1 gates AGY FEAT-1"
    );
}

// ------------------------------------------------------------------------------------------
// MOD-150 M2: close-out records or requires the link (plan D2, D3). A `duplicate` close-out
// needs a live `duplicates` link from the item or names its canonical, a `superseded` one a live
// `supersedes` link to it or names its supersessor; a named link is a person's (no proposer).
// ------------------------------------------------------------------------------------------

/// MOD-150 M2: [`WriteStore::close_out`] of `item` as `resolution` naming `names`, with a fresh
/// summary and no commits.
pub(super) async fn close_naming<S: WriteStore>(
    store: &S,
    item: ItemId,
    resolution: Resolution,
    names: Option<ItemId>,
) -> Result<Document, StoreError> {
    store
        .close_out(
            item,
            resolution,
            names,
            new_document(item, "summary", None),
            &[],
        )
        .await
}

/// MOD-150 M2: the close-out closes `item` as `resolution`.
pub(super) async fn closes_naming<S: WriteStore>(
    case: &str,
    store: &S,
    item: ItemId,
    resolution: Resolution,
    names: Option<ItemId>,
    what: &str,
) {
    close_naming(store, item, resolution, names)
        .await
        .unwrap_or_else(|error| panic!("{case}: {what} closes: {error:?}"));
    let row = item_row(case, store, item).await;
    assert_eq!(
        (row.status, row.resolution),
        (Status::Closed, Some(resolution)),
        "{case}: {what}: the item is closed as `{resolution}`"
    );
}

/// MOD-150 M2: the close-out is refused with exactly `outcome`, the item row and its documents
/// untouched.
pub(super) async fn close_naming_refused<S: WriteStore>(
    case: &str,
    store: &S,
    item: ItemId,
    resolution: Resolution,
    names: Option<ItemId>,
    outcome: &StoreError,
    what: &str,
) {
    let before = item_row(case, store, item).await;
    let documents = store.documents(item).await.expect(case);
    let refused = close_naming(store, item, resolution, names).await;
    match (&refused, outcome) {
        (Err(StoreError::Constraint(got)), StoreError::Constraint(want)) => assert_eq!(
            got, want,
            "{case}: {what}: the refusal is worded once for both stores"
        ),
        (
            Err(StoreError::NotFound { entity, id }),
            StoreError::NotFound {
                entity: want_entity,
                id: want_id,
            },
        ) => assert_eq!(
            (entity, id),
            (want_entity, want_id),
            "{case}: {what}: NotFound names the missing row"
        ),
        _ => panic!("{case}: {what} is {outcome:?}, got {refused:?}"),
    }
    assert_eq!(
        item_row(case, store, item).await,
        before,
        "{case}: {what}: the item row is unchanged"
    );
    assert_eq!(
        store.documents(item).await.expect(case),
        documents,
        "{case}: {what}: and no summary was written"
    );
}

/// MOD-150 M2: a step of a fresh run of `item`, the run cancelled at once: its step still
/// proposes under the unleased fence, and no live run refuses `item`'s close-out.
pub(super) async fn spent_step<S: WriteStore>(case: &str, store: &S, item: ItemId) -> StepId {
    let (run, step) = agent_step(case, store, ids::PROJECT_HTUI, item, None).await;
    store
        .finish_run(run, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(case);
    step
}

/// MOD-150 M2: the proposer of the live `from --kind--> to`, read by proposing it again from
/// `step`, a step of `from`'s own run: a live row keeps its proposer, so the answer is the
/// stored one.
pub(super) async fn live_proposer<S: WriteStore>(
    case: &str,
    store: &S,
    from: ItemId,
    kind: LinkKind,
    to: ItemId,
    step: StepId,
) -> Option<StepId> {
    assert!(
        live_link(case, store, from, to, kind).await,
        "{case}: {from} {kind} {to} is live"
    );
    propose_unleased(store, from, kind, to, step)
        .await
        .expect(case)
        .proposed_by_step_id
}

/// MOD-150 M2 D2, D3: a `duplicate` close-out with no live `duplicates` link and no name is
/// refused; naming B records `item -duplicates-> B` with no proposer; an agent's live link
/// closes it unnamed and keeps its proposer; naming C beside a live link to B is a second
/// canonical, naming B again an idempotent upsert; and naming B over a tombstone revives it
/// with no proposer.
pub(super) async fn close_out_duplicate_needs_or_records_its_canonical<S: WriteStore>(store: &S) {
    const CASE: &str = "close_out_duplicate_needs_or_records_its_canonical";
    let (dup, kind) = (Resolution::Duplicate, LinkKind::Duplicates);
    let b = feat(CASE, store, "canonical b").await;
    let c = feat(CASE, store, "canonical c").await;

    let lone = feat(CASE, store, "no link").await;
    close_naming_refused(
        CASE,
        store,
        lone,
        dup,
        None,
        &StoreError::Constraint(close_out_needs_a_link(lone, dup)),
        "an unnamed duplicate with no link",
    )
    .await;

    let named = feat(CASE, store, "names b").await;
    let step = spent_step(CASE, store, named).await;
    closes_naming(CASE, store, named, dup, Some(b), "naming b").await;
    assert_eq!(
        live_proposer(CASE, store, named, kind, b, step).await,
        None,
        "{CASE}: the named link is a person's: no proposer"
    );

    let proposed = feat(CASE, store, "agent link to b").await;
    let (run, step) = agent_step(CASE, store, ids::PROJECT_HTUI, proposed, None).await;
    propose_unleased(store, proposed, kind, b, step)
        .await
        .expect(CASE);
    store
        .finish_run(run, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(CASE);
    closes_naming(
        CASE,
        store,
        proposed,
        dup,
        None,
        "an unnamed duplicate with a live agent link",
    )
    .await;
    assert_eq!(
        live_proposer(CASE, store, proposed, kind, b, step).await,
        Some(step),
        "{CASE}: the agent's link keeps its proposer"
    );

    let held = feat(CASE, store, "holds b").await;
    let (run, step) = agent_step(CASE, store, ids::PROJECT_HTUI, held, None).await;
    let first = propose_unleased(store, held, kind, b, step)
        .await
        .expect(CASE);
    store
        .finish_run(run, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(CASE);
    close_naming_refused(
        CASE,
        store,
        held,
        dup,
        Some(c),
        &StoreError::Constraint(second_canonical(held, b)),
        "naming c beside a live link to b",
    )
    .await;
    assert!(
        !live_link(CASE, store, held, c, kind).await,
        "{CASE}: the refused second canonical wrote no link"
    );
    closes_naming(
        CASE,
        store,
        held,
        dup,
        Some(b),
        "naming b again over its live link",
    )
    .await;
    let again = propose_unleased(store, held, kind, b, step)
        .await
        .expect(CASE);
    assert_eq!(
        (
            again.proposed_by_step_id,
            again.created_at,
            again.deleted_at
        ),
        (Some(step), first.created_at, None),
        "{CASE}: naming the live canonical is idempotent: the same row, its proposer kept"
    );

    let revived = feat(CASE, store, "tombstone to b").await;
    let (run, step) = agent_step(CASE, store, ids::PROJECT_HTUI, revived, None).await;
    propose_unleased(store, revived, kind, b, step)
        .await
        .expect(CASE);
    withdraw_unleased(CASE, store, revived, kind, b, step).await;
    store
        .finish_run(run, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(CASE);
    closes_naming(
        CASE,
        store,
        revived,
        dup,
        Some(b),
        "naming b over a tombstone",
    )
    .await;
    assert_eq!(
        live_proposer(CASE, store, revived, kind, b, step).await,
        None,
        "{CASE}: the tombstone revives as a person's link"
    );
}

/// MOD-150 M2 D2, D3: [`close_out_duplicate_needs_or_records_its_canonical`]'s mirror for
/// `named -supersedes-> item`. `supersedes` is multi-valued, so a live one from another item
/// refuses no second name.
pub(super) async fn close_out_superseded_needs_or_records_its_supersessor<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "close_out_superseded_needs_or_records_its_supersessor";
    let (sup, kind) = (Resolution::Superseded, LinkKind::Supersedes);
    let b = feat(CASE, store, "supersessor b").await;
    let c = feat(CASE, store, "supersessor c").await;
    let (_, step_b) = agent_step(CASE, store, ids::PROJECT_HTUI, b, None).await;
    let (_, step_c) = agent_step(CASE, store, ids::PROJECT_HTUI, c, None).await;

    let lone = feat(CASE, store, "no link").await;
    close_naming_refused(
        CASE,
        store,
        lone,
        sup,
        None,
        &StoreError::Constraint(close_out_needs_a_link(lone, sup)),
        "an unnamed superseded with no link",
    )
    .await;
    // Neither a tombstoned `supersedes` to the item nor a live one from it counts.
    propose_unleased(store, b, kind, lone, step_b)
        .await
        .expect(CASE);
    withdraw_unleased(CASE, store, b, kind, lone, step_b).await;
    let step = spent_step(CASE, store, lone).await;
    propose_unleased(store, lone, kind, c, step)
        .await
        .expect(CASE);
    close_naming_refused(
        CASE,
        store,
        lone,
        sup,
        None,
        &StoreError::Constraint(close_out_needs_a_link(lone, sup)),
        "an unnamed superseded with only a tombstone to it and a link from it",
    )
    .await;

    let named = feat(CASE, store, "named by b").await;
    closes_naming(CASE, store, named, sup, Some(b), "naming b").await;
    assert_eq!(
        live_proposer(CASE, store, b, kind, named, step_b).await,
        None,
        "{CASE}: the named link is a person's: no proposer"
    );

    let proposed = feat(CASE, store, "agent link from b").await;
    propose_unleased(store, b, kind, proposed, step_b)
        .await
        .expect(CASE);
    closes_naming(
        CASE,
        store,
        proposed,
        sup,
        None,
        "an unnamed superseded with a live agent link",
    )
    .await;
    assert_eq!(
        live_proposer(CASE, store, b, kind, proposed, step_b).await,
        Some(step_b),
        "{CASE}: the agent's link keeps its proposer"
    );

    let second = feat(CASE, store, "superseded twice").await;
    propose_unleased(store, b, kind, second, step_b)
        .await
        .expect(CASE);
    closes_naming(
        CASE,
        store,
        second,
        sup,
        Some(c),
        "naming c beside a live supersedes from b",
    )
    .await;
    assert_eq!(
        (
            live_proposer(CASE, store, b, kind, second, step_b).await,
            live_proposer(CASE, store, c, kind, second, step_c).await,
        ),
        (Some(step_b), None),
        "{CASE}: both supersessors are live, each with its own proposer"
    );

    let held = feat(CASE, store, "held by b").await;
    let first = propose_unleased(store, b, kind, held, step_b)
        .await
        .expect(CASE);
    closes_naming(
        CASE,
        store,
        held,
        sup,
        Some(b),
        "naming b again over its live link",
    )
    .await;
    let again = propose_unleased(store, b, kind, held, step_b)
        .await
        .expect(CASE);
    assert_eq!(
        (
            again.proposed_by_step_id,
            again.created_at,
            again.deleted_at
        ),
        (Some(step_b), first.created_at, None),
        "{CASE}: naming the live supersessor is idempotent: the same row, its proposer kept"
    );

    let revived = feat(CASE, store, "tombstone from b").await;
    propose_unleased(store, b, kind, revived, step_b)
        .await
        .expect(CASE);
    withdraw_unleased(CASE, store, b, kind, revived, step_b).await;
    closes_naming(
        CASE,
        store,
        revived,
        sup,
        Some(b),
        "naming b over a tombstone",
    )
    .await;
    assert_eq!(
        live_proposer(CASE, store, b, kind, revived, step_b).await,
        None,
        "{CASE}: the tombstone revives as a person's link"
    );
}

/// MOD-150 M2 D2: only `duplicate` and `superseded` name an item; the named item is not the
/// item itself, exists, and is within the reach of the item's project (`propose_link`'s, so
/// a co-member project's item is reached). Every refusal writes nothing.
pub(super) async fn close_out_names_only_for_duplicate_and_superseded<S: WriteStore>(store: &S) {
    const CASE: &str = "close_out_names_only_for_duplicate_and_superseded";
    let item = feat(CASE, store, "closing").await;
    let b = feat(CASE, store, "b").await;
    for resolution in [Resolution::Withdrawn, Resolution::Rejected] {
        close_naming_refused(
            CASE,
            store,
            item,
            resolution,
            Some(b),
            &StoreError::Constraint(close_out_names_no_link(resolution)),
            &format!("`{resolution}` naming b"),
        )
        .await;
    }
    let unknown = ItemId::new();
    for resolution in [Resolution::Duplicate, Resolution::Superseded] {
        close_naming_refused(
            CASE,
            store,
            item,
            resolution,
            Some(item),
            &StoreError::Constraint(self_link(item)),
            &format!("`{resolution}` naming the item itself"),
        )
        .await;
        close_naming_refused(
            CASE,
            store,
            item,
            resolution,
            Some(unknown),
            &StoreError::NotFound {
                entity: "item",
                id: unknown.to_string(),
            },
            &format!("`{resolution}` naming an unknown item"),
        )
        .await;
        close_naming_refused(
            CASE,
            store,
            item,
            resolution,
            Some(ids::VULKAN_FEAT_1),
            &StoreError::Constraint(link_outside_reach(ids::VULKAN_FEAT_1)),
            &format!("`{resolution}` naming another workspace's item"),
        )
        .await;
    }
    assert!(
        store.links(item, 1).await.expect(CASE).edges.is_empty(),
        "{CASE}: no refusal wrote a link"
    );

    closes_naming(
        CASE,
        store,
        item,
        Resolution::Duplicate,
        Some(ids::AGY_FEAT_1),
        "naming a co-member project's item",
    )
    .await;
    assert!(
        live_link(CASE, store, item, ids::AGY_FEAT_1, LinkKind::Duplicates).await,
        "{CASE}: the cross-project canonical is linked"
    );
}

/// MOD-150 M2 D2: the link rule runs after `close_out`'s own guards: an unknown item is
/// `NotFound`, a live run refuses first, and a closed item gets the close-out law's sentence,
/// never a link refusal, whatever it names.
pub(super) async fn close_out_link_refusals_follow_the_law<S: WriteStore>(store: &S) {
    const CASE: &str = "close_out_link_refusals_follow_the_law";
    let closed = ids::HTUI_FIX_1;
    assert_eq!(
        state_of(CASE, store, closed).await,
        ItemState::Closed,
        "{CASE}: fixture precondition"
    );
    for (resolution, names) in [
        (Resolution::Duplicate, Some(ids::HTUI_ANA_2)),
        (Resolution::Superseded, Some(ids::HTUI_ANA_2)),
        (Resolution::Duplicate, None),
        (Resolution::Withdrawn, Some(ids::HTUI_ANA_2)),
        (Resolution::Duplicate, Some(closed)),
        (Resolution::Superseded, Some(ids::VULKAN_FEAT_1)),
    ] {
        close_naming_refused(
            CASE,
            store,
            closed,
            resolution,
            names,
            &StoreError::Constraint(resolution_not_closable(
                closed,
                ItemState::Closed,
                resolution,
            )),
            &format!("a closed item as `{resolution}` naming {names:?}"),
        )
        .await;
    }

    let live = close_naming(
        store,
        ids::HTUI_FEAT_3,
        Resolution::Duplicate,
        Some(ids::HTUI_FEAT_3),
    )
    .await;
    assert!(
        matches!(&live, Err(StoreError::Constraint(sentence))
            if sentence.contains(&ids::RUN_2.to_string())),
        "{CASE}: FEAT-3's live run refuses before the self link, got {live:?}"
    );
    let unknown = ItemId::new();
    let missing = close_naming(store, unknown, Resolution::Withdrawn, Some(unknown)).await;
    assert!(
        matches!(&missing, Err(StoreError::NotFound { entity: "item", id })
            if *id == unknown.to_string()),
        "{CASE}: an unknown item is NotFound before its name is judged, got {missing:?}"
    );
}

// ------------------------------------------------------------------------------------------
// MOD-150 M3: links to documents (plan D1-D8). A link pins the named version or the latest at
// write, names an item's document by key and an owner document by slug, refuses in D4's order,
// tombstones and revives like an item link, and leaves the walk's nodes and edges alone.
// ------------------------------------------------------------------------------------------

/// MOD-150 M3: a [`DocumentRef`](crate::model::DocumentRef).
pub(super) fn doc_ref(owner: &str, kind: &str, version: Option<i32>) -> crate::model::DocumentRef {
    crate::model::DocumentRef {
        owner: owner.to_owned(),
        kind: kind.to_owned(),
        version,
    }
}

/// MOD-150 M3 D4: proposes `from --kind--> to` under the unleased fence.
pub(super) async fn propose_document<S: WriteStore>(
    store: &S,
    from: ItemId,
    kind: ArtifactLinkKind,
    to: crate::model::DocumentRef,
    step: StepId,
) -> Result<crate::model::DocumentLink, StoreError> {
    store
        .propose_document_link(
            StepFence::Unleased,
            crate::model::ProposeDocumentLink {
                from,
                kind,
                to,
                step,
            },
        )
        .await
}

/// MOD-150 M3 D4: withdraws `from --kind--> to` under the unleased fence.
pub(super) async fn withdraw_document<S: WriteStore>(
    store: &S,
    from: ItemId,
    kind: ArtifactLinkKind,
    to: crate::model::DocumentRef,
    step: StepId,
) -> Result<crate::model::DocumentLink, StoreError> {
    store
        .withdraw_document_link(
            StepFence::Unleased,
            crate::model::WithdrawDocumentLink {
                from,
                kind,
                to,
                step,
            },
        )
        .await
}

/// MOD-150 M3 D7: the documents `item`'s zero-hop graph carries.
pub(super) async fn linked_documents<S: ReadStore>(
    case: &str,
    store: &S,
    item: ItemId,
) -> Vec<crate::model::LinkedDocument> {
    store.links(item, 0).await.expect(case).documents
}

/// `NotFound { entity, id }`, or a panic naming the case and what was tried.
pub(super) fn not_found_exactly<T: core::fmt::Debug>(
    case: &str,
    outcome: Result<T, StoreError>,
    entity: &str,
    id: &str,
    what: &str,
) {
    match outcome {
        Err(StoreError::NotFound {
            entity: got_entity,
            id: got_id,
        }) => assert_eq!(
            (got_entity, got_id.as_str()),
            (entity, id),
            "{case}: {what}: NotFound names the entity and the label"
        ),
        other => panic!("{case}: {what} is NotFound({entity}, {id:?}), got {other:?}"),
    }
}

/// MOD-150 M3 D3: writes `n` versions of `item`'s `kind`.
pub(super) async fn plant_versions<S: WriteStore>(
    case: &str,
    store: &S,
    item: ItemId,
    kind: &str,
    n: usize,
) {
    for _ in 0..n {
        store
            .write_document(new_document(item, kind, None))
            .await
            .expect(case);
    }
}

/// MOD-150 M3 D3: a link with no version pins the latest at write and keeps pinning it when a
/// newer version lands (`latest_version` moves at read); a named version is pinned as named. The
/// write answers what the graph reads.
pub(super) async fn document_link_pins_the_latest_or_the_named_version<S: WriteStore>(store: &S) {
    const CASE: &str = "document_link_pins_the_latest_or_the_named_version";
    plant_versions(CASE, store, ids::HTUI_ANA_2, "verdict", 2).await;
    let x = feat(CASE, store, "implements the verdict").await;
    let (_run, step) = agent_step(CASE, store, ids::PROJECT_HTUI, x, None).await;

    let written = propose_document(
        store,
        x,
        ArtifactLinkKind::Implements,
        doc_ref("ANA-2", "verdict", None),
        step,
    )
    .await
    .expect(CASE);
    assert_eq!(
        (
            written.link.from_item_id,
            written.link.kind,
            written.link.to_document_id,
            written.link.to_attachment_id,
            written.link.proposed_by_step_id,
            written.link.deleted_at,
        ),
        (
            x,
            ArtifactLinkKind::Implements,
            Some(written.document.document_id),
            None,
            Some(step),
            None
        ),
        "{CASE}: a live row of the step's, to the document"
    );
    assert_eq!(
        (
            written.document.from_item_id,
            written.document.project_id,
            written.document.project_slug.as_str(),
            written.document.owner_item,
            written.document.owner_key.as_deref(),
            written.document.doc_kind.as_str(),
            written.document.version,
            written.document.latest_version,
            written.document.title.clone(),
        ),
        (
            x,
            ids::PROJECT_HTUI,
            "htui",
            Some(ids::HTUI_ANA_2),
            Some("ANA-2"),
            "verdict",
            2,
            2,
            format!("verdict of {}", ids::HTUI_ANA_2),
        ),
        "{CASE}: no version pins the latest, v2"
    );
    assert_eq!(
        linked_documents(CASE, store, x).await,
        vec![written.document.clone()],
        "{CASE}: the graph reads what the write answered"
    );

    plant_versions(CASE, store, ids::HTUI_ANA_2, "verdict", 1).await;
    let read = linked_documents(CASE, store, x).await;
    assert_eq!(
        read.iter()
            .map(|doc| (doc.document_id, doc.version, doc.latest_version))
            .collect::<Vec<_>>(),
        vec![(written.document.document_id, 2, 3)],
        "{CASE}: v3 moves the latest, not the pin"
    );

    let y = feat(CASE, store, "relates to the first verdict").await;
    let (_run, step_y) = agent_step(CASE, store, ids::PROJECT_HTUI, y, None).await;
    let first = propose_document(
        store,
        y,
        ArtifactLinkKind::Relates,
        doc_ref("htui:ANA-2", "verdict", Some(1)),
        step_y,
    )
    .await
    .expect(CASE);
    assert_eq!(
        (first.document.version, first.document.latest_version),
        (1, 3),
        "{CASE}: a named version is pinned as named, a qualified key resolves like a bare one"
    );
    assert_eq!(
        linked_documents(CASE, store, y).await,
        vec![first.document],
        "{CASE}: the other item's link reads back"
    );
}

/// MOD-150 M3 D3: an owner that is no item key is a project slug, a project's own document; a
/// workspace's scope row is named by its `@` slug. Neither has an owner item or key.
pub(super) async fn document_link_resolves_an_owner_document<S: WriteStore>(store: &S) {
    const CASE: &str = "document_link_resolves_an_owner_document";
    store
        .write_owner_document(new_owner_document(ids::PROJECT_HTUI, "goals"))
        .await
        .expect(CASE);
    store
        .write_owner_document(new_owner_document(ids::PROJECT_SCOPE_PLATFORM, "charter"))
        .await
        .expect(CASE);
    let x = feat(CASE, store, "follows the goals").await;
    let (_run, step) = agent_step(CASE, store, ids::PROJECT_HTUI, x, None).await;

    let goals = propose_document(
        store,
        x,
        ArtifactLinkKind::Relates,
        doc_ref("htui", "goals", None),
        step,
    )
    .await
    .expect(CASE);
    let charter = propose_document(
        store,
        x,
        ArtifactLinkKind::Origin,
        doc_ref("@platform", "charter", None),
        step,
    )
    .await
    .expect(CASE);
    let shape = |doc: &crate::model::LinkedDocument| {
        (
            doc.project_id,
            doc.project_slug.clone(),
            doc.owner_item,
            doc.owner_key.clone(),
            doc.doc_kind.clone(),
            doc.version,
            doc.latest_version,
        )
    };
    assert_eq!(
        shape(&goals.document),
        (
            ids::PROJECT_HTUI,
            "htui".to_owned(),
            None,
            None,
            "goals".to_owned(),
            1,
            1
        ),
        "{CASE}: `htui` is the project's own goals"
    );
    assert_eq!(
        shape(&charter.document),
        (
            ids::PROJECT_SCOPE_PLATFORM,
            "@platform".to_owned(),
            None,
            None,
            "charter".to_owned(),
            1,
            1
        ),
        "{CASE}: `@platform` is the workspace's scope row"
    );
    assert_eq!(
        linked_documents(CASE, store, x).await,
        vec![charter.document, goals.document],
        "{CASE}: both read back, `origin` before `relates`"
    );
}

/// MOD-150 M3 D4: the refusals in their order (own item, owner and its reach, kind and version,
/// single pin); the same version again is an upsert that keeps its proposer, and the same document
/// under another kind is a link of its own. An owner that names nothing reads as one outside the
/// reach, and a missing kind or version of an owner outside the reach does too, so a refusal never
/// tells whether a document exists where the step cannot see (R1 M1).
pub(super) async fn document_link_refusals<S: WriteStore>(store: &S) {
    const CASE: &str = "document_link_refusals";
    const IMPLEMENTS: ArtifactLinkKind = ArtifactLinkKind::Implements;
    plant_versions(CASE, store, ids::HTUI_ANA_2, "verdict", 2).await;
    plant_versions(CASE, store, ids::VULKAN_FEAT_1, "spec", 1).await;
    store
        .write_owner_document(new_owner_document(ids::PROJECT_VULKAN, "goals"))
        .await
        .expect(CASE);
    let x = feat(CASE, store, "implements the verdict").await;
    let (run, step) = agent_step(CASE, store, ids::PROJECT_HTUI, x, None).await;

    constraint_exactly(
        CASE,
        propose_document(
            store,
            ids::HTUI_ANA_2,
            IMPLEMENTS,
            doc_ref("NOPE-9", "verdict", None),
            step,
        )
        .await,
        &step_writes_own_item(step, ids::HTUI_ANA_2),
        "a link from another item, before its document is looked up",
    );
    for (to, label, what) in [
        (
            doc_ref("ANA-2", "ruling", None),
            "ANA-2 ruling",
            "an unknown kind",
        ),
        (
            doc_ref("ANA-2", "verdict", Some(9)),
            "ANA-2 verdict v9",
            "version 9 of a two-version document",
        ),
        (
            doc_ref("ANA-2", "verdict", Some(0)),
            "ANA-2 verdict v0",
            "a version below 1",
        ),
    ] {
        not_found_exactly(
            CASE,
            propose_document(store, x, IMPLEMENTS, to, step).await,
            "document",
            label,
            what,
        );
    }
    for (to, label, what) in [
        (
            doc_ref("vulkan-tutorials:FEAT-1", "spec", None),
            "vulkan-tutorials:FEAT-1 spec",
            "an item's document of a project outside the run's reach",
        ),
        (
            doc_ref("vulkan-tutorials", "goals", None),
            "vulkan-tutorials goals",
            "a project's own document outside the run's reach",
        ),
        (
            doc_ref("vulkan-tutorials:FEAT-1", "ruling", None),
            "vulkan-tutorials:FEAT-1 ruling",
            "an unknown kind of an owner outside the run's reach",
        ),
        (
            doc_ref("vulkan-tutorials", "goals", Some(9)),
            "vulkan-tutorials goals v9",
            "an unknown version of an owner outside the run's reach",
        ),
        (
            doc_ref("NOPE-9", "verdict", None),
            "NOPE-9 verdict",
            "an owner that is neither an item key nor a project slug",
        ),
        (
            doc_ref("no-such-project", "goals", None),
            "no-such-project goals",
            "an unknown project slug",
        ),
        (
            doc_ref("vulkan-tutorials:NOPE-9", "spec", None),
            "vulkan-tutorials:NOPE-9 spec",
            "an unknown key of a project outside the run's reach",
        ),
    ] {
        constraint_exactly(
            CASE,
            propose_document(store, x, IMPLEMENTS, to, step).await,
            &document_outside_reach(label),
            what,
        );
    }

    let pinned = propose_document(
        store,
        x,
        IMPLEMENTS,
        doc_ref("ANA-2", "verdict", Some(1)),
        step,
    )
    .await
    .expect(CASE);
    constraint_exactly(
        CASE,
        propose_document(
            store,
            x,
            IMPLEMENTS,
            doc_ref("ANA-2", "verdict", None),
            step,
        )
        .await,
        &document_already_pinned(x, IMPLEMENTS, 1),
        "the latest version beside a pinned v1 under the same kind",
    );

    let later = store
        .create_step(new_run_step(run, 1, 1, 0))
        .await
        .expect(CASE)
        .id;
    let again = propose_document(
        store,
        x,
        IMPLEMENTS,
        doc_ref("ANA-2", "verdict", Some(1)),
        later,
    )
    .await
    .expect(CASE);
    assert_eq!(
        (
            again.link.id,
            again.link.created_at,
            again.link.proposed_by_step_id,
            again.link.deleted_at
        ),
        (pinned.link.id, pinned.link.created_at, Some(step), None),
        "{CASE}: the same version again upserts the live row and keeps its proposer"
    );

    let relates = propose_document(
        store,
        x,
        ArtifactLinkKind::Relates,
        doc_ref("ANA-2", "verdict", None),
        step,
    )
    .await
    .expect(CASE);
    assert_eq!(
        linked_documents(CASE, store, x)
            .await
            .iter()
            .map(|doc| (doc.kind, doc.version))
            .collect::<Vec<_>>(),
        vec![(IMPLEMENTS, 1), (ArtifactLinkKind::Relates, 2)],
        "{CASE}: another kind pins its own version, `implements` before `relates`"
    );
    assert_ne!(
        relates.link.id, pinned.link.id,
        "{CASE}: another kind is another row"
    );
}

/// MOD-150 M3 D4: a withdraw tombstones the live link (to any version, or the named one if it is
/// the pinned one), only for the run that proposed it; a re-proposal revives the row as the new
/// step's. A withdraw resolves only the owner (an unknown one reads as outside the reach), never
/// the version: a version that does not exist is no live link (R1 M1). A tombstone revives only
/// through the pin check, so a tombstoned v1 beside a live v2 is refused (R1 L3).
pub(super) async fn document_link_withdraw_tombstones_and_revives<S: WriteStore>(store: &S) {
    const CASE: &str = "document_link_withdraw_tombstones_and_revives";
    const IMPLEMENTS: ArtifactLinkKind = ArtifactLinkKind::Implements;
    plant_versions(CASE, store, ids::HTUI_ANA_2, "verdict", 2).await;
    let x = feat(CASE, store, "implements the verdict").await;
    let (earlier_run, earlier) = agent_step(CASE, store, ids::PROJECT_HTUI, x, None).await;
    let proposed = propose_document(
        store,
        x,
        IMPLEMENTS,
        doc_ref("ANA-2", "verdict", None),
        earlier,
    )
    .await
    .expect(CASE);
    // MOD-144: one live graph run per item, so the earlier run ends before the second starts.
    store
        .finish_run(earlier_run, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(CASE);
    let (_run, step) = agent_step(CASE, store, ids::PROJECT_HTUI, x, None).await;

    constraint_exactly(
        CASE,
        withdraw_document(
            store,
            x,
            IMPLEMENTS,
            doc_ref("ANA-2", "verdict", None),
            step,
        )
        .await,
        &link_not_proposed_by_run("ANA-2 verdict"),
        "a live document link another run proposed",
    );
    constraint_exactly(
        CASE,
        withdraw_document(
            store,
            x,
            IMPLEMENTS,
            doc_ref("no-such-project", "verdict", None),
            earlier,
        )
        .await,
        &document_outside_reach("no-such-project verdict"),
        "a withdraw naming an owner that resolves to nothing",
    );
    for (to, label, what) in [
        (
            doc_ref("ANA-2", "verdict", Some(9)),
            "ANA-2 verdict v9",
            "a withdraw naming a version that does not exist",
        ),
        (
            doc_ref("ANA-2", "ruling", None),
            "ANA-2 ruling",
            "a withdraw naming a kind the owner has no document of",
        ),
    ] {
        not_found_exactly(
            CASE,
            withdraw_document(store, x, IMPLEMENTS, to, earlier).await,
            "item_artifact_link",
            label,
            what,
        );
    }
    not_found_exactly(
        CASE,
        withdraw_document(
            store,
            x,
            IMPLEMENTS,
            doc_ref("ANA-2", "verdict", Some(1)),
            earlier,
        )
        .await,
        "item_artifact_link",
        "ANA-2 verdict v1",
        "a withdraw naming a version other than the pinned one",
    );

    let gone = withdraw_document(
        store,
        x,
        IMPLEMENTS,
        doc_ref("ANA-2", "verdict", Some(2)),
        earlier,
    )
    .await
    .expect(CASE);
    assert_eq!(
        (gone.link.id, gone.document.version),
        (proposed.link.id, 2),
        "{CASE}: the withdraw answers the pinned row and its document"
    );
    assert!(
        gone.link.deleted_at.is_some(),
        "{CASE}: the withdraw tombstones the row"
    );
    assert!(
        linked_documents(CASE, store, x).await.is_empty(),
        "{CASE}: a tombstone is not in the graph"
    );
    not_found_exactly(
        CASE,
        withdraw_document(
            store,
            x,
            IMPLEMENTS,
            doc_ref("ANA-2", "verdict", None),
            earlier,
        )
        .await,
        "item_artifact_link",
        "ANA-2 verdict",
        "a second withdraw",
    );

    let revived = propose_document(
        store,
        x,
        IMPLEMENTS,
        doc_ref("ANA-2", "verdict", Some(2)),
        step,
    )
    .await
    .expect(CASE);
    assert_eq!(
        (
            revived.link.id,
            revived.link.created_at,
            revived.link.proposed_by_step_id,
            revived.link.deleted_at
        ),
        (proposed.link.id, proposed.link.created_at, Some(step), None),
        "{CASE}: a re-proposal revives the row as the new step's"
    );
    assert_eq!(
        linked_documents(CASE, store, x).await,
        vec![revived.document.clone()],
        "{CASE}: the revived link reads back"
    );

    // A tombstoned v1 beside a live v2: v2 out, v1 in and out, v2 revived, then v1 again.
    for (op, version) in [
        ("withdraw", 2),
        ("propose", 1),
        ("withdraw", 1),
        ("propose", 2),
    ] {
        let to = doc_ref("ANA-2", "verdict", Some(version));
        let written = if op == "propose" {
            propose_document(store, x, IMPLEMENTS, to, step).await
        } else {
            withdraw_document(store, x, IMPLEMENTS, to, step).await
        };
        written.unwrap_or_else(|err| panic!("{CASE}: {op} v{version}: {err:?}"));
    }
    constraint_exactly(
        CASE,
        propose_document(
            store,
            x,
            IMPLEMENTS,
            doc_ref("ANA-2", "verdict", Some(1)),
            step,
        )
        .await,
        &document_already_pinned(x, IMPLEMENTS, 2),
        "a tombstoned v1 re-proposed while v2 is live under the same kind",
    );
    assert_eq!(
        linked_documents(CASE, store, x)
            .await
            .iter()
            .map(|doc| (doc.document_id, doc.version))
            .collect::<Vec<_>>(),
        vec![(revived.document.document_id, 2)],
        "{CASE}: the refused revival leaves v2 the one live pin"
    );
}

/// MOD-150 M3 D7: documents are leaves. Linking them changes neither the node set nor the edges
/// (the document's owner item is not reached through it), and the documents of a node at depth
/// `hops` are in the graph while those of an unreached item are not.
pub(super) async fn document_links_are_leaves_of_the_walk<S: WriteStore>(store: &S) {
    const CASE: &str = "document_links_are_leaves_of_the_walk";
    plant_versions(CASE, store, ids::HTUI_ANA_2, "verdict", 1).await;
    store
        .write_owner_document(new_owner_document(ids::PROJECT_HTUI, "goals"))
        .await
        .expect(CASE);
    let x = feat(CASE, store, "root").await;
    let y = feat(CASE, store, "one hop out").await;
    let (_run, step_x) = agent_step(CASE, store, ids::PROJECT_HTUI, x, None).await;
    let (_run, step_y) = agent_step(CASE, store, ids::PROJECT_HTUI, y, None).await;
    propose_unleased(store, x, LinkKind::Relates, y, step_x)
        .await
        .expect(CASE);
    let before = store.links(x, 1).await.expect(CASE);
    assert!(before.documents.is_empty(), "{CASE}: no document link yet");

    let on_x = propose_document(
        store,
        x,
        ArtifactLinkKind::Relates,
        doc_ref("htui", "goals", None),
        step_x,
    )
    .await
    .expect(CASE);
    let on_y = propose_document(
        store,
        y,
        ArtifactLinkKind::Implements,
        doc_ref("ANA-2", "verdict", None),
        step_y,
    )
    .await
    .expect(CASE);

    let after = store.links(x, 1).await.expect(CASE);
    assert_eq!(
        (&after.nodes, &after.edges),
        (&before.nodes, &before.edges),
        "{CASE}: document links add no node and no edge; ANA-2 is not reached through one"
    );
    assert_eq!(
        after.documents,
        vec![on_x.document.clone(), on_y.document],
        "{CASE}: the root's document, then the depth-1 node's, in node order"
    );
    assert_eq!(
        store.links(x, 0).await.expect(CASE).documents,
        vec![on_x.document],
        "{CASE}: an item outside the hops brings no document"
    );
}
