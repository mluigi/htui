//! MOD-11 T1 agent writes and T8 command queue, and MOD-152 T1 command log.

use super::*;

// ------------------------------------------------------------------------------------------
// MOD-11 T1 (plan D13, blueprint B-4..B-6): the agent writes. A step writes a document, a note
// or a link only on its own run's item and only under its run's fence; a link it proposes keeps
// a live row's proposer, and it tombstones only what its own run proposed.
// ------------------------------------------------------------------------------------------

/// MOD-11 D13: a fresh run of `item` in `project` with one step at `position` 0. `Some(owner)`
/// claims the run for [`LEASE`] (a walk's fence); `None` leaves its lease free, which is the
/// fence [`StepFence::Unleased`] writes under.
pub(super) async fn agent_step<S: WriteStore>(
    case: &str,
    store: &S,
    project: ProjectId,
    item: ItemId,
    owner: Option<Uuid>,
) -> (RunId, StepId) {
    let run = store
        .create_run(new_run(project, item, Vec::new()))
        .await
        .expect(case)
        .id;
    if let Some(owner) = owner {
        assert_eq!(
            store
                .claim_run(run, ids::BOX, owner, seam_clock(), LEASE)
                .await
                .expect(case),
            Claim::Admitted,
            "{case}: the owner claims the run of {item}"
        );
    }
    let step = store
        .create_step(new_run_step(run, 0, 1, 0))
        .await
        .expect(case)
        .id;
    (run, step)
}

/// How many documents `item` holds, every version counted.
pub(super) async fn document_count<S: ReadStore>(case: &str, store: &S, item: ItemId) -> usize {
    store.documents(item).await.expect(case).len()
}

/// Whether `from --kind--> to` is a live edge of `from`'s one-hop graph.
pub(super) async fn live_link<S: ReadStore>(
    case: &str,
    store: &S,
    from: ItemId,
    to: ItemId,
    kind: LinkKind,
) -> bool {
    store
        .links(from, 1)
        .await
        .expect(case)
        .edges
        .iter()
        .any(|edge| edge.from_item_id == from && edge.to_item_id == to && edge.kind == kind)
}

/// MOD-11 D13: [`WriteStore::write_step_document`] writes the step's own item under its run's
/// lease, a new version per call ("newest wins"); after a stranger takes the lease the old
/// owner is `Fenced` and writes nothing, and so is an unleased fence on a leased run. The
/// concurrency half, a step's document racing its own park, is Postgres-only:
/// `pg_criteria.rs::a_step_document_racing_a_park_never_deadlocks`.
pub(super) async fn write_step_document_fenced_and_versioned<S: WriteStore>(store: &S) {
    const CASE: &str = "write_step_document_fenced_and_versioned";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let item = ids::HTUI_ANA_2;
    let (run, step) = leased_step(CASE, store, a, seam_clock()).await;

    let first = store
        .write_step_document(StepFence::Lease(a), new_document(item, "judge", Some(step)))
        .await
        .expect(CASE);
    assert_eq!(
        (first.item_id, first.version, first.produced_by_step_id),
        (item, 1, Some(step)),
        "{CASE}: the first document of its kind is version 1, produced by the step"
    );
    let second = store
        .write_step_document(StepFence::Lease(a), new_document(item, "judge", Some(step)))
        .await
        .expect(CASE);
    assert_eq!(
        (second.version, second.produced_by_step_id),
        (2, Some(step)),
        "{CASE}: the same step writes again, and the newer version wins"
    );
    let heads = store.documents(item).await.expect(CASE);
    for id in [first.id, second.id] {
        assert!(
            heads.iter().any(|head| head.id == id),
            "{CASE}: {id} is listed among the item's documents"
        );
    }

    let before = document_count(CASE, store, item).await;
    for fence in [StepFence::Unleased, StepFence::Lease(b)] {
        let refused = store
            .write_step_document(fence, new_document(item, "judge", Some(step)))
            .await;
        assert!(
            matches!(refused, Err(StoreError::Fenced { step: s }) if s == step),
            "{CASE}: a write under {fence:?} on A's run is fenced, got {refused:?}"
        );
    }
    taken_by(CASE, store, run, a, b).await;
    let stale = store
        .write_step_document(StepFence::Lease(a), new_document(item, "judge", Some(step)))
        .await;
    assert!(
        matches!(stale, Err(StoreError::Fenced { step: s }) if s == step),
        "{CASE}: A's write after B took the run is fenced, got {stale:?}"
    );
    assert_eq!(
        document_count(CASE, store, item).await,
        before,
        "{CASE}: the fenced writes wrote no row"
    );
    let third = store
        .write_step_document(StepFence::Lease(b), new_document(item, "judge", Some(step)))
        .await
        .expect(CASE);
    assert_eq!(
        third.version, 3,
        "{CASE}: the new owner writes the next version"
    );
}

/// MOD-11 D13: a step document names its step before anything is read, lands only on the run's
/// own item, and an unknown step is `NotFound`. No refusal writes a row.
pub(super) async fn write_step_document_refuses_a_foreign_item<S: WriteStore>(store: &S) {
    const CASE: &str = "write_step_document_refuses_a_foreign_item";
    let a = Uuid::now_v7();
    let (item, foreign) = (ids::HTUI_ANA_2, ids::HTUI_FEAT_1);
    let (_run, step) = leased_step(CASE, store, a, seam_clock()).await;
    let (own_before, foreign_before) = (
        document_count(CASE, store, item).await,
        document_count(CASE, store, foreign).await,
    );

    constraint_exactly(
        CASE,
        store
            .write_step_document(StepFence::Lease(a), new_document(item, "judge", None))
            .await,
        &document_needs_a_step(),
        "a document naming no step",
    );
    // Before any read: an item nothing has is refused for the missing step, not `NotFound`.
    constraint_exactly(
        CASE,
        store
            .write_step_document(
                StepFence::Lease(a),
                new_document(ItemId::new(), "judge", None),
            )
            .await,
        &document_needs_a_step(),
        "a document naming no step on an unknown item",
    );
    // A NUL Postgres cannot store (`22021`) is refused by rule on both stores, before any read:
    // even an unknown step answers it, not `NotFound`.
    let unknown_step = Some(StepId::new());
    for (doc, column) in [
        (new_document(item, "ju\0dge", unknown_step), "document.kind"),
        (
            NewDocument {
                title: "a\0title".to_owned(),
                ..new_document(item, "judge", unknown_step)
            },
            "document.title",
        ),
        (
            NewDocument {
                body: "a\0body".to_owned(),
                ..new_document(item, "judge", unknown_step)
            },
            "document.body",
        ),
    ] {
        constraint_exactly(
            CASE,
            store.write_step_document(StepFence::Lease(a), doc).await,
            &has_nul(column),
            "a document with a NUL",
        );
    }
    constraint_exactly(
        CASE,
        store
            .write_step_document(
                StepFence::Lease(a),
                new_document(foreign, "judge", Some(step)),
            )
            .await,
        &step_writes_own_item(step, foreign),
        "a document on another item than the run's",
    );
    let unknown = store
        .write_step_document(
            StepFence::Lease(a),
            new_document(item, "judge", Some(StepId::new())),
        )
        .await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: an unknown step is NotFound, got {unknown:?}"
    );
    assert_eq!(
        (
            document_count(CASE, store, item).await,
            document_count(CASE, store, foreign).await,
        ),
        (own_before, foreign_before),
        "{CASE}: the refusals wrote no row"
    );
}

/// MOD-11 D13: [`WriteStore::add_step_note`] lands with its `via_step_id` on the run's own item;
/// a foreign item, a stale fence and a note naming no step are refused and write nothing.
pub(super) async fn add_step_note_fenced_on_its_own_item<S: WriteStore>(store: &S) {
    const CASE: &str = "add_step_note_fenced_on_its_own_item";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let (item, foreign) = (ids::HTUI_ANA_2, ids::HTUI_FEAT_1);
    let (run, step) = leased_step(CASE, store, a, seam_clock()).await;

    let note = store
        .add_step_note(StepFence::Lease(a), new_note(item, ids::USER, Some(step)))
        .await
        .expect(CASE);
    assert_eq!(
        (note.item_id, note.via_step_id),
        (item, Some(step)),
        "{CASE}: the note lands on the run's item, naming the step"
    );
    assert!(
        store
            .notes(item)
            .await
            .expect(CASE)
            .iter()
            .any(|row| row.id == note.id),
        "{CASE}: the note is listed on its item"
    );

    let (own_before, foreign_before) = (
        store.notes(item).await.expect(CASE).len(),
        store.notes(foreign).await.expect(CASE).len(),
    );
    constraint_exactly(
        CASE,
        store
            .add_step_note(
                StepFence::Lease(a),
                new_note(foreign, ids::USER, Some(step)),
            )
            .await,
        &step_writes_own_item(step, foreign),
        "a note on another item than the run's",
    );
    constraint_exactly(
        CASE,
        store
            .add_step_note(StepFence::Lease(a), new_note(item, ids::USER, None))
            .await,
        &note_needs_a_step(),
        "a note naming no step",
    );
    // A NUL is refused before any read, as `write_step_document`'s is.
    let nul = NewNote {
        body: "Refused:\0 the tree was dirty.".to_owned(),
        ..new_note(item, ids::USER, Some(StepId::new()))
    };
    constraint_exactly(
        CASE,
        store.add_step_note(StepFence::Lease(a), nul).await,
        &has_nul("item_note.body"),
        "a note with a NUL",
    );
    taken_by(CASE, store, run, a, b).await;
    let stale = store
        .add_step_note(StepFence::Lease(a), new_note(item, ids::USER, Some(step)))
        .await;
    assert!(
        matches!(stale, Err(StoreError::Fenced { step: s }) if s == step),
        "{CASE}: A's note after B took the run is fenced, got {stale:?}"
    );
    assert_eq!(
        (
            store.notes(item).await.expect(CASE).len(),
            store.notes(foreign).await.expect(CASE).len(),
        ),
        (own_before, foreign_before),
        "{CASE}: the refusals wrote no note"
    );
}

