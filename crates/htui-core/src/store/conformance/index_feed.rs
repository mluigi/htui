//! Bodies of the indexer lease and index changes cases (MOD-159 M1 and M2).

use super::*;

/// The collection most indexer lease cases contend for: the `Platform` workspace's.
pub(super) const PLATFORM_COLLECTION: IndexedCollection =
    IndexedCollection::Workspace(ids::WORKSPACE_PLATFORM);

/// `collection`'s lease as people see it; panics, naming the case, when it was never taken.
pub(super) async fn indexer_lease_row<S: IndexerLeaseStore>(
    case: &str,
    store: &S,
    collection: &IndexedCollection,
) -> IndexerLease {
    store
        .indexer_lease(collection)
        .await
        .expect(case)
        .unwrap_or_else(|| panic!("{case}: {collection} has a lease row"))
}

/// MOD-159 M1 plan D2, D3: the first take of a collection creates its row and holds it; the row
/// names the taker's box, that box's hostname, and is live until the store's now plus the TTL.
pub(super) async fn indexer_lease_is_taken_when_no_row_exists<S: WriteStore + IndexerLeaseStore>(
    store: &S,
) {
    const CASE: &str = "indexer_lease_is_taken_when_no_row_exists";
    let hostname = fixture_box_row(store, CASE).await.hostname;
    assert_eq!(
        store.indexer_lease(&PLATFORM_COLLECTION).await.expect(CASE),
        None,
        "{CASE}: the fixture holds no indexer lease"
    );

    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, Uuid::now_v7(), LEASE)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}: a collection with no row is free"
    );
    let lease = indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await;
    assert_eq!(lease.collection, PLATFORM_COLLECTION.name(), "{CASE}");
    assert_eq!(lease.box_id, Some(ids::BOX), "{CASE}: the taker's box");
    assert_eq!(
        lease.box_name,
        Some(hostname),
        "{CASE}: the box's hostname, for display"
    );
    assert!(lease.expires_at.is_some(), "{CASE}: a held lease expires");
    assert!(lease.live, "{CASE}: held for the TTL, so live: {lease:?}");
    assert_eq!(
        store
            .indexer_lease(&IndexedCollection::Global)
            .await
            .expect(CASE),
        None,
        "{CASE}: only the collection taken has a row"
    );
}

/// MOD-159 M1 plan D3: a live lease of another owner is not taken; the take answers its holder,
/// the box that `indexing runs on`, and writes nothing.
pub(super) async fn indexer_lease_held_by_another_owner_is_refused_with_its_holder<
    S: WriteStore + IndexerLeaseStore,
>(
    store: &S,
) {
    const CASE: &str = "indexer_lease_held_by_another_owner_is_refused_with_its_holder";
    let hostname = fixture_box_row(store, CASE).await.hostname;
    let (holder, other) = (Uuid::now_v7(), Uuid::now_v7());
    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, holder, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}"
    );
    let before = indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await;

    let stranger_box = BoxId::new();
    let answer = store
        .take_indexer_lease(&PLATFORM_COLLECTION, stranger_box, other, LEASE)
        .await
        .expect(CASE);
    let LeaseTake::Held(held) = answer else {
        panic!("{CASE}: a live lease of another owner is Held, got {answer:?}");
    };
    assert_eq!(held.collection, PLATFORM_COLLECTION.name(), "{CASE}");
    assert_eq!(
        held.box_id,
        Some(ids::BOX),
        "{CASE}: names the holder's box"
    );
    assert_eq!(held.box_name, Some(hostname), "{CASE}: and its hostname");
    assert!(held.live, "{CASE}: the holder's lease is live");
    assert_eq!(
        held, before,
        "{CASE}: Held is the row as `indexer_lease` reads it"
    );
    assert_eq!(
        indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await,
        before,
        "{CASE}: a refused take writes nothing"
    );
    assert!(
        store
            .renew_indexer_lease(&PLATFORM_COLLECTION, holder, LEASE)
            .await
            .expect(CASE),
        "{CASE}: the holder still holds it"
    );
}

/// MOD-159 M1 plan D3: a take by the owner that holds the lease is `Ours` and moves its expiry.
pub(super) async fn indexer_lease_taken_again_by_its_owner_is_ours_and_renewed<
    S: WriteStore + IndexerLeaseStore,
>(
    store: &S,
) {
    const CASE: &str = "indexer_lease_taken_again_by_its_owner_is_ours_and_renewed";
    let owner = Uuid::now_v7();
    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, owner, TimeDelta::minutes(1))
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}"
    );
    let first = indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await;

    assert_eq!(
        store
            .take_indexer_lease(
                &PLATFORM_COLLECTION,
                ids::BOX,
                owner,
                TimeDelta::minutes(10)
            )
            .await
            .expect(CASE),
        LeaseTake::Ours,
        "{CASE}: the owner takes its own live lease again"
    );
    let second = indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await;
    assert!(second.live, "{CASE}: still live: {second:?}");
    assert!(
        second.expires_at > first.expires_at,
        "{CASE}: the take renewed the expiry: {first:?} then {second:?}"
    );
    assert_eq!(second.box_id, Some(ids::BOX), "{CASE}");
}

/// MOD-159 M1 plan D3: a lapsed lease (a zero TTL, MOD-40 plan D10) is free to another owner, and
/// the take is `Taken`, not `Ours`; the old owner's renewal then answers `false`.
pub(super) async fn an_expired_indexer_lease_is_taken_by_another_owner<
    S: WriteStore + IndexerLeaseStore,
>(
    store: &S,
) {
    const CASE: &str = "an_expired_indexer_lease_is_taken_by_another_owner";
    let (first, second) = (Uuid::now_v7(), Uuid::now_v7());
    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, first, TimeDelta::zero())
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}: the first owner takes it for no time at all"
    );
    let lapsed = indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await;
    assert!(
        !lapsed.live,
        "{CASE}: a zero TTL is lapsed at once: {lapsed:?}"
    );

    let second_box = BoxId::new();
    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, second_box, second, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}: an expired lease is taken by another owner"
    );
    let taken = indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await;
    assert!(taken.live, "{CASE}: {taken:?}");
    assert_eq!(
        taken.box_id,
        Some(second_box),
        "{CASE}: the row names the new holder's box"
    );
    assert_eq!(
        taken.box_name, None,
        "{CASE}: a box with no row has no name (no foreign key)"
    );
    assert!(
        !store
            .renew_indexer_lease(&PLATFORM_COLLECTION, first, LEASE)
            .await
            .expect(CASE),
        "{CASE}: the old owner no longer holds it"
    );
}

/// MOD-159 M1 plan D3, D6: a renewal is a compare-and-set on the owner. Once another owner took
/// the lease, the old owner's renewal touches nothing and answers `false` (abandon); a renewal of a
/// collection never taken is `false` too.
pub(super) async fn renewing_an_indexer_lease_another_owner_took_answers_false<
    S: WriteStore + IndexerLeaseStore,
