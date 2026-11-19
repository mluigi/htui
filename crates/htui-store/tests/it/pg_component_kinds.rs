//! MOD-117 M1's component catalogue store (`htui_core::store::ComponentKindStore`, plan D4-D11)
//! over Postgres: the `COMPONENT_KIND_CASES` against `PgStore`, then what only Postgres shows (the
//! seed at connect and on an upgrade, two applies racing, a row a newer htui wrote) and the
//! `Writer`'s forwarding.
//!
//! Each conformance case gets its own database: every case writes. A `fresh_db` is seeded as
//! every connect seeds it (plan D10), which is the factory the cases expect.

use std::collections::BTreeMap;

use htui_core::model::component_kind::bundled;
use htui_core::model::{
    COMPONENT_SPEC_FORMAT, CatalogueSource, ComponentCatalogue, ComponentCatalogueState,
    ComponentCatalogueUpdate, ComponentKind, ComponentKindId, ComponentKindSpec, KindOrigin,
    NewComponentKind,
};
use htui_core::store::component_kind::conformance::{
    COMPONENT_KIND_CASES, run_component_kind_case,
};
use htui_core::store::{
    CasOutcome, ComponentKindStore, MemStore, StoreError, component_kind_from_newer_htui,
};
use htui_store::Writer;
use htui_store::pg::PgStore;
use htui_store::testkit as common;

#[tokio::test]
async fn component_kind_cases_pass_on_pg() {
    for name in COMPONENT_KIND_CASES {
        let Some(db) = Box::pin(common::fresh_db()).await else {
            return; // `common` printed the skip line already (plan D13).
        };
        println!("component kind case {name}");
        run_component_kind_case(name, &db.store).await;
        db.drop_db().await;
    }
}

async fn kinds<S: ComponentKindStore>(store: &S) -> Vec<ComponentKind> {
    store.component_kinds().await.expect("component_kinds")
}

async fn kind<S: ComponentKindStore>(store: &S, slug: &str) -> ComponentKind {
    kinds(store)
        .await
        .into_iter()
        .find(|row| row.slug == slug)
        .unwrap_or_else(|| panic!("`{slug}` is stored"))
}

async fn state<S: ComponentKindStore>(store: &S) -> ComponentCatalogueState {
    store
        .component_catalogue_state()
        .await
        .expect("component_catalogue_state")
        .expect("the catalogue is seeded")
}

/// The bundled catalogue as a `bundled` update with no tags.
fn bundled_update() -> ComponentCatalogueUpdate {
    ComponentCatalogueUpdate {
        file: bundled().clone(),
        source: CatalogueSource::Bundled,
        tags: BTreeMap::new(),
    }
}

/// `slug`'s bundled spec.
fn bundled_spec(slug: &str) -> ComponentKindSpec {
    bundled()
        .kinds
        .iter()
        .find(|(each, _)| each == slug)
        .map(|(_, spec)| spec.clone())
        .unwrap_or_else(|| panic!("`{slug}` is a bundled kind"))
}

#[tokio::test]
async fn a_first_connect_seeds_and_a_reconnect_does_not_restamp() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let seeded = kinds(&db.store).await;
    let first = state(&db.store).await;
    assert_eq!(
        seeded.len(),
        bundled().kinds.len(),
        "the first connect seeds every bundled kind"
    );
    assert!(
        seeded
            .iter()
            .all(|row| row.origin == KindOrigin::Bundled && !row.edited),
        "every seeded kind is bundled and untouched"
    );
    assert_eq!(first.revision, bundled().revision);
    assert_eq!(first.source, CatalogueSource::Bundled);
    assert_eq!(first.url, None);

    let again = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("reconnect")
        .store;
    assert_eq!(
        kinds(&again).await,
        seeded,
        "a reconnect writes no kind: every row and its updated_at as the first connect left them"
    );
    assert_eq!(
        state(&again).await,
        first,
        "a reconnect leaves the state's updated_at where it was"
    );

    db.drop_db().await;
}