/// MOD-11 D13, B-6: [`WriteStore::propose_link`] inserts a live link proposed by the step; a
/// live row keeps the proposer it has (an importer's `None` included), a tombstone revives with
/// the new proposer. A self link, a foreign `from`, an unknown or out-of-reach `to` and a stale
/// fence are refused; after a stranger takes the run, the old owner's proposal and withdraw are
/// `Fenced` and write nothing.
pub(super) async fn propose_link_upserts_revives_and_keeps_a_live_proposer<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "propose_link_upserts_revives_and_keeps_a_live_proposer";
    let a = Uuid::now_v7();
    let item = ids::AGY_FIX_1;
    let (run, step) = agent_step(CASE, store, ids::PROJECT_AGY, item, Some(a)).await;
    let propose = |to: ItemId, kind: LinkKind, step: StepId| ProposeLink {
        from: item,
        to,
        kind,
        step,
    };

    let fresh = store
        .propose_link(
            StepFence::Lease(a),
            propose(ids::AGY_FEAT_1, LinkKind::Relates, step),
        )
        .await
        .expect(CASE);
    assert_eq!(
        (
            fresh.from_item_id,
            fresh.to_item_id,
            fresh.kind,
            fresh.proposed_by_step_id,
            fresh.deleted_at,
        ),
        (item, ids::AGY_FEAT_1, LinkKind::Relates, Some(step), None),
        "{CASE}: a new link is live and proposed by the step"
    );
    assert!(
        live_link(CASE, store, item, ids::AGY_FEAT_1, LinkKind::Relates).await,
        "{CASE}: the new link is a live edge"
    );

    // The fixture's importer link `FIX-1 --blocked_by--> ANA-1` (proposer NULL) stays the
    // importer's: re-proposing a live row never makes the agent its proposer (B-6).
    let importer = store
        .propose_link(
            StepFence::Lease(a),
            propose(ids::AGY_ANA_1, LinkKind::BlockedBy, step),
        )
        .await
        .expect(CASE);
    assert_eq!(
        (importer.proposed_by_step_id, importer.deleted_at),
        (None, None),
        "{CASE}: a live importer link keeps its NULL proposer"
    );

    // A tombstone revives with the new proposer: withdraw the step's own link, re-propose it
    // from a second step of the run.
    let withdrawn = store
        .withdraw_link(
            StepFence::Lease(a),
            WithdrawLink {
                from: item,
                to: ids::AGY_FEAT_1,
                kind: LinkKind::Relates,
                step,
            },
        )
        .await
        .expect(CASE);
    assert!(
        withdrawn.deleted_at.is_some(),
        "{CASE}: the withdraw tombstoned the link"
    );
    let later = store
        .create_step(new_run_step(run, 1, 1, 0))
        .await
        .expect(CASE)
        .id;
    let revived = store
        .propose_link(
            StepFence::Lease(a),
            propose(ids::AGY_FEAT_1, LinkKind::Relates, later),
        )
        .await
        .expect(CASE);
    assert_eq!(
        (
            revived.proposed_by_step_id,
            revived.deleted_at,
            revived.created_at
        ),
        (Some(later), None, fresh.created_at),
        "{CASE}: the tombstone revives with the new proposer, the same row"
    );
    let again = store
        .propose_link(
            StepFence::Lease(a),
            propose(ids::AGY_FEAT_1, LinkKind::Relates, step),
        )
        .await
        .expect(CASE);
    assert_eq!(
        again.proposed_by_step_id,
        Some(later),
        "{CASE}: a live row keeps its proposer against another step too"
    );

    // Self link first, before any read: even an unknown step is refused for it.
    constraint_exactly(
        CASE,
        store
            .propose_link(
                StepFence::Lease(a),
                ProposeLink {
                    from: item,
                    to: item,
                    kind: LinkKind::Relates,
                    step: StepId::new(),
                },
            )
            .await,
        &self_link(item),
        "a link from an item to itself",
    );
    constraint_exactly(
        CASE,
        store
            .propose_link(
                StepFence::Lease(a),
                ProposeLink {
                    from: ids::AGY_FEAT_1,
                    to: item,
                    kind: LinkKind::Relates,
                    step,
                },
            )
            .await,
        &step_writes_own_item(step, ids::AGY_FEAT_1),
        "a link from another item than the run's",
    );
    constraint_exactly(
        CASE,
        store
            .propose_link(
                StepFence::Lease(a),
                propose(ids::VULKAN_FEAT_1, LinkKind::Relates, step),
            )
            .await,
        &link_outside_reach(ids::VULKAN_FEAT_1),
        "a link to an item outside the run's workspaces",
    );
    let unknown = ItemId::new();
    let missing = store
        .propose_link(
            StepFence::Lease(a),
            propose(unknown, LinkKind::Relates, step),
        )
        .await;
    assert!(
        matches!(&missing, Err(StoreError::NotFound { entity: "item", id }) if *id == unknown.to_string()),
        "{CASE}: an unknown `to` is NotFound, got {missing:?}"
    );
    let fenced = store
        .propose_link(
            StepFence::Unleased,
            propose(ids::AGY_FEAT_1, LinkKind::Origin, step),
        )
        .await;
    assert!(
        matches!(fenced, Err(StoreError::Fenced { step: s }) if s == step),
        "{CASE}: an unleased proposal on a leased run is fenced, got {fenced:?}"
    );
    assert!(
        !live_link(CASE, store, item, ids::VULKAN_FEAT_1, LinkKind::Relates).await
            && !live_link(CASE, store, item, ids::AGY_FEAT_1, LinkKind::Origin).await,
        "{CASE}: the refusals wrote no link"
    );

    // I-3: after a stranger takes the run, its old owner neither withdraws nor proposes.
    let b = Uuid::now_v7();
    taken_by(CASE, store, run, a, b).await;
    let stale_withdraw = store
        .withdraw_link(
            StepFence::Lease(a),
            WithdrawLink {
                from: item,
                to: ids::AGY_FEAT_1,
                kind: LinkKind::Relates,
                step,
            },
        )
        .await;
    assert!(
        matches!(stale_withdraw, Err(StoreError::Fenced { step: s }) if s == step),
        "{CASE}: A's withdraw after B took the run is fenced, got {stale_withdraw:?}"
    );
    let stale_propose = store
        .propose_link(
            StepFence::Lease(a),
            propose(ids::AGY_FEAT_1, LinkKind::Supersedes, step),
        )
        .await;
    assert!(
        matches!(stale_propose, Err(StoreError::Fenced { step: s }) if s == step),
        "{CASE}: A's proposal after B took the run is fenced, got {stale_propose:?}"
    );
    assert!(
        !live_link(CASE, store, item, ids::AGY_FEAT_1, LinkKind::Supersedes).await,
        "{CASE}: the fenced proposal wrote no link"
    );
    // A tombstone would revive under `step`; a live row keeps `later`, so the withdraw wrote
    // nothing.
    let kept = store
        .propose_link(
            StepFence::Lease(b),
            propose(ids::AGY_FEAT_1, LinkKind::Relates, step),
        )
        .await
        .expect(CASE);
    assert_eq!(
        (kept.proposed_by_step_id, kept.deleted_at),
        (Some(later), None),
        "{CASE}: the fenced withdraw left the link live under its proposer"
    );
}