>(
    store: &S,
) {
    const CASE: &str = "renewing_an_indexer_lease_another_owner_took_answers_false";
    let (first, second) = (Uuid::now_v7(), Uuid::now_v7());
    assert!(
        !store
            .renew_indexer_lease(&PLATFORM_COLLECTION, first, LEASE)
            .await
            .expect(CASE),
        "{CASE}: no row, nothing to renew"
    );
    assert_eq!(
        store.indexer_lease(&PLATFORM_COLLECTION).await.expect(CASE),
        None,
        "{CASE}: a renewal creates no row"
    );

    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, first, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}"
    );
    let held = indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await;
    assert!(
        store
            .renew_indexer_lease(&PLATFORM_COLLECTION, first, TimeDelta::minutes(10))
            .await
            .expect(CASE),
        "{CASE}: the owner renews its own lease"
    );
    let renewed = indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await;
    assert!(
        renewed.expires_at > held.expires_at,
        "{CASE}: the renewal moved the expiry: {held:?} then {renewed:?}"
    );

    assert!(
        store
            .renew_indexer_lease(&PLATFORM_COLLECTION, first, TimeDelta::zero())
            .await
            .expect(CASE),
        "{CASE}: the owner lets it lapse (a zero TTL)"
    );
    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, second, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}: another owner takes the lapsed lease"
    );
    let taken = indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await;
    assert!(
        !store
            .renew_indexer_lease(&PLATFORM_COLLECTION, first, LEASE)
            .await
            .expect(CASE),
        "{CASE}: the old owner's renewal touches nothing"
    );
    assert_eq!(
        indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await,
        taken,
        "{CASE}: a refused renewal writes nothing"
    );
}

/// MOD-159 M1 plan D3, D7: a release frees every lease its owner holds, across collections, and
/// answers how many; another owner's lease is untouched. A freed lease is not live, keeps its box
/// for display, and is free to the next take.
pub(super) async fn releasing_frees_every_lease_of_the_owner_and_only_those<
    S: WriteStore + IndexerLeaseStore,
>(
    store: &S,
) {
    const CASE: &str = "releasing_frees_every_lease_of_the_owner_and_only_those";
    let (leaving, staying, next) = (Uuid::now_v7(), Uuid::now_v7(), Uuid::now_v7());
    let graphics = IndexedCollection::Workspace(ids::WORKSPACE_GRAPHICS);
    for collection in [PLATFORM_COLLECTION, IndexedCollection::Global] {
        assert_eq!(
            store
                .take_indexer_lease(&collection, ids::BOX, leaving, LEASE)
                .await
                .expect(CASE),
            LeaseTake::Taken,
            "{CASE}: {collection}"
        );
    }
    assert_eq!(
        store
            .take_indexer_lease(&graphics, ids::BOX, staying, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}: {graphics}"
    );
    let kept = indexer_lease_row(CASE, store, &graphics).await;

    assert_eq!(
        store.release_indexer_leases(leaving).await.expect(CASE),
        2,
        "{CASE}: both of the leaving owner's leases"
    );
    for collection in [PLATFORM_COLLECTION, IndexedCollection::Global] {
        let freed = indexer_lease_row(CASE, store, &collection).await;
        assert!(!freed.live, "{CASE}: {collection} is free: {freed:?}");
        assert_eq!(
            freed.box_id,
            Some(ids::BOX),
            "{CASE}: {collection} keeps its last box for display"
        );
        assert!(
            !store
                .renew_indexer_lease(&collection, leaving, LEASE)
                .await
                .expect(CASE),
            "{CASE}: {collection} is no longer the leaving owner's"
        );
    }
    assert_eq!(
        indexer_lease_row(CASE, store, &graphics).await,
        kept,
        "{CASE}: another owner's lease is untouched"
    );
    assert_eq!(
        store.release_indexer_leases(leaving).await.expect(CASE),
        0,
        "{CASE}: a second release frees nothing"
    );
    assert_eq!(
        store
            .release_indexer_leases(Uuid::now_v7())
            .await
            .expect(CASE),
        0,
        "{CASE}: an owner holding nothing frees nothing"
    );
    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, next, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}: a released lease is free to the next take"
    );
}

/// MOD-159 M1 plan D1, D3: each collection has its own row. One owner holding one collection
/// does not hold or block another, and a renewal of one moves only that one.
pub(super) async fn indexer_leases_of_two_collections_are_independent<
    S: WriteStore + IndexerLeaseStore,
>(
    store: &S,
) {
    const CASE: &str = "indexer_leases_of_two_collections_are_independent";
    let (first, second) = (Uuid::now_v7(), Uuid::now_v7());
    let graphics = IndexedCollection::Workspace(ids::WORKSPACE_GRAPHICS);
    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, first, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}"
    );
    assert_eq!(
        store
            .take_indexer_lease(&graphics, ids::BOX, second, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}: another collection is free while the first is held"
    );
    assert!(
        !store
            .renew_indexer_lease(&graphics, first, LEASE)
            .await
            .expect(CASE),
        "{CASE}: holding one collection is not holding another"
    );
    let graphics_before = indexer_lease_row(CASE, store, &graphics).await;
    assert!(
        store
            .renew_indexer_lease(&PLATFORM_COLLECTION, first, TimeDelta::minutes(10))
            .await
            .expect(CASE),
        "{CASE}"
    );
    assert_eq!(
        indexer_lease_row(CASE, store, &graphics).await,
        graphics_before,
        "{CASE}: a renewal of one collection moves only that one"
    );
    assert!(
        matches!(
            store
                .take_indexer_lease(&graphics, ids::BOX, first, LEASE)
                .await
                .expect(CASE),
            LeaseTake::Held(_)
        ),
        "{CASE}: the first owner cannot take the second's collection"
    );
    assert_eq!(
        store
            .take_indexer_lease(&IndexedCollection::Global, ids::BOX, first, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}: one owner may hold several collections"
    );
    assert_eq!(
        indexer_lease_row(CASE, store, &PLATFORM_COLLECTION)
            .await
            .collection,
        PLATFORM_COLLECTION.name(),
        "{CASE}"
    );
    assert_eq!(
        indexer_lease_row(CASE, store, &IndexedCollection::Global)
            .await
            .collection,
        "htui_global",
        "{CASE}"
    );
}

/// MOD-159 M1 plan D3 (review R1): an owner's own lapsed lease that no one has taken since is
/// still the owner's. Its renewal answers `true` and makes it live again, and its take answers
/// `Ours`, not `Taken`.
pub(super) async fn an_indexer_lease_its_owner_let_lapse_is_ours_again<
    S: WriteStore + IndexerLeaseStore,
>(
    store: &S,
) {
    const CASE: &str = "an_indexer_lease_its_owner_let_lapse_is_ours_again";
    let owner = Uuid::now_v7();
    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, owner, TimeDelta::zero())
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}: taken for no time at all"
    );
    let lapsed = indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await;
    assert!(!lapsed.live, "{CASE}: lapsed at once: {lapsed:?}");

    assert!(
        store
            .renew_indexer_lease(&PLATFORM_COLLECTION, owner, LEASE)
            .await
            .expect(CASE),
        "{CASE}: the owner renews its own lapsed, untaken lease"
    );
    let renewed = indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await;
    assert!(
        renewed.live,
        "{CASE}: the renewal made it live: {renewed:?}"
    );
    assert!(
        renewed.expires_at > lapsed.expires_at,
        "{CASE}: {lapsed:?} then {renewed:?}"
    );

    assert!(
        store
            .renew_indexer_lease(&PLATFORM_COLLECTION, owner, TimeDelta::zero())
            .await
            .expect(CASE),
        "{CASE}: the owner lets it lapse again"
    );
    assert!(
        !indexer_lease_row(CASE, store, &PLATFORM_COLLECTION)
            .await
            .live,
        "{CASE}: lapsed again"
    );
    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, owner, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Ours,
        "{CASE}: the owner held it last and no one took it since"
    );
    let taken = indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await;
    assert!(taken.live, "{CASE}: {taken:?}");
    assert_eq!(taken.box_id, Some(ids::BOX), "{CASE}");
}