#[tokio::test]
async fn a_newer_bundled_revision_reseeds() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let redis = kind(&db.store, "redis").await;
    let mut edited = redis.spec.clone();
    edited.description = "Our own cache.".to_owned();
    let CasOutcome::Applied(redis) = db
        .store
        .edit_component_kind(redis.id, redis.updated_at, edited.clone())
        .await
        .expect("edit redis")
    else {
        panic!("a fresh token applies");
    };
    assert!(redis.edited);

    // An older bundled file wrote `postgres` under another name and had no `mysql`.
    sqlx::query(
        "UPDATE component_kind \
            SET spec = jsonb_set(spec, '{name}', '\"Old PostgreSQL\"'), \
                base = jsonb_set(base, '{name}', '\"Old PostgreSQL\"') \
          WHERE slug = 'postgres'",
    )
    .execute(&db.pool)
    .await
    .expect("age postgres");
    sqlx::query("DELETE FROM component_kind WHERE slug = 'mysql'")
        .execute(&db.pool)
        .await
        .expect("drop mysql");
    let unchanged = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("reconnect at the same revision")
        .store;
    assert_eq!(
        kind(&unchanged, "postgres").await.spec.name,
        "Old PostgreSQL",
        "the same revision does not reseed"
    );

    let lowered = i32::try_from(bundled().revision).expect("fits") - 1;
    sqlx::query("UPDATE component_catalogue SET revision = $1")
        .bind(lowered)
        .execute(&db.pool)
        .await
        .expect("lower the stored revision");
    let upgraded = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("reconnect under a newer bundled revision")
        .store;

    let postgres = kind(&upgraded, "postgres").await;
    assert_eq!(
        postgres.spec,
        bundled_spec("postgres"),
        "an untouched kind is refreshed"
    );
    assert!(!postgres.edited);
    assert_eq!(
        kind(&upgraded, "mysql").await.spec,
        bundled_spec("mysql"),
        "a kind the database lacks is added"
    );
    let kept = kind(&upgraded, "redis").await;
    assert_eq!(
        kept.spec.description, "Our own cache.",
        "an edited kind keeps the person's field"
    );
    assert!(kept.edited);
    let after = state(&upgraded).await;
    assert_eq!(after.revision, bundled().revision);
    assert_eq!(after.source, CatalogueSource::Bundled);
    assert_eq!(kinds(&upgraded).await.len(), bundled().kinds.len());

    db.drop_db().await;
}

#[tokio::test]
async fn two_applies_at_once_leave_one_row_per_slug() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let other = PgStore::connect(&db.url, &db.identity)
        .await
        .expect("a second pool")
        .store;
    sqlx::query("DELETE FROM component_kind")
        .execute(&db.pool)
        .await
        .expect("empty the kinds");
    sqlx::query("DELETE FROM component_catalogue")
        .execute(&db.pool)
        .await
        .expect("empty the state");

    let (a, b) = tokio::join!(
        db.store.apply_component_catalogue(bundled_update()),
        other.apply_component_catalogue(bundled_update()),
    );
    let (a, b) = (a.expect("first apply"), b.expect("second apply"));
    let mut added = [a.added.len(), b.added.len()];
    added.sort_unstable();
    assert_eq!(
        added,
        [0, bundled().kinds.len()],
        "one apply adds every kind, the other waits for it and adds none"
    );

    let per_slug: Vec<(String, i64)> = sqlx::query_as(
        "SELECT slug, count(*) FROM component_kind GROUP BY slug HAVING count(*) > 1",
    )
    .fetch_all(&db.pool)
    .await
    .expect("count per slug");
    assert!(per_slug.is_empty(), "one row per slug, got {per_slug:?}");
    assert_eq!(kinds(&db.store).await.len(), bundled().kinds.len());

    db.drop_db().await;
}