/// MOD-11 D13, B-5: [`WriteStore::withdraw_link`] tombstones a live link only when a step of the
/// withdrawing step's run proposed it; another run's link and an importer's are refused, and a
/// link with no live row is `NotFound`.
pub(super) async fn withdraw_link_only_what_this_run_proposed<S: WriteStore>(store: &S) {
    const CASE: &str = "withdraw_link_only_what_this_run_proposed";
    let item = ids::AGY_FIX_1;
    let fence = StepFence::Unleased;
    let (earlier_run, earlier) = agent_step(CASE, store, ids::PROJECT_AGY, item, None).await;
    let theirs = ProposeLink {
        from: item,
        to: ids::AGY_FEAT_1,
        kind: LinkKind::Relates,
        step: earlier,
    };
    store.propose_link(fence, theirs).await.expect(CASE);
    // MOD-144: one live graph run per item, so the earlier run ends before the second starts.
    store
        .finish_run(earlier_run, RunStatus::Cancelled, None, seam_clock())
        .await
        .expect(CASE);
    let (_run, step) = agent_step(CASE, store, ids::PROJECT_AGY, item, None).await;
    let ours = ProposeLink {
        from: item,
        to: ids::AGY_ANA_1,
        kind: LinkKind::Origin,
        step,
    };
    store.propose_link(fence, ours).await.expect(CASE);
    let withdraw = |link: ProposeLink, step: StepId| WithdrawLink {
        from: link.from,
        to: link.to,
        kind: link.kind,
        step,
    };

    constraint_exactly(
        CASE,
        store.withdraw_link(fence, withdraw(theirs, step)).await,
        &link_not_proposed_by_run(&link_key(item, ids::AGY_FEAT_1, LinkKind::Relates)),
        "a live link another run proposed",
    );
    let importer = WithdrawLink {
        from: item,
        to: ids::AGY_ANA_1,
        kind: LinkKind::BlockedBy,
        step,
    };
    constraint_exactly(
        CASE,
        store.withdraw_link(fence, importer).await,
        &link_not_proposed_by_run(&link_key(item, ids::AGY_ANA_1, LinkKind::BlockedBy)),
        "a live importer link",
    );
    assert!(
        live_link(CASE, store, item, ids::AGY_FEAT_1, LinkKind::Relates).await
            && live_link(CASE, store, item, ids::AGY_ANA_1, LinkKind::BlockedBy).await,
        "{CASE}: the refused withdraws left both links live"
    );

    let gone = store
        .withdraw_link(fence, withdraw(ours, step))
        .await
        .expect(CASE);
    assert_eq!(
        (
            gone.from_item_id,
            gone.to_item_id,
            gone.kind,
            gone.proposed_by_step_id
        ),
        (item, ids::AGY_ANA_1, LinkKind::Origin, Some(step)),
        "{CASE}: the withdraw answers the run's own link"
    );
    assert!(
        gone.deleted_at.is_some(),
        "{CASE}: the answered row is the tombstone"
    );
    assert!(
        !live_link(CASE, store, item, ids::AGY_ANA_1, LinkKind::Origin).await,
        "{CASE}: `links` no longer shows the tombstoned edge"
    );
    assert!(
        live_link(CASE, store, item, ids::AGY_ANA_1, LinkKind::BlockedBy).await,
        "{CASE}: the importer's edge between the same items is another row and stays"
    );

    for (link, what) in [
        (withdraw(ours, step), "the tombstone just written"),
        (
            WithdrawLink {
                from: item,
                to: ids::AGY_FEAT_1,
                kind: LinkKind::Supersedes,
                step,
            },
            "a link no row has",
        ),
    ] {
        let missing = store.withdraw_link(fence, link).await;
        let key = link_key(link.from, link.to, link.kind);
        assert!(
            matches!(&missing, Err(StoreError::NotFound { entity: "item_link", id }) if *id == key),
            "{CASE}: {what} is NotFound by its key, got {missing:?}"
        );
    }
    constraint_exactly(
        CASE,
        store
            .withdraw_link(
                fence,
                WithdrawLink {
                    from: ids::AGY_FEAT_1,
                    to: item,
                    kind: LinkKind::Relates,
                    step,
                },
            )
            .await,
        &step_writes_own_item(step, ids::AGY_FEAT_1),
        "a withdraw from another item than the run's",
    );

    // The run is the unit, not the step: a second step of the earlier run withdraws the link its
    // first step proposed.
    let sibling = store
        .create_step(new_run_step(earlier_run, 1, 1, 0))
        .await
        .expect(CASE)
        .id;
    let theirs_gone = store
        .withdraw_link(fence, withdraw(theirs, sibling))
        .await
        .expect(CASE);
    assert_eq!(
        (
            theirs_gone.proposed_by_step_id,
            theirs_gone.deleted_at.is_some()
        ),
        (Some(earlier), true),
        "{CASE}: a step of the proposing run withdraws its sibling's link"
    );
    let unknown = store
        .withdraw_link(fence, withdraw(theirs, StepId::new()))
        .await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: an unknown step is NotFound, got {unknown:?}"
    );
}

/// MOD-11 B-4: [`WriteStore::item_by_key`] resolves a key inside one project: the same key is
/// another item (or none) in another project, and an unknown key is `None`.
pub(super) async fn item_by_key_answers_within_its_project<S: WriteStore>(store: &S) {
    const CASE: &str = "item_by_key_answers_within_its_project";
    for (project, key, expected) in [
        (ids::PROJECT_HTUI, "ANA-2", Some(ids::HTUI_ANA_2)),
        (ids::PROJECT_HTUI, "ANA-1", Some(ids::HTUI_ANA_1)),
        (ids::PROJECT_AGY, "ANA-1", Some(ids::AGY_ANA_1)),
        (ids::PROJECT_AGY, "ANA-2", None),
        (ids::PROJECT_HTUI, "NOPE-9", None),
        (ProjectId::new(), "ANA-1", None),
        // A NUL no key holds (Postgres refuses it as text, `22021`): no item, on both stores.
        (ids::PROJECT_HTUI, "ANA-2\0", None),
        (ids::PROJECT_HTUI, "\0", None),
    ] {
        assert_eq!(
            store.item_by_key(project, key).await.expect(CASE),
            expected,
            "{CASE}: `{key}` in project {project}"
        );
    }
}

// ------------------------------------------------------------------------------------------
// MOD-11 T8 (plan D14, OQ-3, blueprint B-16): the command queue. A row is enqueued `queued`, a
// claim admits the oldest `queued` row of its `(box, class)` while fewer than the class limit
// run, only the claimant beats or finishes it, and a cancel ends it from either live state. The
// reaping of a stale heartbeat needs a clock the suite cannot move on Postgres (F-22).
// ------------------------------------------------------------------------------------------

/// MOD-11 D14: a `queued` row of `class` on the fixture's `R2/prd` step and box, queued at `at`.
pub(super) fn queued_command(class: &str, at: DateTime<Utc>) -> NewCommandRun {
    NewCommandRun {
        id: CommandRunId::new(),
        run_step_id: ids::STEP_R2_PRD,
        box_id: ids::BOX,
        class: class.to_owned(),
        command: format!("make {class}"),
        cwd: "/srv/trees/prd/core".to_owned(),
        status: CommandRunStatus::Queued,
        exit_code: None,
        output: None,
        queued_at: at,
        started_at: None,
        finished_at: None,
    }
}

/// The one `command_run` row `id` names, read back through the step's list.
pub(super) async fn command_row<S: WriteStore>(
    case: &str,
    store: &S,
    id: CommandRunId,
) -> CommandRun {
    store
        .command_runs(ids::STEP_R2_PRD)
        .await
        .expect(case)
        .into_iter()
        .find(|row| row.id == id)
        .unwrap_or_else(|| panic!("{case}: command run {id} reads back"))
}

/// MOD-11 D14, B-16: [`WriteStore::enqueue_command`] writes a `queued` row that
/// [`WriteStore::command_runs`] reads back as written; a row that is not `queued`, or carries a
/// start, a finish, an exit code or an output, is refused before anything is read, and an unknown
/// step is `NotFound` as `record_command_run` answers it.
pub(super) async fn enqueue_command_queues_on_an_existing_step<S: WriteStore>(store: &S) {
    const CASE: &str = "enqueue_command_queues_on_an_existing_step";
    let t0 = seam_clock();
    let new = queued_command("build", t0);
    let written = store.enqueue_command(new.clone()).await.expect(CASE);
    assert_eq!(
        written,
        CommandRun::from(new.clone()),
        "{CASE}: every column is the caller's"
    );
    assert_eq!(
        command_row(CASE, store, new.id).await,
        written,
        "{CASE}: the queued row reads back"
    );

    let refusals = [
        NewCommandRun {
            status: CommandRunStatus::Running,
            ..queued_command("build", t0)
        },
        NewCommandRun {
            status: CommandRunStatus::Done,
            ..queued_command("build", t0)
        },
        NewCommandRun {
            started_at: Some(t0),
            ..queued_command("build", t0)
        },
        NewCommandRun {
            finished_at: Some(t0),
            ..queued_command("build", t0)
        },
        NewCommandRun {
            exit_code: Some(0),
            ..queued_command("build", t0)
        },
        NewCommandRun {
            output: Some("early".to_owned()),
            ..queued_command("build", t0)
        },
        // Refused before the step is read: the B-16 shape first.
        NewCommandRun {
            run_step_id: StepId::new(),
            status: CommandRunStatus::Running,
            ..queued_command("build", t0)
        },
    ];
    for refused in refusals {
        let answer = store.enqueue_command(refused.clone()).await;
        assert_eq!(
            answer,
            Err(StoreError::Constraint(command_not_queued())),
            "{CASE}: {refused:?} is not a queued row"
        );
    }

    let unknown = store
        .enqueue_command(NewCommandRun {
            run_step_id: StepId::new(),
            ..queued_command("build", t0)
        })
        .await;
    assert!(
        matches!(
            unknown,
            Err(StoreError::NotFound {
                entity: "run_step",
                ..
            })
        ),
        "{CASE}: an unknown step is NotFound, got {unknown:?}"
    );
    assert_eq!(
        store
            .command_runs(ids::STEP_R2_PRD)
            .await
            .expect(CASE)
            .len(),
        1,
        "{CASE}: no refusal wrote a row"
    );
}