/// MOD-159 M1 plan D3 (review R1): a release of one collection frees only that one of its
/// owner's leases, keeps its box for display, and answers whether it freed anything; the owner's
/// other leases and another owner's stay as they were.
pub(super) async fn releasing_one_indexer_lease_leaves_the_owners_others<
    S: WriteStore + IndexerLeaseStore,
>(
    store: &S,
) {
    const CASE: &str = "releasing_one_indexer_lease_leaves_the_owners_others";
    let (a, b) = (Uuid::now_v7(), Uuid::now_v7());
    let graphics = IndexedCollection::Workspace(ids::WORKSPACE_GRAPHICS);
    let global = IndexedCollection::Global;
    for (collection, owner) in [(PLATFORM_COLLECTION, a), (graphics, a), (global, b)] {
        assert_eq!(
            store
                .take_indexer_lease(&collection, ids::BOX, owner, LEASE)
                .await
                .expect(CASE),
            LeaseTake::Taken,
            "{CASE}: {collection}"
        );
    }
    let graphics_before = indexer_lease_row(CASE, store, &graphics).await;
    let global_before = indexer_lease_row(CASE, store, &global).await;

    assert!(
        store
            .release_indexer_lease(&PLATFORM_COLLECTION, a)
            .await
            .expect(CASE),
        "{CASE}: the owner releases one of its leases"
    );
    let freed = indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await;
    assert!(!freed.live, "{CASE}: the released one is free: {freed:?}");
    assert_eq!(
        freed.box_id,
        Some(ids::BOX),
        "{CASE}: it keeps its last box for display"
    );
    assert_eq!(
        indexer_lease_row(CASE, store, &graphics).await,
        graphics_before,
        "{CASE}: the owner's other lease is untouched"
    );
    assert_eq!(
        indexer_lease_row(CASE, store, &global).await,
        global_before,
        "{CASE}: another owner's lease is untouched"
    );
    assert!(
        !store
            .renew_indexer_lease(&PLATFORM_COLLECTION, a, LEASE)
            .await
            .expect(CASE),
        "{CASE}: the released one is no longer the owner's"
    );
    assert!(
        store
            .renew_indexer_lease(&graphics, a, LEASE)
            .await
            .expect(CASE),
        "{CASE}: the owner still holds its other one"
    );
    assert!(
        indexer_lease_row(CASE, store, &graphics).await.live,
        "{CASE}"
    );
    assert!(
        !store
            .release_indexer_lease(&PLATFORM_COLLECTION, a)
            .await
            .expect(CASE),
        "{CASE}: releasing it again frees nothing"
    );

    let graphics_held = indexer_lease_row(CASE, store, &graphics).await;
    assert!(
        !store.release_indexer_lease(&graphics, b).await.expect(CASE),
        "{CASE}: another owner cannot release it"
    );
    assert_eq!(
        indexer_lease_row(CASE, store, &graphics).await,
        graphics_held,
        "{CASE}: a refused release writes nothing"
    );
    assert!(
        store
            .renew_indexer_lease(&graphics, a, LEASE)
            .await
            .expect(CASE),
        "{CASE}: and it stays its owner's"
    );

    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, b, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}: the released one is free to another owner"
    );
}

/// MOD-159 M1 plan D3 (MOD-40 blueprint B27): a TTL below zero or past [`MAX_LEASE_TTL`] is
/// `Constraint` from a take and a renewal, before anything is read, and writes nothing. Both
/// bounds are accepted.
pub(super) async fn an_out_of_range_indexer_lease_ttl_is_refused<
    S: WriteStore + IndexerLeaseStore,
>(
    store: &S,
) {
    const CASE: &str = "an_out_of_range_indexer_lease_ttl_is_refused";
    let owner = Uuid::now_v7();
    let out_of_range = [
        TimeDelta::microseconds(-1),
        MAX_LEASE_TTL + TimeDelta::microseconds(1),
    ];
    for ttl in out_of_range {
        let take = store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, owner, ttl)
            .await;
        assert!(
            matches!(take, Err(StoreError::Constraint(_))),
            "{CASE}: a take for {ttl} is Constraint, got {take:?}"
        );
        let renew = store
            .renew_indexer_lease(&PLATFORM_COLLECTION, owner, ttl)
            .await;
        assert!(
            matches!(renew, Err(StoreError::Constraint(_))),
            "{CASE}: a renewal for {ttl} of a collection never taken is Constraint, got {renew:?}"
        );
    }
    assert_eq!(
        store.indexer_lease(&PLATFORM_COLLECTION).await.expect(CASE),
        None,
        "{CASE}: a refused take creates no row"
    );

    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, owner, MAX_LEASE_TTL)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}: the longest TTL is accepted"
    );
    let held = indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await;
    for ttl in out_of_range {
        let renew = store
            .renew_indexer_lease(&PLATFORM_COLLECTION, owner, ttl)
            .await;
        assert!(
            matches!(renew, Err(StoreError::Constraint(_))),
            "{CASE}: a renewal for {ttl} is Constraint, got {renew:?}"
        );
        let take = store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, owner, ttl)
            .await;
        assert!(
            matches!(take, Err(StoreError::Constraint(_))),
            "{CASE}: the owner's take for {ttl} is Constraint, got {take:?}"
        );
    }
    assert_eq!(
        indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await,
        held,
        "{CASE}: a refused renewal or take writes nothing"
    );
    assert!(
        store
            .renew_indexer_lease(&PLATFORM_COLLECTION, owner, TimeDelta::zero())
            .await
            .expect(CASE),
        "{CASE}: a zero TTL is accepted"
    );
}

/// MOD-159 M3 plan D1, D2: a pass request on a live lease is stamped and answers its holder as
/// `indexer_lease` shows it (box, hostname, live), with the visible row unchanged; only the
/// holder's claim clears it, once.
pub(super) async fn a_pass_request_on_a_live_lease_names_its_holder_and_only_the_holder_claims_it<
    S: WriteStore + IndexerLeaseStore,
>(
    store: &S,
) {
    const CASE: &str =
        "a_pass_request_on_a_live_lease_names_its_holder_and_only_the_holder_claims_it";
    let hostname = fixture_box_row(store, CASE).await.hostname;
    let (holder, other) = (Uuid::now_v7(), Uuid::now_v7());
    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, holder, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}"
    );
    let before = indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await;

    let asked = store
        .request_indexer_pass(&PLATFORM_COLLECTION)
        .await
        .expect(CASE)
        .unwrap_or_else(|| panic!("{CASE}: a live lease takes a request"));
    assert_eq!(asked.collection, PLATFORM_COLLECTION.name(), "{CASE}");
    assert_eq!(
        asked.box_id,
        Some(ids::BOX),
        "{CASE}: names the holder's box"
    );
    assert_eq!(asked.box_name, Some(hostname), "{CASE}: and its hostname");
    assert!(asked.live, "{CASE}: the holder's lease is live");
    assert_eq!(
        asked, before,
        "{CASE}: the holder as `indexer_lease` reads it"
    );
    assert_eq!(
        indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await,
        before,
        "{CASE}: a request moves neither the holder nor the expiry"
    );

    assert!(
        !store
            .claim_indexer_pass(&PLATFORM_COLLECTION, other)
            .await
            .expect(CASE),
        "{CASE}: another owner's claim finds nothing"
    );
    assert!(
        store
            .claim_indexer_pass(&PLATFORM_COLLECTION, holder)
            .await
            .expect(CASE),
        "{CASE}: and leaves the request to the holder, whose claim finds it"
    );
    assert!(
        !store
            .claim_indexer_pass(&PLATFORM_COLLECTION, holder)
            .await
            .expect(CASE),
        "{CASE}: a claim clears it"
    );
    assert_eq!(
        indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await,
        before,
        "{CASE}: a claim moves neither the holder nor the expiry"
    );
}