#[tokio::test]
async fn a_row_from_a_newer_htui_is_left_alone() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let newer_format = i16::try_from(COMPONENT_SPEC_FORMAT + 1).expect("fits");
    sqlx::query(
        "UPDATE component_kind \
            SET spec_format = $1, spec = spec || '{\"from_the_future\": true}' \
          WHERE slug = 'postgres'",
    )
    .bind(newer_format)
    .execute(&db.pool)
    .await
    .expect("stamp postgres as a newer htui's");
    let newer = kind(&db.store, "postgres").await;
    assert_eq!(
        newer.spec_format,
        COMPONENT_SPEC_FORMAT + 1,
        "the row reads, its unknown field dropped"
    );
    let raw_before: serde_json::Value =
        sqlx::query_scalar("SELECT spec FROM component_kind WHERE slug = 'postgres'")
            .fetch_one(&db.pool)
            .await
            .expect("read the raw spec");

    let mut kinds_in_file = bundled().kinds.clone();
    kinds_in_file
        .iter_mut()
        .find(|(slug, _)| slug == "postgres")
        .expect("postgres is bundled")
        .1
        .name = "Renamed".to_owned();
    let outcome = db
        .store
        .apply_component_catalogue(ComponentCatalogueUpdate {
            file: ComponentCatalogue {
                format: COMPONENT_SPEC_FORMAT,
                revision: bundled().revision + 1,
                kinds: kinds_in_file,
            },
            source: CatalogueSource::Published,
            tags: BTreeMap::from([("postgres".to_owned(), vec!["19".to_owned()])]),
        })
        .await
        .expect("apply");
    assert_eq!(outcome.newer_format, ["postgres"]);
    assert!(!outcome.updated.contains(&"postgres".to_owned()));
    assert!(!outcome.versions_added.contains_key("postgres"));
    assert_eq!(
        kind(&db.store, "postgres").await,
        newer,
        "the apply leaves the row as it was"
    );
    let raw_after: serde_json::Value =
        sqlx::query_scalar("SELECT spec FROM component_kind WHERE slug = 'postgres'")
            .fetch_one(&db.pool)
            .await
            .expect("read the raw spec");
    assert_eq!(raw_after, raw_before, "the newer htui's field survives");

    assert_eq!(
        db.store
            .edit_component_kind(newer.id, newer.updated_at, newer.spec.clone())
            .await,
        Err(StoreError::Constraint(component_kind_from_newer_htui(
            "postgres",
            COMPONENT_SPEC_FORMAT + 1
        ))),
        "an edit is refused"
    );

    db.drop_db().await;
}

/// A person's kind for the `Writer` round trip: `custom_image`, no version source.
fn own_spec() -> ComponentKindSpec {
    let mut spec = bundled_spec("redis");
    spec.component_type = htui_core::model::ComponentType::CustomImage;
    spec.name = "Our cache".to_owned();
    spec.tag_pattern = None;
    spec
}

/// Plan D5: the `Writer` forwards every method to its arm, so both arms answer alike.
#[tokio::test]
async fn the_writer_forwards_both_ways() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    for writer in [
        Writer::Online(db.store.clone()),
        Writer::Memory(MemStore::demo()),
    ] {
        let listed = writer.component_kinds().await.expect("component_kinds");
        assert_eq!(
            listed.len(),
            bundled().kinds.len(),
            "seeded through the writer"
        );
        let seeded = state(&writer).await;
        assert_eq!(seeded.revision, bundled().revision);

        let outcome = writer
            .apply_component_catalogue(bundled_update())
            .await
            .expect("apply through the writer");
        assert!(outcome.added.is_empty() && outcome.updated.is_empty());

        let id = ComponentKindId::new();
        let added = writer
            .add_component_kind(NewComponentKind {
                id,
                slug: "our-cache".to_owned(),
                spec: own_spec(),
            })
            .await
            .expect("add through the writer");
        assert_eq!(added.origin, KindOrigin::User);
        let mut renamed = own_spec();
        renamed.name = "Our renamed cache".to_owned();
        let CasOutcome::Applied(edited) = writer
            .edit_component_kind(id, added.updated_at, renamed)
            .await
            .expect("edit through the writer")
        else {
            panic!("a fresh token applies");
        };
        assert_eq!(edited.spec.name, "Our renamed cache");
        writer
            .delete_component_kind(id)
            .await
            .expect("delete through the writer");
        assert!(
            !kinds(&writer)
                .await
                .iter()
                .any(|row| row.slug == "our-cache"),
            "deleted"
        );

        let url = "https://example.com/components.toml".to_owned();
        let set = writer
            .set_component_catalogue_url(Some(url.clone()))
            .await
            .expect("set the url through the writer");
        assert_eq!(set.url.as_deref(), Some(url.as_str()));
        assert_eq!(state(&writer).await.url, Some(url));
    }

    db.drop_db().await;
}