/// MOD-11 D14: [`WriteStore::claim_command`] admits in `(queued_at, id)` order up to the limit.
/// Three `build` rows on one box under a limit of 2: the youngest asked first is not admitted
/// ahead of the older two, the two oldest run, the third waits until one of them finishes; a
/// `test` row on the same box is another class with its own slots; a limit of 0 reads as 1; an
/// unknown row is `NotFound` and a row already running is not claimable again. Two halves are
/// not here: the limit under racing claimants on two pools,
/// `pg_criteria.rs::concurrent_claims_never_exceed_the_class_limit`, and the reaping of a stale
/// heartbeat, which needs a clock the suite cannot move on Postgres —
/// `a_stale_running_row_is_reaped_by_the_next_claim` on `MemStore` and
/// `pg_criteria.rs::a_stale_heartbeat_is_reaped_by_the_next_claim` by a raw-SQL backdate.
pub(super) async fn claim_command_admits_up_to_the_limit_in_queue_order<S: WriteStore>(store: &S) {
    const CASE: &str = "claim_command_admits_up_to_the_limit_in_queue_order";
    let t0 = seam_clock();
    let first = queued_command("build", t0);
    let second = queued_command("build", t0 + TimeDelta::seconds(1));
    let third = queued_command("build", t0 + TimeDelta::seconds(2));
    // Written youngest first: the order is the rows' `queued_at`, not insertion.
    for new in [&third, &second, &first] {
        store.enqueue_command(new.clone()).await.expect(CASE);
    }
    let claimant = Uuid::now_v7();

    assert_eq!(
        store
            .claim_command(third.id, claimant, 2)
            .await
            .expect(CASE),
        None,
        "{CASE}: the youngest is not admitted ahead of two older rows"
    );
    assert_eq!(
        store
            .claim_command(second.id, claimant, 2)
            .await
            .expect(CASE),
        None,
        "{CASE}: nor the second ahead of the first"
    );
    let admitted = store
        .claim_command(first.id, claimant, 2)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the oldest is admitted"));
    assert_eq!(
        (admitted.id, admitted.status, admitted.started_at.is_some()),
        (first.id, CommandRunStatus::Running, true),
        "{CASE}: the admitted row is running, started now"
    );
    assert_eq!(
        (
            admitted.finished_at,
            admitted.exit_code,
            admitted.output.clone()
        ),
        (None, None, None),
        "{CASE}: and nothing else moved"
    );
    assert_eq!(
        command_row(CASE, store, first.id).await,
        admitted,
        "{CASE}: the answer is the stored row"
    );
    assert!(
        store
            .claim_command(second.id, Uuid::now_v7(), 2)
            .await
            .expect(CASE)
            .is_some(),
        "{CASE}: the second is admitted under the limit, by any claimant"
    );
    assert_eq!(
        store
            .claim_command(third.id, claimant, 2)
            .await
            .expect(CASE),
        None,
        "{CASE}: two running: the third waits"
    );

    // Another class on the same box has its own slots.
    let other_class = queued_command("test", t0 + TimeDelta::seconds(3));
    store
        .enqueue_command(other_class.clone())
        .await
        .expect(CASE);
    assert!(
        store
            .claim_command(other_class.id, claimant, 0)
            .await
            .expect(CASE)
            .is_some(),
        "{CASE}: `test` is admitted beside two `build` rows; a limit of 0 reads as 1"
    );
    let crowded = queued_command("test", t0 + TimeDelta::seconds(4));
    store.enqueue_command(crowded.clone()).await.expect(CASE);
    assert_eq!(
        store
            .claim_command(crowded.id, claimant, 0)
            .await
            .expect(CASE),
        None,
        "{CASE}: and a limit of 0 admits exactly one"
    );

    assert!(
        store
            .finish_command(
                first.id,
                claimant,
                CommandRunStatus::Done,
                Some(0),
                Some("built".to_owned())
            )
            .await
            .expect(CASE),
        "{CASE}: the first finishes"
    );
    let third_admitted = store
        .claim_command(third.id, claimant, 2)
        .await
        .expect(CASE);
    assert_eq!(
        third_admitted.map(|row| (row.id, row.status)),
        Some((third.id, CommandRunStatus::Running)),
        "{CASE}: a finished row frees its slot for the next in line"
    );

    let again = store.claim_command(third.id, claimant, 2).await;
    assert_eq!(
        again,
        Err(StoreError::Constraint(command_not_claimable(
            CommandRunStatus::Running
        ))),
        "{CASE}: a running row is not claimable again"
    );
    let unknown_id = CommandRunId::new();
    let unknown = store.claim_command(unknown_id, claimant, 2).await;
    assert_eq!(
        unknown,
        Err(StoreError::NotFound {
            entity: "command_run",
            id: unknown_id.to_string(),
        }),
        "{CASE}: an unknown row is NotFound"
    );
}

/// MOD-11 D14: only the claimant beats or finishes a running row. A stranger's beat and finish
/// answer `false` and move nothing; the claimant's finish lands its status, exit code and output
/// with a finish instant, after which its own beat is `false`; finishing to `queued` or `running`
/// is refused before anything is read. A claimant may end its row `cancelled` with no exit code
/// and its output (MOD-78 D4).
pub(super) async fn beat_and_finish_need_the_claimant<S: WriteStore>(store: &S) {
    const CASE: &str = "beat_and_finish_need_the_claimant";
    let new = queued_command("build", seam_clock());
    store.enqueue_command(new.clone()).await.expect(CASE);
    let claimant = Uuid::now_v7();
    let stranger = Uuid::now_v7();

    assert!(
        !store.beat_command(new.id, claimant).await.expect(CASE),
        "{CASE}: a queued row has no claimant to beat"
    );
    let running = store
        .claim_command(new.id, claimant, 1)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the row is admitted"));

    assert!(
        store.beat_command(new.id, claimant).await.expect(CASE),
        "{CASE}: the claimant beats"
    );
    assert!(
        !store.beat_command(new.id, stranger).await.expect(CASE),
        "{CASE}: a stranger does not"
    );
    assert!(
        !store
            .finish_command(
                new.id,
                stranger,
                CommandRunStatus::Done,
                Some(0),
                Some("not mine".to_owned())
            )
            .await
            .expect(CASE),
        "{CASE}: nor finishes it"
    );
    assert_eq!(
        command_row(CASE, store, new.id).await,
        running,
        "{CASE}: the stranger moved nothing"
    );

    for status in [CommandRunStatus::Queued, CommandRunStatus::Running] {
        let refused = store
            .finish_command(new.id, claimant, status, None, None)
            .await;
        assert_eq!(
            refused,
            Err(StoreError::Constraint(command_finish_status(status))),
            "{CASE}: `{status}` is not an end"
        );
    }
    assert_eq!(
        command_row(CASE, store, new.id).await,
        running,
        "{CASE}: the refusals moved nothing"
    );

    assert!(
        store
            .finish_command(
                new.id,
                claimant,
                CommandRunStatus::Done,
                Some(3),
                Some("3 tests failed".to_owned())
            )
            .await
            .expect(CASE),
        "{CASE}: the claimant finishes"
    );
    let done = command_row(CASE, store, new.id).await;
    assert_eq!(
        (done.status, done.exit_code, done.output.as_deref()),
        (CommandRunStatus::Done, Some(3), Some("3 tests failed")),
        "{CASE}: status, exit code and output land"
    );
    assert!(done.finished_at.is_some(), "{CASE}: with a finish instant");
    assert_eq!(
        done.started_at, running.started_at,
        "{CASE}: the start is the claim's"
    );
    assert!(
        !store.beat_command(new.id, claimant).await.expect(CASE),
        "{CASE}: a finished row has no claimant to beat"
    );
    assert!(
        !store
            .finish_command(new.id, claimant, CommandRunStatus::Failed, None, None)
            .await
            .expect(CASE),
        "{CASE}: nor to finish it twice"
    );
    assert_eq!(
        command_row(CASE, store, new.id).await,
        done,
        "{CASE}: the second finish moved nothing"
    );

    // MOD-78 D4: a claimant stopped on a lost lease ends its row `cancelled`, with no exit code
    // and the output it kept.
    let lost = queued_command("build", seam_clock() + TimeDelta::seconds(1));
    store.enqueue_command(lost.clone()).await.expect(CASE);
    store
        .claim_command(lost.id, claimant, 1)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the second row is admitted"));
    assert!(
        store
            .finish_command(
                lost.id,
                claimant,
                CommandRunStatus::Cancelled,
                None,
                Some("x".to_owned())
            )
            .await
            .expect(CASE),
        "{CASE}: the claimant finishes its row cancelled"
    );
    let cancelled = command_row(CASE, store, lost.id).await;
    assert_eq!(
        (
            cancelled.status,
            cancelled.exit_code,
            cancelled.output.as_deref()
        ),
        (CommandRunStatus::Cancelled, None, Some("x")),
        "{CASE}: cancelled, no exit code, the output kept"
    );
    assert!(
        cancelled.finished_at.is_some(),
        "{CASE}: with a finish instant"
    );
}