/// MOD-159 M3 plan D2: no request is recorded on a collection with no row, a released lease or a
/// lapsed one; the request answers `None` and writes nothing, so a later taker has nothing to
/// claim.
pub(super) async fn a_pass_request_on_a_free_released_or_lapsed_lease_records_nothing<
    S: WriteStore + IndexerLeaseStore,
>(
    store: &S,
) {
    const CASE: &str = "a_pass_request_on_a_free_released_or_lapsed_lease_records_nothing";
    assert_eq!(
        store
            .request_indexer_pass(&PLATFORM_COLLECTION)
            .await
            .expect(CASE),
        None,
        "{CASE}: a collection never taken has no holder to ask"
    );
    assert_eq!(
        store.indexer_lease(&PLATFORM_COLLECTION).await.expect(CASE),
        None,
        "{CASE}: and a refused request creates no row"
    );

    let (first, second) = (Uuid::now_v7(), Uuid::now_v7());
    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, first, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}"
    );
    assert!(
        store
            .release_indexer_lease(&PLATFORM_COLLECTION, first)
            .await
            .expect(CASE),
        "{CASE}"
    );
    let released = indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await;
    assert_eq!(
        store
            .request_indexer_pass(&PLATFORM_COLLECTION)
            .await
            .expect(CASE),
        None,
        "{CASE}: a released lease has no holder to ask"
    );
    assert_eq!(
        indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await,
        released,
        "{CASE}: a refused request writes nothing"
    );
    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, second, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}"
    );
    assert!(
        !store
            .claim_indexer_pass(&PLATFORM_COLLECTION, second)
            .await
            .expect(CASE),
        "{CASE}: the next taker of a released lease has nothing to claim"
    );

    let global = IndexedCollection::Global;
    let (lapsing, next) = (Uuid::now_v7(), Uuid::now_v7());
    assert_eq!(
        store
            .take_indexer_lease(&global, ids::BOX, lapsing, TimeDelta::zero())
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}"
    );
    let lapsed = indexer_lease_row(CASE, store, &global).await;
    assert!(
        !lapsed.live,
        "{CASE}: a zero TTL lapses at once: {lapsed:?}"
    );
    assert_eq!(
        store.request_indexer_pass(&global).await.expect(CASE),
        None,
        "{CASE}: a lapsed lease has no holder to ask"
    );
    assert!(
        !store
            .claim_indexer_pass(&global, lapsing)
            .await
            .expect(CASE),
        "{CASE}: not even its last owner finds a request"
    );
    assert_eq!(
        store
            .take_indexer_lease(&global, ids::BOX, next, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}"
    );
    assert!(
        !store.claim_indexer_pass(&global, next).await.expect(CASE),
        "{CASE}: the next taker of a lapsed lease has nothing to claim"
    );
}

/// MOD-159 M3 plan D3: a claim clears only the request pending when it ran; one made after it
/// waits for the next claim.
pub(super) async fn a_pass_request_made_after_a_claim_waits_for_the_next_claim<
    S: WriteStore + IndexerLeaseStore,
>(
    store: &S,
) {
    const CASE: &str = "a_pass_request_made_after_a_claim_waits_for_the_next_claim";
    let holder = Uuid::now_v7();
    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, holder, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}"
    );
    for round in ["first", "second"] {
        assert!(
            store
                .request_indexer_pass(&PLATFORM_COLLECTION)
                .await
                .expect(CASE)
                .is_some(),
            "{CASE}: the {round} request is recorded"
        );
        assert!(
            store
                .claim_indexer_pass(&PLATFORM_COLLECTION, holder)
                .await
                .expect(CASE),
            "{CASE}: and the claim after it finds it"
        );
    }
    assert!(
        !store
            .claim_indexer_pass(&PLATFORM_COLLECTION, holder)
            .await
            .expect(CASE),
        "{CASE}: nothing is pending after the second claim"
    );
}

/// MOD-159 M3 plan D2: a pending request survives its holder's renewing take, both releases, and
/// a take by another owner; whoever holds the row next claims it.
pub(super) async fn a_pass_request_survives_takes_and_releases_until_claimed<
    S: WriteStore + IndexerLeaseStore,
>(
    store: &S,
) {
    const CASE: &str = "a_pass_request_survives_takes_and_releases_until_claimed";
    let (holder, other) = (Uuid::now_v7(), Uuid::now_v7());
    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, holder, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}"
    );
    assert!(
        store
            .request_indexer_pass(&PLATFORM_COLLECTION)
            .await
            .expect(CASE)
            .is_some(),
        "{CASE}"
    );
    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, ids::BOX, holder, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Ours,
        "{CASE}: the holder takes it again"
    );
    assert!(
        store
            .renew_indexer_lease(&PLATFORM_COLLECTION, holder, LEASE)
            .await
            .expect(CASE),
        "{CASE}: and renews it"
    );
    assert!(
        store
            .release_indexer_lease(&PLATFORM_COLLECTION, holder)
            .await
            .expect(CASE),
        "{CASE}: then lets it go"
    );
    let other_box = BoxId::new();
    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, other_box, other, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}: another owner takes the released lease"
    );
    assert!(
        !store
            .claim_indexer_pass(&PLATFORM_COLLECTION, holder)
            .await
            .expect(CASE),
        "{CASE}: the former holder no longer claims it"
    );
    assert!(
        store
            .claim_indexer_pass(&PLATFORM_COLLECTION, other)
            .await
            .expect(CASE),
        "{CASE}: the request survived the renewing take, the release and the new take"
    );

    assert!(
        store
            .request_indexer_pass(&PLATFORM_COLLECTION)
            .await
            .expect(CASE)
            .is_some(),
        "{CASE}"
    );
    assert_eq!(
        store.release_indexer_leases(other).await.expect(CASE),
        1,
        "{CASE}: the holder releases every lease it holds"
    );
    assert_eq!(
        store
            .take_indexer_lease(&PLATFORM_COLLECTION, other_box, other, LEASE)
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}: a released lease is taken afresh"
    );
    assert!(
        store
            .claim_indexer_pass(&PLATFORM_COLLECTION, other)
            .await
            .expect(CASE),
        "{CASE}: the request survived the release of every lease"
    );
}

/// MOD-159 M3 plan D4: [`take_or_request_pass`] takes a free lease, asks a live holder (whose
/// claim then finds the request) and leaves its lease alone, and takes a lapsed one rather than
/// asking.
pub(super) async fn take_or_request_pass_takes_a_free_lease_and_asks_a_live_holder<
    S: WriteStore + IndexerLeaseStore,
>(
    store: &S,
) {
    const CASE: &str = "take_or_request_pass_takes_a_free_lease_and_asks_a_live_holder";
    let hostname = fixture_box_row(store, CASE).await.hostname;
    let (holder, asker) = (Uuid::now_v7(), Uuid::now_v7());
    assert_eq!(
        take_or_request_pass(store, &PLATFORM_COLLECTION, ids::BOX, holder, LEASE)
            .await
            .expect(CASE),
        LeaseTurn::Ours,
        "{CASE}: a free lease is taken"
    );
    let held = indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await;
    assert!(held.live, "{CASE}: {held:?}");
    assert_eq!(held.box_id, Some(ids::BOX), "{CASE}");
    assert!(
        !store
            .claim_indexer_pass(&PLATFORM_COLLECTION, holder)
            .await
            .expect(CASE),
        "{CASE}: taking a free lease records no request"
    );

    let turn = take_or_request_pass(store, &PLATFORM_COLLECTION, BoxId::new(), asker, LEASE)
        .await
        .expect(CASE);
    let LeaseTurn::Requested(asked) = turn else {
        panic!("{CASE}: a live holder is asked, got {turn:?}");
    };
    assert_eq!(
        asked.box_id,
        Some(ids::BOX),
        "{CASE}: names the holder's box"
    );
    assert_eq!(asked.box_name, Some(hostname), "{CASE}: and its hostname");
    assert_eq!(asked, held, "{CASE}: as `indexer_lease` reads it");
    assert_eq!(
        indexer_lease_row(CASE, store, &PLATFORM_COLLECTION).await,
        held,
        "{CASE}: the asker takes nothing"
    );
    assert!(
        store
            .claim_indexer_pass(&PLATFORM_COLLECTION, holder)
            .await
            .expect(CASE),
        "{CASE}: the holder's claim finds the request"
    );
    assert_eq!(
        take_or_request_pass(store, &PLATFORM_COLLECTION, ids::BOX, holder, LEASE)
            .await
            .expect(CASE),
        LeaseTurn::Ours,
        "{CASE}: the holder's own lease is taken again, not requested"
    );
    assert!(
        !store
            .claim_indexer_pass(&PLATFORM_COLLECTION, holder)
            .await
            .expect(CASE),
        "{CASE}: and records no request"
    );

    let global = IndexedCollection::Global;
    let (lapsing, next) = (Uuid::now_v7(), Uuid::now_v7());
    assert_eq!(
        store
            .take_indexer_lease(&global, ids::BOX, lapsing, TimeDelta::zero())
            .await
            .expect(CASE),
        LeaseTake::Taken,
        "{CASE}"
    );
    assert_eq!(
        take_or_request_pass(store, &global, ids::BOX, next, LEASE)
            .await
            .expect(CASE),
        LeaseTurn::Ours,
        "{CASE}: a lapsed lease is taken, not requested"
    );
    assert!(indexer_lease_row(CASE, store, &global).await.live, "{CASE}");
    assert!(
        !store.claim_indexer_pass(&global, next).await.expect(CASE),
        "{CASE}: and no request is recorded"
    );
}

/// The store's clock now, or a panic naming the case.
pub(super) async fn index_since<S: IndexChangesStore>(case: &str, store: &S) -> DateTime<Utc> {
    store.index_clock().await.expect(case)
}

/// `projects`' changes since `since`, or a panic naming the case.
pub(super) async fn index_changes_of<S: IndexChangesStore>(
    case: &str,
    store: &S,
    projects: &[ProjectId],
    since: DateTime<Utc>,
) -> IndexChanges {
    store.index_changes(projects, since).await.expect(case)
}

/// [`IndexChanges`] with one entry per `(project, changes)` pair.
pub(super) fn index_changes_with(
    entries: impl IntoIterator<Item = (ProjectId, ProjectChanges)>,
) -> IndexChanges {
    IndexChanges {
        projects: entries.into_iter().collect(),
    }
}

/// A project's changes that name only `items`.
pub(super) fn changed_items(items: impl IntoIterator<Item = ItemId>) -> ProjectChanges {
    ProjectChanges {
        items: items.into_iter().collect(),
        ..ProjectChanges::default()
    }
}

/// A writer's stamp `seconds` from `since`, at the precision both stores keep.
pub(super) fn stamp_from(since: DateTime<Utc>, seconds: i64) -> DateTime<Utc> {
    (since + TimeDelta::seconds(seconds)).trunc_subsecs(TIMESTAMPTZ_DIGITS)
}

/// MOD-159 M2 plan D3: an item minted after `since` is listed under its project, and so is one
/// edited after a later `since`; a `since` read after the edit lists nothing.
pub(super) async fn index_changes_list_an_item_minted_or_edited_after_since<
    S: WriteStore + IndexChangesStore,
>(
    store: &S,
) {
    const CASE: &str = "index_changes_list_an_item_minted_or_edited_after_since";
    let since = index_since(CASE, store).await;
    let item = store
        .mint_item(new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "indexed"))
        .await
        .expect(CASE);
    assert_eq!(
        index_changes_of(CASE, store, &[ids::PROJECT_HTUI], since).await,
        index_changes_with([(ids::PROJECT_HTUI, changed_items([item.id]))]),
        "{CASE}: the minted item"
    );

    let since = index_since(CASE, store).await;
    let UpdateOutcome::Updated(_) = store
        .update_item(item.id, item.version, title_patch("re-indexed", "edited"))
        .await
        .expect(CASE)
    else {
        panic!("{CASE}: the edit lands");
    };
    assert_eq!(
        index_changes_of(CASE, store, &[ids::PROJECT_HTUI], since).await,
        index_changes_with([(ids::PROJECT_HTUI, changed_items([item.id]))]),
        "{CASE}: the edited item"
    );

    let since = index_since(CASE, store).await;
    assert!(
        index_changes_of(CASE, store, &[ids::PROJECT_HTUI], since)
            .await
            .is_empty(),
        "{CASE}: nothing was written after the edit"
    );
}

/// MOD-159 M2 plan D3: a status move stamps `updated_at`, so the item is listed.
pub(super) async fn index_changes_list_an_item_whose_status_moved<
    S: WriteStore + IndexChangesStore,
>(
    store: &S,
) {
    const CASE: &str = "index_changes_list_an_item_whose_status_moved";
    let item = store
        .mint_item(new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "to block"))
        .await
        .expect(CASE);
    let since = index_since(CASE, store).await;
    assert!(
        index_changes_of(CASE, store, &[ids::PROJECT_HTUI], since)
            .await
            .is_empty(),
        "{CASE}: the mint is before `since`"
    );
    assert!(
        store
            .transition(item.id, Status::Open, Status::Blocked)
            .await
            .expect(CASE),
        "{CASE}: the move lands"
    );
    assert_eq!(
        index_changes_of(CASE, store, &[ids::PROJECT_HTUI], since).await,
        index_changes_with([(ids::PROJECT_HTUI, changed_items([item.id]))]),
        "{CASE}: the moved item"
    );
}

/// MOD-159 M2 plan D3 (C35): a new document version does not touch its item's `updated_at`, so
/// the document arm lists the item, under `items`, never under `owner_documents`. A version
/// created before `since` lists nothing.
pub(super) async fn index_changes_list_an_item_that_gained_a_document_version<
    S: WriteStore + IndexChangesStore,
>(
    store: &S,
) {
    const CASE: &str = "index_changes_list_an_item_that_gained_a_document_version";
    let gained = store
        .mint_item(new_item(
            ids::PROJECT_HTUI,
            ids::KIND_HTUI_FEAT,
            "gains a plan",
        ))
        .await
        .expect(CASE);
    let earlier = store
        .mint_item(new_item(
            ids::PROJECT_HTUI,
            ids::KIND_HTUI_FEAT,
            "had a plan",
        ))
        .await
        .expect(CASE);
    let since = index_since(CASE, store).await;
    store
        .write_document(NewDocument {
            created_at: stamp_from(since, 1),
            ..new_document(gained.id, "plan", None)
        })
        .await
        .expect(CASE);
    store
        .write_document(NewDocument {
            created_at: stamp_from(since, -1),
            ..new_document(earlier.id, "plan", None)
        })
        .await
        .expect(CASE);
    assert_eq!(
        index_changes_of(CASE, store, &[ids::PROJECT_HTUI], since).await,
        index_changes_with([(ids::PROJECT_HTUI, changed_items([gained.id]))]),
        "{CASE}: the item whose version is after `since`, listed as an item"
    );
}