/// MOD-11 D14: [`WriteStore::cancel_command`] ends a `queued` or `running` row as `cancelled`
/// with a finish instant; a running row's claimant then beats `false`, which is the executor's
/// signal to kill its child. A terminal row answers `false` and stays as it is, a cancelled row
/// is not claimable, and an unknown row is `NotFound`.
pub(super) async fn cancel_command_ends_a_queued_or_running_row<S: WriteStore>(store: &S) {
    const CASE: &str = "cancel_command_ends_a_queued_or_running_row";
    let t0 = seam_clock();
    let queued = queued_command("build", t0);
    let running = queued_command("build", t0 + TimeDelta::seconds(1));
    store.enqueue_command(queued.clone()).await.expect(CASE);
    store.enqueue_command(running.clone()).await.expect(CASE);

    assert!(
        store.cancel_command(queued.id).await.expect(CASE),
        "{CASE}: a queued row is cancelled"
    );
    let cancelled = command_row(CASE, store, queued.id).await;
    assert_eq!(
        (cancelled.status, cancelled.finished_at.is_some()),
        (CommandRunStatus::Cancelled, true),
        "{CASE}: cancelled, with a finish instant"
    );
    assert_eq!(
        store.claim_command(queued.id, Uuid::now_v7(), 1).await,
        Err(StoreError::Constraint(command_not_claimable(
            CommandRunStatus::Cancelled
        ))),
        "{CASE}: a cancelled row is not claimable"
    );

    let claimant = Uuid::now_v7();
    assert!(
        store
            .claim_command(running.id, claimant, 1)
            .await
            .expect(CASE)
            .is_some(),
        "{CASE}: the next row is admitted: a cancelled row is no longer in line"
    );
    assert!(
        store.cancel_command(running.id).await.expect(CASE),
        "{CASE}: a running row is cancelled"
    );
    let stopped = command_row(CASE, store, running.id).await;
    assert_eq!(
        (stopped.status, stopped.finished_at.is_some()),
        (CommandRunStatus::Cancelled, true),
        "{CASE}: cancelled, with a finish instant"
    );
    assert!(
        !store.beat_command(running.id, claimant).await.expect(CASE),
        "{CASE}: the claimant's next beat answers false"
    );
    assert!(
        !store
            .finish_command(running.id, claimant, CommandRunStatus::Done, Some(0), None)
            .await
            .expect(CASE),
        "{CASE}: and its finish lands nothing"
    );
    assert_eq!(
        command_row(CASE, store, running.id).await,
        stopped,
        "{CASE}: the row stays cancelled"
    );

    assert!(
        !store.cancel_command(running.id).await.expect(CASE),
        "{CASE}: a terminal row answers false"
    );
    assert_eq!(
        command_row(CASE, store, running.id).await,
        stopped,
        "{CASE}: and stays as it is"
    );
    let unknown_id = CommandRunId::new();
    assert_eq!(
        store.cancel_command(unknown_id).await,
        Err(StoreError::NotFound {
            entity: "command_run",
            id: unknown_id.to_string(),
        }),
        "{CASE}: an unknown row is NotFound"
    );
}

// ------------------------------------------------------------------------------------------
// MOD-152 T1 (plan D1, D5): the command log. One scrubbed text per `command_run` row, written by
// the runner before the row ends, read back by the owning run's later steps.
// ------------------------------------------------------------------------------------------

/// A [`CommandLog`] for `id` with `text`, written at `at`.
pub(super) fn command_log(id: CommandRunId, text: &str, at: DateTime<Utc>) -> CommandLog {
    CommandLog {
        command_run_id: id,
        text: text.to_owned(),
        truncated: false,
        total_bytes: text.len() as u64,
        written_at: at,
    }
}

/// MOD-152 D5: [`WriteStore::put_command_log`] upserts by row id (the second write replaces the
/// first, every column), accepts a text of exactly [`COMMAND_LOG_STORE_MAX`] bytes, refuses one
/// byte more as `Constraint` and writes nothing, and names an unknown row `NotFound`.
pub(super) async fn put_command_log_upserts_by_row<S: WriteStore>(store: &S) {
    const CASE: &str = "put_command_log_upserts_by_row";
    let t0 = seam_clock();
    let row = queued_command("build", t0);
    store.enqueue_command(row.clone()).await.expect(CASE);

    let first = command_log(row.id, "first\n", t0);
    store.put_command_log(first.clone()).await.expect(CASE);
    let stored = store
        .command_log_of_run(ids::RUN_2, Some(row.id))
        .await
        .expect(CASE)
        .expect(CASE);
    assert_eq!(stored.log, Some(first), "{CASE}: the log reads back");

    let second = CommandLog {
        command_run_id: row.id,
        text: "second\n".to_owned(),
        truncated: true,
        total_bytes: 9_999_999_999,
        written_at: t0 + TimeDelta::seconds(5),
    };
    store.put_command_log(second.clone()).await.expect(CASE);
    let replaced = store
        .command_log_of_run(ids::RUN_2, Some(row.id))
        .await
        .expect(CASE)
        .expect(CASE);
    assert_eq!(
        replaced.log,
        Some(second.clone()),
        "{CASE}: a second write replaces the first, every column"
    );

    let max = command_log(row.id, &"x".repeat(COMMAND_LOG_STORE_MAX), t0);
    store.put_command_log(max.clone()).await.expect(CASE);
    let over = command_log(row.id, &"x".repeat(COMMAND_LOG_STORE_MAX + 1), t0);
    assert!(
        matches!(
            store.put_command_log(over).await,
            Err(StoreError::Constraint(_))
        ),
        "{CASE}: one byte over the store's maximum is a Constraint"
    );
    let kept = store
        .command_log_of_run(ids::RUN_2, Some(row.id))
        .await
        .expect(CASE)
        .expect(CASE);
    assert_eq!(kept.log, Some(max), "{CASE}: and the refusal wrote nothing");

    let unknown = CommandRunId::new();
    assert_eq!(
        store.put_command_log(command_log(unknown, "x", t0)).await,
        Err(StoreError::NotFound {
            entity: "command_run",
            id: unknown.to_string(),
        }),
        "{CASE}: an unknown row is NotFound"
    );
}

/// MOD-152 D5: [`WriteStore::command_log_of_run`] answers a row of the run with its log (or none
/// yet); `id: None` is the run's latest row by `queued_at` across its steps; a row of another run,
/// an unknown row and a run with no command row answer `None`.
pub(super) async fn command_log_of_run_reads_the_callers_runs_rows<S: WriteStore>(store: &S) {
    const CASE: &str = "command_log_of_run_reads_the_callers_runs_rows";
    let t0 = seam_clock();
    assert_eq!(
        store
            .command_log_of_run(ids::RUN_2, None)
            .await
            .expect(CASE),
        None,
        "{CASE}: a run with no command row answers None"
    );

    let older = queued_command("build", t0);
    let newer = queued_command("test", t0 + TimeDelta::seconds(10));
    let foreign = NewCommandRun {
        run_step_id: ids::STEP_R3_RESEARCH_A,
        ..queued_command("build", t0 + TimeDelta::seconds(20))
    };
    for new in [&older, &newer, &foreign] {
        store.enqueue_command((*new).clone()).await.expect(CASE);
    }
    let log = command_log(older.id, "older\n", t0);
    store.put_command_log(log.clone()).await.expect(CASE);

    let by_id = store
        .command_log_of_run(ids::RUN_2, Some(older.id))
        .await
        .expect(CASE)
        .expect(CASE);
    assert_eq!(
        (by_id.row.id, by_id.log),
        (older.id, Some(log)),
        "{CASE}: a row of the run reads with its log"
    );
    let latest = store
        .command_log_of_run(ids::RUN_2, None)
        .await
        .expect(CASE)
        .expect(CASE);
    assert_eq!(
        (latest.row.id, latest.log),
        (newer.id, None),
        "{CASE}: id None is the latest row of the run by queued_at, and it has no log yet"
    );
    assert_eq!(
        latest.row,
        command_row(CASE, store, newer.id).await,
        "{CASE}: the row is the stored row"
    );

    assert_eq!(
        store
            .command_log_of_run(ids::RUN_2, Some(foreign.id))
            .await
            .expect(CASE),
        None,
        "{CASE}: a row of another run answers None"
    );
    assert_eq!(
        store
            .command_log_of_run(ids::RUN_2, Some(CommandRunId::new()))
            .await
            .expect(CASE),
        None,
        "{CASE}: an unknown row answers None"
    );
    let other = store
        .command_log_of_run(ids::RUN_3, None)
        .await
        .expect(CASE)
        .expect(CASE);
    assert_eq!(
        other.row.id, foreign.id,
        "{CASE}: the other run's latest row is its own"
    );
}

/// MOD-152 D1: a log goes with its row (`ON DELETE CASCADE`): deleting the project that owns the
/// step succeeds with a log in place, and the log is no longer readable.
pub(super) async fn command_log_goes_with_its_step<S: WriteStore>(store: &S) {
    const CASE: &str = "command_log_goes_with_its_step";
    let t0 = seam_clock();
    let row = queued_command("build", t0);
    store.enqueue_command(row.clone()).await.expect(CASE);
    store
        .put_command_log(command_log(row.id, "gone\n", t0))
        .await
        .expect(CASE);
    store.delete_project(ids::PROJECT_HTUI).await.expect(CASE);
    assert_eq!(
        store
            .command_log_of_run(ids::RUN_2, Some(row.id))
            .await
            .expect(CASE),
        None,
        "{CASE}: the row and its log are gone"
    );
    let reborn = CommandRunId::new();
    assert!(
        matches!(
            store.put_command_log(command_log(reborn, "x", t0)).await,
            Err(StoreError::NotFound { .. })
        ),
        "{CASE}: nothing is left to write to"
    );
}

/// MOD-78 D1, D2: [`WriteStore::lease_holds`] answers whether the run's `lease_owner` is the
/// fence's owner, `IS NOT DISTINCT FROM`: a claimed run holds its owner's fence and no other, a
/// taken run its taker's, an expired lease nobody took still its owner's (owner only, never the
/// expiry), a released run and a chat run `Unleased`. An unknown run is `NotFound`.
pub(super) async fn lease_holds_reads_the_owner<S: WriteStore>(store: &S) {
    const CASE: &str = "lease_holds_reads_the_owner";
    let at = seam_clock();
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let (run, _) = leased_step(CASE, store, a, at).await;
    assert_eq!(
        (
            store
                .lease_holds(run, StepFence::Lease(a))
                .await
                .expect(CASE),
            store
                .lease_holds(run, StepFence::Lease(b))
                .await
                .expect(CASE),
            store
                .lease_holds(run, StepFence::Unleased)
                .await
                .expect(CASE),
        ),
        (true, false, false),
        "{CASE}: A's claim holds A's fence and no other"
    );

    taken_by(CASE, store, run, a, b).await;
    assert_eq!(
        (
            store
                .lease_holds(run, StepFence::Lease(a))
                .await
                .expect(CASE),
            store
                .lease_holds(run, StepFence::Lease(b))
                .await
                .expect(CASE),
        ),
        (false, true),
        "{CASE}: once B takes the lease, B's fence holds and A's does not"
    );

    assert!(
        store
            .refresh_lease(run, b, TimeDelta::zero())
            .await
            .expect(CASE),
        "{CASE}: B's lease lapses"
    );
    assert!(
        store
            .lease_holds(run, StepFence::Lease(b))
            .await
            .expect(CASE),
        "{CASE}: an expired lease nobody took still holds (D2: owner only)"
    );

    assert!(
        store.release_lease(run, b).await.expect(CASE),
        "{CASE}: B releases the run"
    );
    assert_eq!(
        (
            store
                .lease_holds(run, StepFence::Unleased)
                .await
                .expect(CASE),
            store
                .lease_holds(run, StepFence::Lease(b))
                .await
                .expect(CASE),
        ),
        (true, false),
        "{CASE}: a released run holds `Unleased` and no owner"
    );

    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    store.start_chat_run(&chat).await.expect(CASE);
    assert_eq!(
        (
            store
                .lease_holds(chat.run_id, StepFence::Unleased)
                .await
                .expect(CASE),
            store
                .lease_holds(chat.run_id, StepFence::Lease(a))
                .await
                .expect(CASE),
        ),
        (true, false),
        "{CASE}: a chat run holds no lease, so `Unleased` holds there"
    );

    assert!(
        matches!(
            store.lease_holds(RunId::new(), StepFence::Unleased).await,
            Err(StoreError::NotFound { entity: "run", .. })
        ),
        "{CASE}: an unknown run is NotFound"
    );
}

/// The token a queue write on `target` presents for `key` now: the read's, or `Stamp(None)` when
/// the row is absent. Postgres seeds `max_concurrent_items` and `scheduler_window` app rows
/// (`0003_orchestration.sql`) and the Mem demo seeds neither, so a case never assumes which.
pub(super) async fn queue_token<S: WriteStore>(
    store: &S,
    case: &str,
    target: QueueTarget,
    key: QueueSetting,
) -> QueueToken {
    store
        .queue_setting(target, key)
        .await
        .expect(case)
        .map_or(QueueToken::Stamp(None), |stored| stored.token)
}

/// MOD-12 M2 D9: a project key merges into `project.settings` under CAS on `updated_at`, exactly
/// `set_setting`'s project rung, and every other key of the blob survives.
pub(super) async fn queue_setting_on_a_project_merges_under_cas_and_keeps_foreign_keys<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str = "queue_setting_on_a_project_merges_under_cas_and_keeps_foreign_keys";
    let target = QueueTarget::Project(ids::PROJECT_HTUI);
    let key = QueueSetting::PerTokenCapBatch;
    let project = store
        .project(ids::PROJECT_HTUI)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the fixture project"));
    let before = settings_map(CASE, &project.settings);
    assert!(
        !before.is_empty(),
        "{CASE}: the fixture seeds keys this write must not disturb"
    );
    let read = store
        .queue_setting(target, key)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: a present project answers Some"));
    assert_eq!(
        read,
        QueueStored {
            value: before.get(key.as_str()).cloned(),
            token: QueueToken::Stamp(Some(project.updated_at)),
        },
        "{CASE}: the read carries the project's updated_at"
    );

    for token in [QueueToken::Stamp(None), QueueToken::EditVersion(0)] {
        let refused = store
            .set_queue_setting(target, key, json!(1_500_000), token)
            .await;
        assert_eq!(
            refused,
            Err(StoreError::Constraint(
                queue_token_refusal(key, target, token, false)
                    .unwrap_or_else(|| panic!("{CASE}: {token:?} is refused on a project"))
            )),
            "{CASE}: a token of the wrong kind is refused before the row"
        );
    }

    let written = applied(
        CASE,
        store
            .set_queue_setting(target, key, json!(1_500_000), read.token)
            .await
            .expect(CASE),
    );
    assert_eq!(written.value, Some(json!(1_500_000)), "{CASE}: as written");
    assert!(
        matches!(written.token, QueueToken::Stamp(Some(_))),
        "{CASE}: the next token is the project's new updated_at, got {:?}",
        written.token
    );
    assert_eq!(
        store.queue_setting(target, key).await.expect(CASE),
        Some(written.clone()),
        "{CASE}: the read answers what was written"
    );
    let merged = settings_map(
        CASE,
        &store
            .project(ids::PROJECT_HTUI)
            .await
            .expect(CASE)
            .unwrap_or_else(|| panic!("{CASE}: the project survives its own settings write"))
            .settings,
    );
    assert_eq!(
        merged.get(key.as_str()),
        Some(&json!(1_500_000)),
        "{CASE}: the cap is stored in micros under its key"
    );
    for (name, value) in &before {
        if name != key.as_str() {
            assert_eq!(
                merged.get(name),
                Some(value),
                "{CASE}: `{name}` survived the merge"
            );
        }
    }

    let spent = stale(
        CASE,
        store
            .set_queue_setting(target, key, json!(1), read.token)
            .await
            .expect(CASE),
    );
    assert_eq!(
        spent, written,
        "{CASE}: the CAS is on project.updated_at, which the merge advanced"
    );
    assert_eq!(
        store.queue_setting(target, key).await.expect(CASE),
        Some(written),
        "{CASE}: a stale write wrote nothing"
    );

    let unknown = QueueTarget::Project(ProjectId::new());
    assert_eq!(
        store.queue_setting(unknown, key).await.expect(CASE),
        None,
        "{CASE}: an absent project answers None"
    );
    let missing = store
        .set_queue_setting(unknown, key, json!(1), read.token)
        .await;
    assert!(
        matches!(
            missing,
            Err(StoreError::NotFound {
                entity: "project",
                ..
            })
        ),
        "{CASE}: an unknown project is NotFound, got {missing:?}"
    );
}