/// MOD-159 M2 plan D3: a requirement minted after `since` is listed, and so is one amended after
/// a later `since`.
pub(super) async fn index_changes_list_a_requirement_minted_or_amended_after_since<
    S: WriteStore + IndexChangesStore,
>(
    store: &S,
) {
    const CASE: &str = "index_changes_list_a_requirement_minted_or_amended_after_since";
    let area = area_in(store, ids::PROJECT_HTUI, "IDX", CASE).await;
    let since = index_since(CASE, store).await;
    let minted = store
        .mint_requirement(area, new_requirement("The index reads what changed."))
        .await
        .expect(CASE);
    assert_eq!(
        index_changes_of(CASE, store, &[ids::PROJECT_HTUI], since).await,
        index_changes_with([(
            ids::PROJECT_HTUI,
            ProjectChanges {
                requirements: [minted.id].into(),
                ..ProjectChanges::default()
            }
        )]),
        "{CASE}: the minted requirement"
    );

    let since = index_since(CASE, store).await;
    requirement_updated(
        CASE,
        store
            .amend_requirement(
                minted.id,
                minted.version,
                body_patch("The index reads only what changed."),
                ids::HTUI_FEAT_3,
            )
            .await
            .expect(CASE),
    );
    // The amend's citation of `HTUI_FEAT_3` does not stamp the item, so only the requirement is
    // listed.
    assert_eq!(
        index_changes_of(CASE, store, &[ids::PROJECT_HTUI], since).await,
        index_changes_with([(
            ids::PROJECT_HTUI,
            ProjectChanges {
                requirements: [minted.id].into(),
                ..ProjectChanges::default()
            }
        )]),
        "{CASE}: the amended requirement"
    );
}

/// MOD-159 M2 plan D3 (MOD-147): an owner document is listed under its owner, a project or a
/// workspace's scope row alike; one created before `since` is not.
pub(super) async fn index_changes_list_an_owner_document_of_a_project_or_a_scope_row<
    S: WriteStore + IndexChangesStore,
>(
    store: &S,
) {
    const CASE: &str = "index_changes_list_an_owner_document_of_a_project_or_a_scope_row";
    let since = index_since(CASE, store).await;
    let project_doc = store
        .write_owner_document(NewOwnerDocument {
            created_at: stamp_from(since, 1),
            ..new_owner_document(ids::PROJECT_HTUI, "goals")
        })
        .await
        .expect(CASE);
    let scope_doc = store
        .write_owner_document(NewOwnerDocument {
            created_at: stamp_from(since, 1),
            ..new_owner_document(ids::PROJECT_SCOPE_PLATFORM, "goals")
        })
        .await
        .expect(CASE);
    store
        .write_owner_document(NewOwnerDocument {
            created_at: stamp_from(since, -1),
            ..new_owner_document(ids::PROJECT_HTUI, "notes")
        })
        .await
        .expect(CASE);
    let owner_documents = |id: DocumentId| ProjectChanges {
        owner_documents: [id].into(),
        ..ProjectChanges::default()
    };
    assert_eq!(
        index_changes_of(
            CASE,
            store,
            &[ids::PROJECT_HTUI, ids::PROJECT_SCOPE_PLATFORM],
            since
        )
        .await,
        index_changes_with([
            (ids::PROJECT_HTUI, owner_documents(project_doc.id)),
            (ids::PROJECT_SCOPE_PLATFORM, owner_documents(scope_doc.id)),
        ]),
        "{CASE}: each owner's document after `since`"
    );
}

/// MOD-159 M2 plan D3: a project not asked about is not answered, whatever it wrote, and rows
/// written before `since` (an item, its document, an owner document) are out; an empty project
/// list answers empty.
pub(super) async fn index_changes_leave_out_rows_before_since_and_projects_not_asked<
    S: WriteStore + IndexChangesStore,
>(
    store: &S,
) {
    const CASE: &str = "index_changes_leave_out_rows_before_since_and_projects_not_asked";
    let before = store
        .mint_item(new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "before"))
        .await
        .expect(CASE);
    let agy_before = store
        .mint_item(new_item(ids::PROJECT_AGY, ids::KIND_AGY_FEAT, "agy before"))
        .await
        .expect(CASE);
    let agy_area = area_in(store, ids::PROJECT_AGY, "IDX", CASE).await;
    let since = index_since(CASE, store).await;
    store
        .write_document(NewDocument {
            created_at: stamp_from(since, -1),
            ..new_document(before.id, "plan", None)
        })
        .await
        .expect(CASE);
    store
        .write_owner_document(NewOwnerDocument {
            created_at: stamp_from(since, -1),
            ..new_owner_document(ids::PROJECT_HTUI, "goals")
        })
        .await
        .expect(CASE);
    let elsewhere = store
        .mint_item(new_item(ids::PROJECT_AGY, ids::KIND_AGY_FEAT, "elsewhere"))
        .await
        .expect(CASE);
    let elsewhere_doc = store
        .write_owner_document(NewOwnerDocument {
            created_at: stamp_from(since, 1),
            ..new_owner_document(ids::PROJECT_AGY, "goals")
        })
        .await
        .expect(CASE);
    // The item-document and requirement arms filter by project too: an agy item minted before
    // `since` gains a version after it, and an agy requirement is minted after it.
    store
        .write_document(NewDocument {
            created_at: stamp_from(since, 1),
            ..new_document(agy_before.id, "plan", None)
        })
        .await
        .expect(CASE);
    let elsewhere_requirement = store
        .mint_requirement(agy_area, new_requirement("Agy reads what changed."))
        .await
        .expect(CASE);

    assert!(
        index_changes_of(CASE, store, &[ids::PROJECT_HTUI], since)
            .await
            .is_empty(),
        "{CASE}: htui wrote nothing after `since`; agy is not asked"
    );
    assert!(
        index_changes_of(CASE, store, &[], since).await.is_empty(),
        "{CASE}: no project asked, none answered"
    );
    assert_eq!(
        index_changes_of(CASE, store, &[ids::PROJECT_HTUI, ids::PROJECT_AGY], since).await,
        index_changes_with([(
            ids::PROJECT_AGY,
            ProjectChanges {
                items: [elsewhere.id, agy_before.id].into(),
                requirements: [elsewhere_requirement.id].into(),
                owner_documents: [elsewhere_doc.id].into(),
                ..ProjectChanges::default()
            }
        )]),
        "{CASE}: asked, agy answers; htui still has no entry"
    );
}

/// MOD-159 M2 plan D3, D5: the index clock is the clock the store stamps rows with, so a write
/// between two reads of it is stamped between them.
pub(super) async fn the_index_clock_brackets_a_write<S: WriteStore + IndexChangesStore>(store: &S) {
    const CASE: &str = "the_index_clock_brackets_a_write";
    let before = index_since(CASE, store).await;
    let minted = store
        .mint_item(new_item(ids::PROJECT_HTUI, ids::KIND_HTUI_FEAT, "stamped"))
        .await
        .expect(CASE);
    let after = index_since(CASE, store).await;
    let row = item_row(CASE, store, minted.id).await;
    assert!(
        before <= row.updated_at && row.updated_at <= after,
        "{CASE}: {before} <= {} <= {after}",
        row.updated_at
    );
}

/// MOD-112 M3 plan D8: an item that gained a note created after `since` is listed under
/// `noted_items`, not `items` (a note never moves its item's own points); a note before `since`
/// is not listed, nor is a project not asked about.
pub(super) async fn index_changes_list_an_item_that_gained_a_note<
    S: WriteStore + IndexChangesStore,