/// MOD-12 M2 D9: an app key upserts its `app_setting` row under `set_setting`'s `expected` rule:
/// `Stamp(None)` inserts, a second `Stamp(None)` is `Stale` carrying the row, the fresh token
/// updates.
pub(super) async fn queue_setting_on_app_upserts_and_refuses_a_stale_token<S: WriteStore>(
    store: &S,
) {
    const CASE: &str = "queue_setting_on_app_upserts_and_refuses_a_stale_token";
    let target = QueueTarget::App;
    let key = QueueSetting::MinBudgetForNewAttempt;
    assert_eq!(
        store.queue_setting(target, key).await.expect(CASE),
        None,
        "{CASE}: the minimum budget is seeded by neither store"
    );

    let inserted = applied(
        CASE,
        store
            .set_queue_setting(target, key, json!(250_000), QueueToken::Stamp(None))
            .await
            .expect(CASE),
    );
    assert_eq!(inserted.value, Some(json!(250_000)), "{CASE}: as written");
    assert!(
        matches!(inserted.token, QueueToken::Stamp(Some(_))),
        "{CASE}: the row's updated_at is the next token, got {:?}",
        inserted.token
    );
    assert_eq!(
        store.queue_setting(target, key).await.expect(CASE),
        Some(inserted.clone()),
        "{CASE}: the read answers the row"
    );

    let occupied = stale(
        CASE,
        store
            .set_queue_setting(target, key, json!(300_000), QueueToken::Stamp(None))
            .await
            .expect(CASE),
    );
    assert_eq!(
        occupied, inserted,
        "{CASE}: `Stamp(None)` against a row that exists is Stale, never an overwrite"
    );

    let updated = applied(
        CASE,
        store
            .set_queue_setting(target, key, json!(300_000), inserted.token)
            .await
            .expect(CASE),
    );
    assert_eq!(updated.value, Some(json!(300_000)), "{CASE}: the update");
    let spent = stale(
        CASE,
        store
            .set_queue_setting(target, key, json!(400_000), inserted.token)
            .await
            .expect(CASE),
    );
    assert_eq!(spent, updated, "{CASE}: the first token is spent");
    assert_eq!(
        store.queue_setting(target, key).await.expect(CASE),
        Some(updated),
        "{CASE}: a stale write wrote nothing"
    );

    let limit = QueueSetting::MaxConcurrentItems;
    let token = queue_token(store, CASE, target, limit).await;
    let written = applied(
        CASE,
        store
            .set_queue_setting(target, limit, json!(3), token)
            .await
            .expect(CASE),
    );
    assert_eq!(
        written.value,
        Some(json!(3)),
        "{CASE}: the app's limit is written whatever its seed"
    );
    assert_eq!(
        store.queue_setting(target, limit).await.expect(CASE),
        Some(written),
        "{CASE}: and read back"
    );
}

/// MOD-12 M2 D9: a clear removes the key on every target, answering `Applied { value: None }`;
/// on `App` no row is left, so the token is `Stamp(None)` and the read answers `None`.
pub(super) async fn clear_queue_setting_removes_the_key_on_every_target<S: WriteStore>(store: &S) {
    const CASE: &str = "clear_queue_setting_removes_the_key_on_every_target";

    // App.
    let key = QueueSetting::MinBudgetForNewAttempt;
    let row = applied(
        CASE,
        store
            .set_queue_setting(QueueTarget::App, key, json!(5), QueueToken::Stamp(None))
            .await
            .expect(CASE),
    );
    let no_token = store
        .clear_queue_setting(QueueTarget::App, key, QueueToken::Stamp(None))
        .await;
    assert_eq!(
        no_token,
        Err(StoreError::Constraint(
            queue_token_refusal(key, QueueTarget::App, QueueToken::Stamp(None), true)
                .unwrap_or_else(|| panic!("{CASE}: a clear needs a token"))
        )),
        "{CASE}: an App clear with `Stamp(None)` is refused"
    );
    let cleared = applied(
        CASE,
        store
            .clear_queue_setting(QueueTarget::App, key, row.token)
            .await
            .expect(CASE),
    );
    assert_eq!(
        cleared,
        QueueStored {
            value: None,
            token: QueueToken::Stamp(None),
        },
        "{CASE}: an App clear leaves no row to carry a token"
    );
    assert_eq!(
        store
            .queue_setting(QueueTarget::App, key)
            .await
            .expect(CASE),
        None,
        "{CASE}: the row is gone"
    );
    let gone = store
        .clear_queue_setting(QueueTarget::App, key, row.token)
        .await;
    assert!(
        matches!(
            gone,
            Err(StoreError::NotFound {
                entity: "app_setting",
                ..
            })
        ),
        "{CASE}: a token over an absent app_setting row is NotFound, got {gone:?}"
    );
    let gone = store
        .set_queue_setting(QueueTarget::App, key, json!(5), row.token)
        .await;
    assert!(
        matches!(
            gone,
            Err(StoreError::NotFound {
                entity: "app_setting",
                ..
            })
        ),
        "{CASE}: so is a set with that token, got {gone:?}"
    );

    // Project.
    let target = QueueTarget::Project(ids::PROJECT_HTUI);
    let key = QueueSetting::PerTokenCapRun;
    let token = queue_token(store, CASE, target, key).await;
    let row = applied(
        CASE,
        store
            .set_queue_setting(target, key, json!(0), token)
            .await
            .expect(CASE),
    );
    assert_eq!(row.value, Some(json!(0)), "{CASE}: `0` is a real cap");
    let cleared = applied(
        CASE,
        store
            .clear_queue_setting(target, key, row.token)
            .await
            .expect(CASE),
    );
    assert_eq!(cleared.value, None, "{CASE}: a project clear has no value");
    assert!(
        matches!(cleared.token, QueueToken::Stamp(Some(_))),
        "{CASE}: the project's new updated_at, got {:?}",
        cleared.token
    );
    assert_eq!(
        store.queue_setting(target, key).await.expect(CASE),
        Some(cleared.clone()),
        "{CASE}: a present project without the key answers Some(value: None)"
    );
    let settings = store
        .project(ids::PROJECT_HTUI)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the project survives the clear"))
        .settings;
    assert!(
        settings.get(key.as_str()).is_none(),
        "{CASE}: the key left project.settings, got {settings}"
    );
    let again = applied(
        CASE,
        store
            .clear_queue_setting(target, key, cleared.token)
            .await
            .expect(CASE),
    );
    assert_eq!(again.value, None, "{CASE}: clearing an absent key applies");
    let stale_clear = stale(
        CASE,
        store
            .clear_queue_setting(target, key, cleared.token)
            .await
            .expect(CASE),
    );
    assert_eq!(stale_clear, again, "{CASE}: a project clear is a CAS too");
    let missing = store
        .clear_queue_setting(QueueTarget::Project(ProjectId::new()), key, cleared.token)
        .await;
    assert!(
        matches!(
            missing,
            Err(StoreError::NotFound {
                entity: "project",
                ..
            })
        ),
        "{CASE}: an unknown project is NotFound, got {missing:?}"
    );

    // Box.
    let target = QueueTarget::Box(ids::BOX);
    let key = QueueSetting::MaxConcurrentItems;
    let read = store
        .queue_setting(target, key)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: the demo box answers Some"));
    assert_eq!(
        read,
        QueueStored {
            value: Some(json!(2)),
            token: QueueToken::EditVersion(0),
        },
        "{CASE}: the demo box's limit and edit_version"
    );
    let cleared = applied(
        CASE,
        store
            .clear_queue_setting(target, key, read.token)
            .await
            .expect(CASE),
    );
    assert_eq!(
        cleared,
        QueueStored {
            value: None,
            token: QueueToken::EditVersion(1),
        },
        "{CASE}: a box clear bumps edit_version"
    );
    assert_eq!(
        demo_box_settings(store, CASE).await,
        json!({}),
        "{CASE}: the key left box.settings"
    );
    assert_eq!(
        store.queue_setting(target, key).await.expect(CASE),
        Some(cleared),
        "{CASE}: a present box without the key answers Some(value: None)"
    );
    let again = applied(
        CASE,
        store
            .clear_queue_setting(target, key, QueueToken::EditVersion(1))
            .await
            .expect(CASE),
    );
    assert_eq!(
        again.token,
        QueueToken::EditVersion(2),
        "{CASE}: clearing an absent key applies and still bumps the guard"
    );
    let missing = store
        .clear_queue_setting(
            QueueTarget::Box(BoxId::new()),
            key,
            QueueToken::EditVersion(0),
        )
        .await;
    assert!(
        matches!(missing, Err(StoreError::NotFound { entity: "box", .. })),
        "{CASE}: an unknown box is NotFound, got {missing:?}"
    );
}

/// MOD-12 M2 D9: the box key merges into `box.settings` under the same `edit_version` guard as
/// [`WriteStore::edit_box`], bumps it, and keeps `executor`; a write by either spends the other's
/// token, because there is one guard.
pub(super) async fn queue_setting_on_a_box_merges_under_edit_version_and_keeps_executor<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str = "queue_setting_on_a_box_merges_under_edit_version_and_keeps_executor";
    let target = QueueTarget::Box(ids::BOX);
    let key = QueueSetting::MaxConcurrentItems;
    let worker = store
        .edit_box(ids::BOX, 0, executor_edit(Executor::Worker))
        .await
        .expect(CASE);
    let CasOutcome::Applied(worker) = worker else {
        panic!("{CASE}: the executor edit applies, got {worker:?}");
    };
    assert_eq!(worker.edit_version, 1, "{CASE}: the edit moved the token");
    assert_eq!(
        store.queue_setting(target, key).await.expect(CASE),
        Some(QueueStored {
            value: Some(json!(2)),
            token: QueueToken::EditVersion(1),
        }),
        "{CASE}: the read carries edit_version"
    );

    let written = applied(
        CASE,
        store
            .set_queue_setting(target, key, json!(3), QueueToken::EditVersion(1))
            .await
            .expect(CASE),
    );
    assert_eq!(
        written,
        QueueStored {
            value: Some(json!(3)),
            token: QueueToken::EditVersion(2),
        },
        "{CASE}: as written, edit_version bumped"
    );
    assert_eq!(
        demo_box_settings(store, CASE).await,
        json!({"max_concurrent_items": 3, "executor": "worker"}),
        "{CASE}: the limit is merged and the executor survives"
    );
    let row = store
        .boxes()
        .await
        .expect(CASE)
        .into_iter()
        .find(|record| record.row.id == ids::BOX)
        .unwrap_or_else(|| panic!("{CASE}: the fixture has its box"))
        .row;
    assert_eq!(row.edit_version, 2, "{CASE}: the row's guard moved");
    assert_eq!(
        row.declared_tags, worker.declared_tags,
        "{CASE}: no column but settings and edit_version changes"
    );

    let spent = stale(
        CASE,
        store
            .set_queue_setting(target, key, json!(4), QueueToken::EditVersion(1))
            .await
            .expect(CASE),
    );
    assert_eq!(spent, written, "{CASE}: edit_version 1 is spent");
    let editor = store
        .edit_box(ids::BOX, 1, executor_edit(Executor::Tui))
        .await
        .expect(CASE);
    assert!(
        matches!(&editor, CasOutcome::Stale(row) if row.edit_version == 2),
        "{CASE}: an edit_box on the old version is Stale too (one guard), got {editor:?}"
    );
    assert_eq!(
        demo_box_settings(store, CASE).await,
        json!({"max_concurrent_items": 3, "executor": "worker"}),
        "{CASE}: neither stale write wrote"
    );

    let unknown = QueueTarget::Box(BoxId::new());
    assert_eq!(
        store.queue_setting(unknown, key).await.expect(CASE),
        None,
        "{CASE}: an unknown box answers None"
    );
    let missing = store
        .set_queue_setting(unknown, key, json!(3), QueueToken::EditVersion(0))
        .await;
    assert!(
        matches!(missing, Err(StoreError::NotFound { entity: "box", .. })),
        "{CASE}: an unknown box is NotFound, got {missing:?}"
    );
}

/// MOD-12 M2 D9: precedence. A key the target does not take, then a token of the wrong kind, then
/// the validator, all before the row: a bad value on a spent token is `Constraint`, not `Stale`,
/// and nothing is written.
pub(super) async fn queue_setting_refuses_a_foreign_key_and_a_bad_value_before_the_row<
    S: WriteStore,
>(
    store: &S,
) {
    const CASE: &str = "queue_setting_refuses_a_foreign_key_and_a_bad_value_before_the_row";
    let boxes = store.boxes().await.expect(CASE);
    let project = store.project(ids::PROJECT_HTUI).await.expect(CASE);
    let box_target = QueueTarget::Box(ids::BOX);

    for (target, key) in [
        (QueueTarget::App, QueueSetting::PerTokenCapRun),
        (box_target, QueueSetting::SchedulerWindow),
        (
            QueueTarget::Project(ids::PROJECT_HTUI),
            QueueSetting::MaxConcurrentItems,
        ),
    ] {
        let sentence = queue_target_refusal(key, target)
            .unwrap_or_else(|| panic!("{CASE}: `{key}` is foreign on {target:?}"));
        let refused = StoreError::Constraint(sentence);
        // A token of the wrong kind as well: the key's refusal wins.
        let token = QueueToken::EditVersion(0);
        assert_eq!(
            store
                .set_queue_setting(target, key, json!(1), token)
                .await
                .expect_err(CASE),
            refused,
            "{CASE}: set `{key}` on {target:?}"
        );
        assert_eq!(
            store
                .clear_queue_setting(target, key, token)
                .await
                .expect_err(CASE),
            refused,
            "{CASE}: clear `{key}` on {target:?}"
        );
        assert_eq!(
            store.queue_setting(target, key).await.expect_err(CASE),
            refused,
            "{CASE}: read `{key}` on {target:?}"
        );
    }
    assert_eq!(
        queue_target_refusal(QueueSetting::PerTokenCapRun, QueueTarget::App).as_deref(),
        Some("`per_token_cap_run` is not an app setting"),
        "{CASE}: the sentence"
    );

    let token = QueueToken::Stamp(None);
    assert_eq!(
        store
            .set_queue_setting(
                box_target,
                QueueSetting::MaxConcurrentItems,
                json!(0),
                token
            )
            .await,
        Err(StoreError::Constraint(
            queue_token_refusal(QueueSetting::MaxConcurrentItems, box_target, token, false)
                .unwrap_or_else(|| panic!("{CASE}: a Stamp on a box is refused"))
        )),
        "{CASE}: the token's kind is refused before the value"
    );

    let spent = QueueToken::EditVersion(99);
    let bad = store
        .set_queue_setting(
            box_target,
            QueueSetting::MaxConcurrentItems,
            json!(0),
            spent,
        )
        .await;
    assert_eq!(
        bad,
        Err(StoreError::Constraint(
            QueueSetting::MaxConcurrentItems
                .validate(&json!(0))
                .expect_err("0 is refused")
        )),
        "{CASE}: the validator runs before the compare-and-set: Constraint, not Stale"
    );
    let unknown = store
        .set_queue_setting(
            QueueTarget::Box(BoxId::new()),
            QueueSetting::MaxConcurrentItems,
            json!(0),
            spent,
        )
        .await;
    assert!(
        matches!(unknown, Err(StoreError::Constraint(_))),
        "{CASE}: and before the row is looked up, got {unknown:?}"
    );
    let window = json!({"start": "10:00", "end": "10:00"});
    assert_eq!(
        store
            .set_queue_setting(
                QueueTarget::App,
                QueueSetting::SchedulerWindow,
                window.clone(),
                queue_token(store, CASE, QueueTarget::App, QueueSetting::SchedulerWindow).await,
            )
            .await,
        Err(StoreError::Constraint(
            QueueSetting::SchedulerWindow
                .validate(&window)
                .expect_err("an empty window is refused")
        )),
        "{CASE}: the window's validator"
    );
    let cap = QueueTarget::Project(ids::PROJECT_HTUI);
    let cap_token = queue_token(store, CASE, cap, QueueSetting::PerTokenCapBatch).await;
    assert_eq!(
        store
            .set_queue_setting(cap, QueueSetting::PerTokenCapBatch, json!(-1), cap_token)
            .await,
        Err(StoreError::Constraint(
            "project.settings.per_token_cap_batch must be a non-negative integer of USD micros, \
             got -1"
                .to_owned()
        )),
        "{CASE}: a cap says CapError's sentence"
    );

    assert_eq!(
        store.boxes().await.expect(CASE),
        boxes,
        "{CASE}: no refusal wrote to a box, its token included"
    );
    assert_eq!(
        store.project(ids::PROJECT_HTUI).await.expect(CASE),
        project,
        "{CASE}: no refusal wrote to the project"
    );
    assert_eq!(
        store
            .queue_setting(QueueTarget::App, QueueSetting::MinBudgetForNewAttempt)
            .await
            .expect(CASE),
        None,
        "{CASE}: no refusal wrote an app row"
    );
}