>(
    store: &S,
) {
    const CASE: &str = "index_changes_list_an_item_that_gained_a_note";
    let since = index_since(CASE, store).await;
    for (item, seconds) in [
        (ids::HTUI_FEAT_1, 1),
        (ids::HTUI_FEAT_3, -1),
        (ids::AGY_ANA_1, 1),
    ] {
        store
            .add_note(NewNote {
                created_at: stamp_from(since, seconds),
                ..new_note(item, ids::USER, None)
            })
            .await
            .expect(CASE);
    }
    let noted = |item: ItemId| ProjectChanges {
        noted_items: [item].into(),
        ..ProjectChanges::default()
    };
    assert_eq!(
        index_changes_of(CASE, store, &[ids::PROJECT_HTUI], since).await,
        index_changes_with([(ids::PROJECT_HTUI, noted(ids::HTUI_FEAT_1))]),
        "{CASE}: the note after `since` lists its item; the one before does not, nor agy's"
    );
    assert_eq!(
        index_changes_of(CASE, store, &[ids::PROJECT_HTUI, ids::PROJECT_AGY], since).await,
        index_changes_with([
            (ids::PROJECT_HTUI, noted(ids::HTUI_FEAT_1)),
            (ids::PROJECT_AGY, noted(ids::AGY_ANA_1)),
        ]),
        "{CASE}: asked, agy's noted item is listed too"
    );
}

/// MOD-167 M1 T1: a memory entry written after `since`, in any state, is listed under
/// `memory_entries`: one written before it is not, retiring one moves its `updated_at` so it is
/// listed, a project not asked is left out, and a workspace's scope row lists its own.
pub(super) async fn index_changes_list_a_memory_entry_written_after_since<
    S: WriteStore + IndexChangesStore,
>(
    store: &S,
) {
    const CASE: &str = "index_changes_list_a_memory_entry_written_after_since";
    let before = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Written before",
        "Written before `since`.",
    )
    .await;
    let since = index_since(CASE, store).await;
    assert_eq!(
        index_changes_of(CASE, store, &[ids::PROJECT_HTUI], since).await,
        IndexChanges::default(),
        "{CASE}: an entry written before `since` is not listed"
    );

    let after = memory_create(
        CASE,
        store,
        ids::PROJECT_HTUI,
        "Written after",
        "Written after `since`.",
    )
    .await;
    let other = memory_create(
        CASE,
        store,
        ids::PROJECT_AGY,
        "Agy's entry",
        "Another project's.",
    )
    .await;
    let scope = memory_create(
        CASE,
        store,
        ids::PROJECT_SCOPE_PLATFORM,
        "The workspace's entry",
        "A scope row's.",
    )
    .await;
    let memory = |entries: &[MemoryEntryId]| ProjectChanges {
        memory_entries: entries.iter().copied().collect(),
        ..ProjectChanges::default()
    };
    assert_eq!(
        index_changes_of(CASE, store, &[ids::PROJECT_HTUI], since).await,
        index_changes_with([(ids::PROJECT_HTUI, memory(&[after.id]))]),
        "{CASE}: the entry after `since` is listed; the one before is not, nor is agy's"
    );

    memory_updated(
        CASE,
        store
            .retire_memory_entry(before.id, 1, ids::USER, Some(ids::BOX))
            .await
            .expect(CASE),
    );
    assert_eq!(
        index_changes_of(CASE, store, &[ids::PROJECT_HTUI], since).await,
        index_changes_with([(ids::PROJECT_HTUI, memory(&[before.id, after.id]))]),
        "{CASE}: retiring an entry moves its `updated_at`, so it is listed in any state"
    );
    assert_eq!(
        index_changes_of(
            CASE,
            store,
            &[
                ids::PROJECT_HTUI,
                ids::PROJECT_AGY,
                ids::PROJECT_SCOPE_PLATFORM
            ],
            since
        )
        .await,
        index_changes_with([
            (ids::PROJECT_HTUI, memory(&[before.id, after.id])),
            (ids::PROJECT_AGY, memory(&[other.id])),
            (ids::PROJECT_SCOPE_PLATFORM, memory(&[scope.id])),
        ]),
        "{CASE}: each asked project, a scope row under itself"
    );
}

/// MOD-112 M3 plan D8: `index_notes` answers every note of the project's items in
/// `(created_at, id)` order, a person's and an agent's (with its step) alike, and no other
/// project's.
pub(super) async fn index_notes_list_every_note_of_the_projects_items<
    S: WriteStore + IndexChangesStore,
>(
    store: &S,
) {
    const CASE: &str = "index_notes_list_every_note_of_the_projects_items";
    let demo = store.index_notes(ids::PROJECT_HTUI).await.expect(CASE);
    assert_eq!(
        demo.iter()
            .map(|note| (note.id, note.via_step_id))
            .collect::<Vec<_>>(),
        vec![(ids::NOTE_1, None), (ids::NOTE_2, None)],
        "{CASE}: the demo's two notes, oldest first, by a person"
    );

    let since = index_since(CASE, store).await;
    let agent = store
        .add_note(NewNote {
            created_at: stamp_from(since, 1),
            ..new_note(ids::HTUI_FEAT_1, ids::USER, Some(ids::STEP_PLAN))
        })
        .await
        .expect(CASE);
    let agy = store
        .add_note(NewNote {
            created_at: stamp_from(since, 1),
            ..new_note(ids::AGY_ANA_1, ids::USER, None)
        })
        .await
        .expect(CASE);
    let htui = store.index_notes(ids::PROJECT_HTUI).await.expect(CASE);
    assert_eq!(
        htui.last(),
        Some(&agent),
        "{CASE}: the agent's note round-trips, last"
    );
    assert_eq!(htui.len(), 3, "{CASE}: the demo's two and the agent's");
    assert_eq!(
        htui.last().and_then(|note| note.via_step_id),
        Some(ids::STEP_PLAN),
        "{CASE}: the agent's note keeps its step"
    );
    assert_eq!(
        htui,
        store.notes(ids::HTUI_FEAT_1).await.expect(CASE),
        "{CASE}: every htui note is on FEAT-1, so the item's own read answers the same"
    );
    assert_eq!(
        store.index_notes(ids::PROJECT_AGY).await.expect(CASE),
        vec![agy],
        "{CASE}: agy's listing holds its own note and none of htui's"
    );
}

/// `STEP_PLAN`'s listing: `RUN_1` of `htui` `FEAT-1`, phase `plan`, with `head` and `keys`.
pub(super) fn plan_transcript(head: i32, keys: &[(i32, EventKind)]) -> StepTranscript {
    StepTranscript {
        project_id: ids::PROJECT_HTUI,
        item_id: ids::HTUI_FEAT_1,
        run_id: ids::RUN_1,
        step_id: ids::STEP_PLAN,
        phase: "plan".to_owned(),
        head,
        events: keys
            .iter()
            .map(|&(seq, kind)| TranscriptKey { seq, turn: 0, kind })
            .collect(),
    }
}

/// Appends seq 8 `assistant_text` and seq 9 `tool_result` to `STEP_PLAN`, whose demo log ends
/// at seq 7; the tool result is the demo's own seq 4 moved, so its payload is a legal one.
pub(super) async fn append_plan_tail<S: WriteStore>(case: &str, store: &S) {
    let log = store
        .step_events(ids::STEP_PLAN)
        .await
        .expect(case)
        .expect("STEP_PLAN has a cached log");
    let tool_result = log
        .iter()
        .find(|event| event.kind == EventKind::ToolResult)
        .expect("the demo log holds a tool result");
    let tail = [
        chat_event(ids::STEP_PLAN, 8),
        SessionEvent {
            seq: 9,
            ..tool_result.clone()
        },
    ];
    assert_eq!(
        store
            .append_events(StepFence::Unleased, &tail)
            .await
            .expect(case),
        2,
        "{case}: both tail events land"
    );
}

/// `projects`' transcripts past `after`, or a panic naming the case.
pub(super) async fn transcripts_of<S: IndexChangesStore>(
    case: &str,
    store: &S,
    projects: &[ProjectId],
    after: &[(StepId, i32)],
) -> Vec<StepTranscript> {
    store
        .index_transcripts(projects, &after.iter().copied().collect())
        .await
        .expect(case)
}

/// MOD-112 M3 plan D6, D8: with an empty cursor every step of an item run with events is listed
/// with its head and its transcript keys, in step-id order; a step at its head is not; a step
/// whose new events are partly transcript lists only those; a step whose new events are none of
/// the four is listed without keys. A project not asked about is not answered.
pub(super) async fn index_transcripts_list_item_run_steps_past_the_cursor<
    S: WriteStore + IndexChangesStore,
>(
    store: &S,
) {
    const CASE: &str = "index_transcripts_list_item_run_steps_past_the_cursor";
    use EventKind::{AssistantText, Plan, Prompt};

    // An agy item run's step with one event, so the project filter has something to leave out.
    let agy_step = new_run_step(ids::RUN_7, 0, 1, 0);
    let agy_step_id = agy_step.id;
    store.create_step(agy_step).await.expect(CASE);
    store
        .append_events(StepFence::Unleased, &[chat_event(agy_step_id, 0)])
        .await
        .expect(CASE);
    let agy = StepTranscript {
        project_id: ids::PROJECT_AGY,
        item_id: ids::AGY_ANA_1,
        run_id: ids::RUN_7,
        step_id: agy_step_id,
        phase: "implement".to_owned(),
        head: 0,
        events: vec![TranscriptKey {
            seq: 0,
            turn: 0,
            kind: AssistantText,
        }],
    };

    let demo = plan_transcript(7, &[(0, Prompt), (1, AssistantText), (5, Plan)]);
    assert_eq!(
        transcripts_of(CASE, store, &[ids::PROJECT_HTUI], &[]).await,
        vec![demo.clone()],
        "{CASE}: STEP_PLAN is htui's one step with events; agy's is not asked"
    );
    let mut both = vec![demo, agy.clone()];
    both.sort_by_key(|step| step.step_id);
    assert_eq!(
        transcripts_of(CASE, store, &[ids::PROJECT_HTUI, ids::PROJECT_AGY], &[]).await,
        both,
        "{CASE}: both projects asked, in step-id order"
    );
    assert!(
        transcripts_of(CASE, store, &[], &[]).await.is_empty(),
        "{CASE}: no project asked, none answered"
    );
    assert!(
        transcripts_of(CASE, store, &[ids::PROJECT_HTUI], &[(ids::STEP_PLAN, 7)])
            .await
            .is_empty(),
        "{CASE}: a step at its head is not listed"
    );

    append_plan_tail(CASE, store).await;
    assert_eq!(
        transcripts_of(CASE, store, &[ids::PROJECT_HTUI], &[(ids::STEP_PLAN, 7)]).await,
        vec![plan_transcript(9, &[(8, AssistantText)])],
        "{CASE}: past seq 7, the new text is a key and the tool result only moves the head"
    );
    assert_eq!(
        transcripts_of(CASE, store, &[ids::PROJECT_HTUI], &[(ids::STEP_PLAN, 8)]).await,
        vec![plan_transcript(9, &[])],
        "{CASE}: past seq 8, only the tool result is new, so the step is listed without keys"
    );
    assert_eq!(
        transcripts_of(
            CASE,
            store,
            &[ids::PROJECT_AGY],
            &[(ids::STEP_PLAN, 9), (agy_step_id, -1)]
        )
        .await,
        vec![agy],
        "{CASE}: an entry of -1 is the empty cursor's, and a cursor of another project's step \
         is ignored"
    );
}

/// MOD-112 M3 plan D6: a free-standing chat (`run.item_id` NULL) is never listed, whatever it
/// recorded.
pub(super) async fn index_transcripts_leave_out_a_chat_without_an_item<
    S: WriteStore + IndexChangesStore,
>(
    store: &S,
) {
    const CASE: &str = "index_transcripts_leave_out_a_chat_without_an_item";
    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        Some("sonnet".to_owned()),
    );
    store.start_chat_run(&chat).await.expect(CASE);
    store
        .append_events(
            StepFence::Unleased,
            &[chat_event(chat.step_id, 0), chat_event(chat.step_id, 1)],
        )
        .await
        .expect(CASE);
    assert!(
        transcripts_of(CASE, store, &[ids::PROJECT_HTUI], &[])
            .await
            .iter()
            .all(|step| step.step_id != chat.step_id && step.run_id != chat.run_id),
        "{CASE}: the chat's step is not listed"
    );
    let heads = store
        .index_transcript_heads(&[ids::PROJECT_HTUI])
        .await
        .expect(CASE);
    assert!(
        !heads.contains_key(&chat.step_id),
        "{CASE}: nor has it a head: {heads:?}"
    );
}

/// MOD-112 M3 plan D8: a head is the step's last `seq` over every kind; a step without events
/// has none, and a project not asked about answers none.
pub(super) async fn index_transcript_heads_are_each_item_run_steps_last_seq<
    S: WriteStore + IndexChangesStore,
>(
    store: &S,
) {
    const CASE: &str = "index_transcript_heads_are_each_item_run_steps_last_seq";
    let heads = |projects: &'static [ProjectId]| async move {
        store.index_transcript_heads(projects).await.expect(CASE)
    };
    assert_eq!(
        heads(&[ids::PROJECT_HTUI]).await,
        std::collections::BTreeMap::from([(ids::STEP_PLAN, 7)]),
        "{CASE}: STEP_PLAN ends at seq 7 (a `done`); the demo's other steps have no events"
    );
    assert!(heads(&[ids::PROJECT_AGY]).await.is_empty(), "{CASE}: agy");
    assert!(heads(&[]).await.is_empty(), "{CASE}: no project asked");
    append_plan_tail(CASE, store).await;
    assert_eq!(
        heads(&[ids::PROJECT_HTUI, ids::PROJECT_AGY]).await,
        std::collections::BTreeMap::from([(ids::STEP_PLAN, 9)]),
        "{CASE}: the tool result at seq 9 is the head, though no transcript kind"
    );
}

/// MOD-112 M3 plan D8: `index_events` reads the named events whole, `(step, seq)` ascending,
/// skips a key with no row and never reads `raw`.
pub(super) async fn index_events_read_the_named_events_in_order<
    S: WriteStore + IndexChangesStore,
>(
    store: &S,
) {
    const CASE: &str = "index_events_read_the_named_events_in_order";
    let log = store
        .step_events(ids::STEP_PLAN)
        .await
        .expect(CASE)
        .expect("STEP_PLAN has a cached log");
    let expected: Vec<SessionEvent> = [0, 5]
        .into_iter()
        .map(|seq| SessionEvent {
            raw: None,
            ..log
                .iter()
                .find(|event| event.seq == seq)
                .expect("the demo log has seqs 0 and 5")
                .clone()
        })
        .collect();
    assert_eq!(
        store
            .index_events(&[
                (ids::STEP_PLAN, 5),
                (ids::STEP_PLAN, 0),
                (ids::STEP_PLAN, 99)
            ])
            .await
            .expect(CASE),
        expected,
        "{CASE}: seq 0 then 5; 99 has no row"
    );
    assert!(
        store.index_events(&[]).await.expect(CASE).is_empty(),
        "{CASE}: no key, no event"
    );
}
