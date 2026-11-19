//! The component catalogue half of the store conformance suite (MOD-117 M1, plan D4-D11): the
//! cases every [`ComponentKindStore`] shows, written against no concrete store, as
//! `store::draft::conformance`'s are. `MemStore` runs them in `htui-core`'s
//! `component_kind_store` tests, `PgStore` and `Writer` in `htui-store`'s.
//!
//! The factory hands each case a store seeded as Postgres is at connect (plan D10): the bundled
//! catalogue applied, nothing else written. `MemStore::demo()` is one; a freshly migrated and
//! bootstrapped database is another. Times are compared only as "not before", never for equality,
//! except a token read back from the row it came from.

use core::future::Future;
use std::collections::BTreeMap;

use crate::model::component_kind::bundled;
use crate::model::{
    COMPONENT_SPEC_FORMAT, CatalogueMergeOutcome, CatalogueSource, ComponentCatalogue,
    ComponentCatalogueState, ComponentCatalogueUpdate, ComponentKind, ComponentKindId,
    ComponentKindSpec, ComponentType, EnvTemplate, KindContainer, KindOrigin, KindPort,
    NewComponentKind, catalogue_url_refusal,
};
use crate::store::{
    CasOutcome, ComponentKindStore, StoreError, component_kind_is_bundled,
    component_kind_slug_taken,
};

/// The component catalogue cases (MOD-117 M1 plan D4-D11), in run order. A name never changes.
///
/// A list of its own, bound to [`ComponentKindStore`] alone: only `MemStore`, `PgStore` and
/// `Writer` implement it. Cases write, so [`run_all_component_kinds`] builds a fresh store per
/// case.
pub const COMPONENT_KIND_CASES: [&str; 10] = [
    "the_seeded_catalogue_lists_every_bundled_kind",
    "an_update_adds_new_kinds_and_versions",
    "an_update_keeps_user_kinds_and_edits",
    "an_older_file_changes_no_kind",
    "a_kind_no_longer_published_is_kept",
    "adding_refuses_a_taken_slug_and_an_invalid_spec",
    "editing_marks_a_bundled_kind_edited",
    "editing_with_a_spent_token_is_stale",
    "deleting_takes_user_kinds_only",
    "the_catalogue_url_is_set_and_cleared",
];

/// Runs one [`COMPONENT_KIND_CASES`] case by name against a seeded store. Every arm is boxed, as
/// `store::conformance::run_case`'s are (MOD-137).
///
/// # Panics
///
/// On the first failed assertion, naming the case, and on an unknown `name`.
pub async fn run_component_kind_case<S>(name: &str, store: &S)
where
    S: ComponentKindStore,
{
    match name {
        "the_seeded_catalogue_lists_every_bundled_kind" => {
            Box::pin(the_seeded_catalogue_lists_every_bundled_kind(store)).await;
        }
        "an_update_adds_new_kinds_and_versions" => {
            Box::pin(an_update_adds_new_kinds_and_versions(store)).await;
        }
        "an_update_keeps_user_kinds_and_edits" => {
            Box::pin(an_update_keeps_user_kinds_and_edits(store)).await;
        }
        "an_older_file_changes_no_kind" => {
            Box::pin(an_older_file_changes_no_kind(store)).await;
        }
        "a_kind_no_longer_published_is_kept" => {
            Box::pin(a_kind_no_longer_published_is_kept(store)).await;
        }
        "adding_refuses_a_taken_slug_and_an_invalid_spec" => {
            Box::pin(adding_refuses_a_taken_slug_and_an_invalid_spec(store)).await;
        }
        "editing_marks_a_bundled_kind_edited" => {
            Box::pin(editing_marks_a_bundled_kind_edited(store)).await;
        }
        "editing_with_a_spent_token_is_stale" => {
            Box::pin(editing_with_a_spent_token_is_stale(store)).await;
        }
        "deleting_takes_user_kinds_only" => {
            Box::pin(deleting_takes_user_kinds_only(store)).await;
        }
        "the_catalogue_url_is_set_and_cleared" => {
            Box::pin(the_catalogue_url_is_set_and_cleared(store)).await;
        }
        other => panic!(
            "unknown component kind case `{other}`; COMPONENT_KIND_CASES and \
             run_component_kind_case disagree"
        ),
    }
}

/// Runs every case in [`COMPONENT_KIND_CASES`], each against a store `make` produced fresh.
///
/// # Panics
///
/// On the first failed assertion, naming the case.
pub async fn run_all_component_kinds<S, F, Fut>(make: F)
where
    S: ComponentKindStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    for name in COMPONENT_KIND_CASES {
        run_component_kind_case(name, &make().await).await;
    }
}

/// The bundled spec of `slug`.
fn bundled_spec(slug: &str) -> ComponentKindSpec {
    bundled()
        .kinds
        .iter()
        .find(|(each, _)| each == slug)
        .map(|(_, spec)| spec.clone())
        .unwrap_or_else(|| panic!("`{slug}` is a bundled kind"))
}

/// A person's kind no catalogue has: one container, one port, one project env template.
fn kafka_spec(component_type: ComponentType) -> ComponentKindSpec {
    ComponentKindSpec {
        component_type,
        name: "Kafka".to_owned(),
        description: "A broker of our own.".to_owned(),
        versions: vec!["3.9".to_owned(), "4.0".to_owned()],
        default_version: "4.0".to_owned(),
        tag_pattern: None,
        max_versions: 10,
        password: None,
        services: None,
        containers: vec![KindContainer {
            key: "main".to_owned(),
            label: "Kafka".to_owned(),
            image: "apache/kafka".to_owned(),
            ports: vec![KindPort {
                name: "broker".to_owned(),
                container: 9092,
                host: 9092,
            }],
            volume: None,
            docker_socket: false,
            default_on: true,
            command: Vec::new(),
            serves: Vec::new(),
            env: BTreeMap::new(),
            project_env: vec![EnvTemplate {
                name: "KAFKA_BOOTSTRAP".to_owned(),
                value: "{host}:{port}".to_owned(),
            }],
            healthcheck: None,
        }],
    }
}

/// The bundled catalogue at `revision`, edited by `edit`, from `source`, with `tags`.
fn file_update(
    revision: u32,
    source: CatalogueSource,
    edit: impl FnOnce(&mut Vec<(String, ComponentKindSpec)>),
    tags: &[(&str, &[&str])],
) -> ComponentCatalogueUpdate {
    let mut kinds = bundled().kinds.clone();
    edit(&mut kinds);
    ComponentCatalogueUpdate {
        file: ComponentCatalogue {
            format: COMPONENT_SPEC_FORMAT,
            revision,
            kinds,
        },
        source,
        tags: tags
            .iter()
            .map(|(slug, tags)| {
                (
                    (*slug).to_owned(),
                    tags.iter().map(|tag| (*tag).to_owned()).collect(),
                )
            })
            .collect(),
    }
}

/// `slug`'s spec in `kinds`, for an edit.
fn spec_mut<'a>(
    kinds: &'a mut [(String, ComponentKindSpec)],
    slug: &str,
) -> &'a mut ComponentKindSpec {
    kinds
        .iter_mut()
        .find(|(each, _)| each == slug)
        .map(|(_, spec)| spec)
        .unwrap_or_else(|| panic!("`{slug}` is in the file"))
}

async fn kinds<S: ComponentKindStore>(store: &S) -> Vec<ComponentKind> {
    store.component_kinds().await.expect("component_kinds")
}

async fn kind<S: ComponentKindStore>(store: &S, slug: &str) -> ComponentKind {
    kinds(store)
        .await
        .into_iter()
        .find(|row| row.slug == slug)
        .unwrap_or_else(|| panic!("`{slug}` is listed"))
}

async fn state<S: ComponentKindStore>(store: &S) -> ComponentCatalogueState {
    store
        .component_catalogue_state()
        .await
        .expect("component_catalogue_state")
        .expect("the store starts seeded")
}

fn edit_outcome(outcome: CasOutcome<ComponentKind>, case: &str) -> ComponentKind {
    match outcome {
        CasOutcome::Applied(row) => row,
        CasOutcome::Stale(row) => panic!("{case}: the token was fresh, got Stale({row:?})"),
    }
}

async fn the_seeded_catalogue_lists_every_bundled_kind<S: ComponentKindStore>(store: &S) {
    let case = "the_seeded_catalogue_lists_every_bundled_kind";
    let rows = kinds(store).await;
    let mut listed: Vec<&str> = rows.iter().map(|row| row.slug.as_str()).collect();
    listed.sort_unstable();
    let mut expected: Vec<&str> = bundled()
        .kinds
        .iter()
        .map(|(slug, _)| slug.as_str())
        .collect();
    expected.sort_unstable();
    assert_eq!(listed, expected, "{case}: one row per bundled kind");
    for row in &rows {
        assert_eq!(row.origin, KindOrigin::Bundled, "{case}: {}", row.slug);
        assert!(!row.edited, "{case}: {} is not edited", row.slug);
        assert_eq!(row.spec, bundled_spec(&row.slug), "{case}: {}", row.slug);
        assert_eq!(row.base.as_ref(), Some(&row.spec), "{case}: {}", row.slug);
        assert_eq!(
            row.spec_format, COMPONENT_SPEC_FORMAT,
            "{case}: {}",
            row.slug
        );
        assert!(row.created_at <= row.updated_at, "{case}: {}", row.slug);
    }
    for pair in rows.windows(2) {
        let key = |row: &ComponentKind| {
            (
                row.spec.component_type.position(),
                row.spec.name.clone(),
                row.slug.clone(),
            )
        };
        assert!(
            key(&pair[0]) <= key(&pair[1]),
            "{case}: listed by type, then name (byte order), then slug: {} before {}",
            pair[0].slug,
            pair[1].slug
        );
    }
    let state = state(store).await;
    assert_eq!(state.revision, bundled().revision, "{case}");
    assert_eq!(state.source, CatalogueSource::Bundled, "{case}");
    assert_eq!(state.url, None, "{case}");
}

async fn an_update_adds_new_kinds_and_versions<S: ComponentKindStore>(store: &S) {
    let case = "an_update_adds_new_kinds_and_versions";
    let before = state(store).await;
    let update = file_update(
        bundled().revision + 1,
        CatalogueSource::Published,
        |kinds| {
            spec_mut(kinds, "postgres")
                .versions
                .insert(0, "19".to_owned());
            kinds.push(("kafka".to_owned(), kafka_spec(ComponentType::Queue)));
        },
        &[("redis", &["9", "8", "latest", "not a tag"])],
    );
    let outcome = store
        .apply_component_catalogue(update)
        .await
        .expect("apply_component_catalogue");
    assert_eq!(
        outcome,
        CatalogueMergeOutcome {
            added: vec!["kafka".to_owned()],
            updated: vec!["postgres".to_owned()],
            versions_added: BTreeMap::from([("redis".to_owned(), vec!["9".to_owned()])]),
            ..CatalogueMergeOutcome::default()
        },
        "{case}"
    );
    let kafka = kind(store, "kafka").await;
    assert_eq!(kafka.origin, KindOrigin::Bundled, "{case}");
    assert_eq!(kafka.base.as_ref(), Some(&kafka.spec), "{case}");
    assert!(!kafka.edited, "{case}");
    let mut sorted = kafka_spec(ComponentType::Queue);
    sorted.versions = vec!["4.0".to_owned(), "3.9".to_owned()];
    assert_eq!(
        kafka.spec, sorted,
        "{case}: stored versions are newest first"
    );
    let postgres = kind(store, "postgres").await;
    assert_eq!(postgres.spec.versions, ["19", "18", "17", "16"], "{case}");
    assert_eq!(postgres.base.as_ref(), Some(&postgres.spec), "{case}");
    assert!(postgres.updated_at >= before.updated_at, "{case}");
    let redis = kind(store, "redis").await;
    assert_eq!(redis.spec.versions, ["9", "8", "7"], "{case}");
    assert!(
        !redis.edited,
        "{case}: tags reach the spec and the base alike"
    );
    let after = state(store).await;
    assert_eq!(after.revision, bundled().revision + 1, "{case}");
    assert_eq!(after.source, CatalogueSource::Published, "{case}");
    assert!(after.updated_at >= before.updated_at, "{case}");
    assert_eq!(after.url, None, "{case}");
}

async fn an_update_keeps_user_kinds_and_edits<S: ComponentKindStore>(store: &S) {
    let case = "an_update_keeps_user_kinds_and_edits";
    let mine = store
        .add_component_kind(NewComponentKind {
            id: ComponentKindId::new(),
            slug: "kafka".to_owned(),
            spec: kafka_spec(ComponentType::CustomImage),
        })
        .await
        .expect("add_component_kind");
    let postgres = kind(store, "postgres").await;
    let mut ours = postgres.spec.clone();
    ours.description = "Ours.".to_owned();
    edit_outcome(
        store
            .edit_component_kind(postgres.id, postgres.updated_at, ours)
            .await
            .expect("edit_component_kind"),
        case,
    );
    let update = file_update(
        bundled().revision + 1,
        CatalogueSource::Published,
        |kinds| {
            spec_mut(kinds, "postgres").name = "PostgreSQL server".to_owned();
            kinds.push(("kafka".to_owned(), kafka_spec(ComponentType::Queue)));
        },
        &[],
    );
    let outcome = store
        .apply_component_catalogue(update)
        .await
        .expect("apply_component_catalogue");
    assert_eq!(
        outcome,
        CatalogueMergeOutcome {
            updated: vec!["postgres".to_owned()],
            kept_edited: BTreeMap::from([("postgres".to_owned(), vec!["description".to_owned()])]),
            shadowed: vec!["kafka".to_owned()],
            ..CatalogueMergeOutcome::default()
        },
        "{case}"
    );
    assert_eq!(
        kind(store, "kafka").await,
        mine,
        "{case}: a person's kind is untouched"
    );
    let postgres = kind(store, "postgres").await;
    assert_eq!(postgres.spec.name, "PostgreSQL server", "{case}");
    assert_eq!(postgres.spec.description, "Ours.", "{case}");
    assert!(postgres.edited, "{case}");
    let base = postgres.base.expect("a bundled kind has a base");
    assert_eq!(base.name, "PostgreSQL server", "{case}");
    assert_eq!(
        base.description,
        bundled_spec("postgres").description,
        "{case}"
    );
}

async fn an_older_file_changes_no_kind<S: ComponentKindStore>(store: &S) {
    let case = "an_older_file_changes_no_kind";
    let newer = bundled().revision + 1;
    store
        .apply_component_catalogue(file_update(newer, CatalogueSource::Published, |_| {}, &[]))
        .await
        .expect("apply_component_catalogue");
    let before_rows = kinds(store).await;
    let before = state(store).await;
    let older = file_update(
        bundled().revision,
        CatalogueSource::Bundled,
        |kinds| {
            spec_mut(kinds, "postgres").name = "Old words".to_owned();
            kinds.push(("kafka".to_owned(), kafka_spec(ComponentType::Queue)));
        },
        &[],
    );
    let outcome = store
        .apply_component_catalogue(older)
        .await
        .expect("apply_component_catalogue");
    assert_eq!(
        outcome,
        CatalogueMergeOutcome {
            file_skipped: Some((bundled().revision, newer)),
            ..CatalogueMergeOutcome::default()
        },
        "{case}"
    );
    assert_eq!(kinds(store).await, before_rows, "{case}: no kind moved");
    let after = state(store).await;
    assert_eq!(after.revision, newer, "{case}");
    assert_eq!(after.source, CatalogueSource::Published, "{case}");
    assert!(after.updated_at >= before.updated_at, "{case}");
}

async fn a_kind_no_longer_published_is_kept<S: ComponentKindStore>(store: &S) {
    let case = "a_kind_no_longer_published_is_kept";
    let elasticmq = kind(store, "elasticmq").await;
    let update = file_update(
        bundled().revision + 1,
        CatalogueSource::Published,
        |kinds| kinds.retain(|(slug, _)| slug != "elasticmq"),
        &[],
    );
    let outcome = store
        .apply_component_catalogue(update)
        .await
        .expect("apply_component_catalogue");
    assert_eq!(
        outcome,
        CatalogueMergeOutcome {
            unpublished: vec!["elasticmq".to_owned()],
            ..CatalogueMergeOutcome::default()
        },
        "{case}"
    );
    assert_eq!(
        kind(store, "elasticmq").await,
        elasticmq,
        "{case}: kept as it was"
    );
    assert_eq!(
        state(store).await.revision,
        bundled().revision + 1,
        "{case}"
    );
}

async fn adding_refuses_a_taken_slug_and_an_invalid_spec<S: ComponentKindStore>(store: &S) {
    let case = "adding_refuses_a_taken_slug_and_an_invalid_spec";
    let count = kinds(store).await.len();
    let add = |slug: &str, spec: ComponentKindSpec| NewComponentKind {
        id: ComponentKindId::new(),
        slug: slug.to_owned(),
        spec,
    };
    assert_eq!(
        store
            .add_component_kind(add("postgres", kafka_spec(ComponentType::CustomImage)))
            .await,
        Err(StoreError::Constraint(component_kind_slug_taken(
            "postgres"
        ))),
        "{case}"
    );
    let mut empty = kafka_spec(ComponentType::CustomImage);
    empty.versions.clear();
    let refusal = empty.refusal("kafka").expect("no version is refused");
    assert_eq!(
        store.add_component_kind(add("kafka", empty)).await,
        Err(StoreError::Constraint(refusal)),
        "{case}"
    );
    let spec = kafka_spec(ComponentType::CustomImage);
    let refusal = spec.refusal("Kafka!").expect("a bad slug is refused");
    assert_eq!(
        store.add_component_kind(add("Kafka!", spec)).await,
        Err(StoreError::Constraint(refusal)),
        "{case}"
    );
    let postgres = kind(store, "postgres").await;
    let id_taken = store
        .add_component_kind(NewComponentKind {
            id: postgres.id,
            slug: "kafka".to_owned(),
            spec: kafka_spec(ComponentType::CustomImage),
        })
        .await;
    assert!(
        matches!(id_taken, Err(StoreError::Constraint(_))),
        "{case}: an id in use is refused: {id_taken:?}"
    );
    assert_eq!(
        kind(store, "postgres").await,
        postgres,
        "{case}: the row holding the id is untouched"
    );
    assert_eq!(
        kinds(store).await.len(),
        count,
        "{case}: a refusal writes nothing"
    );
    let row = store
        .add_component_kind(add("kafka", kafka_spec(ComponentType::CustomImage)))
        .await
        .expect("a valid kind is added");
    assert_eq!(row.origin, KindOrigin::User, "{case}");
    assert!(!row.edited, "{case}");
    assert_eq!(row.base, None, "{case}");
    assert_eq!(row.spec_format, COMPONENT_SPEC_FORMAT, "{case}");
    assert_eq!(row.spec.versions, ["4.0", "3.9"], "{case}: newest first");
    assert_eq!(kind(store, "kafka").await, row, "{case}");
}

async fn editing_marks_a_bundled_kind_edited<S: ComponentKindStore>(store: &S) {
    let case = "editing_marks_a_bundled_kind_edited";
    let redis = kind(store, "redis").await;
    let mut ours = redis.spec.clone();
    ours.description = "Ours.".to_owned();
    ours.versions.push("6".to_owned());
    let edited = edit_outcome(
        store
            .edit_component_kind(redis.id, redis.updated_at, ours.clone())
            .await
            .expect("edit_component_kind"),
        case,
    );
    assert!(edited.edited, "{case}");
    assert_eq!(edited.spec, ours, "{case}");
    assert_eq!(
        edited.base, redis.base,
        "{case}: the base is the catalogue's"
    );
    assert_eq!(edited.slug, "redis", "{case}");
    assert!(edited.updated_at >= redis.updated_at, "{case}");
    assert_eq!(kind(store, "redis").await, edited, "{case}");
    let back = edit_outcome(
        store
            .edit_component_kind(redis.id, edited.updated_at, redis.spec.clone())
            .await
            .expect("edit_component_kind"),
        case,
    );
    assert!(
        !back.edited,
        "{case}: the catalogue's spec again is not an edit"
    );
    let mine = store
        .add_component_kind(NewComponentKind {
            id: ComponentKindId::new(),
            slug: "kafka".to_owned(),
            spec: kafka_spec(ComponentType::CustomImage),
        })
        .await
        .expect("add_component_kind");
    let mut changed = mine.spec.clone();
    changed.name = "Our Kafka".to_owned();
    let mine = edit_outcome(
        store
            .edit_component_kind(mine.id, mine.updated_at, changed)
            .await
            .expect("edit_component_kind"),
        case,
    );
    assert!(
        !mine.edited,
        "{case}: a person's kind has no base to differ from"
    );
    assert_eq!(mine.spec.name, "Our Kafka", "{case}");
}

async fn editing_with_a_spent_token_is_stale<S: ComponentKindStore>(store: &S) {
    let case = "editing_with_a_spent_token_is_stale";
    let mut bad = bundled_spec("postgres");
    bad.versions.clear();
    let unknown = ComponentKindId::new();
    assert_eq!(
        store
            .edit_component_kind(unknown, chrono::Utc::now(), bad.clone())
            .await,
        Err(StoreError::NotFound {
            entity: "component_kind",
            id: unknown.to_string(),
        }),
        "{case}"
    );
    let postgres = kind(store, "postgres").await;
    let mut ours = postgres.spec.clone();
    ours.description = "Ours.".to_owned();
    let first = edit_outcome(
        store
            .edit_component_kind(postgres.id, postgres.updated_at, ours)
            .await
            .expect("edit_component_kind"),
        case,
    );
    match store
        .edit_component_kind(postgres.id, postgres.updated_at, bad.clone())
        .await
        .expect("a spent token answers Stale before the spec is judged")
    {
        CasOutcome::Stale(current) => assert_eq!(current, first, "{case}"),
        CasOutcome::Applied(row) => panic!("{case}: a spent token applied: {row:?}"),
    }
    let refusal = bad.refusal("postgres").expect("no version is refused");
    assert_eq!(
        store
            .edit_component_kind(postgres.id, first.updated_at, bad)
            .await,
        Err(StoreError::Constraint(refusal)),
        "{case}"
    );
    assert_eq!(
        kind(store, "postgres").await,
        first,
        "{case}: a refusal writes nothing"
    );
}

async fn deleting_takes_user_kinds_only<S: ComponentKindStore>(store: &S) {
    let case = "deleting_takes_user_kinds_only";
    let unknown = ComponentKindId::new();
    assert_eq!(
        store.delete_component_kind(unknown).await,
        Err(StoreError::NotFound {
            entity: "component_kind",
            id: unknown.to_string(),
        }),
        "{case}"
    );
    let postgres = kind(store, "postgres").await;
    assert_eq!(
        store.delete_component_kind(postgres.id).await,
        Err(StoreError::Constraint(component_kind_is_bundled(
            "postgres"
        ))),
        "{case}"
    );
    assert_eq!(
        kind(store, "postgres").await,
        postgres,
        "{case}: still there"
    );
    let mine = store
        .add_component_kind(NewComponentKind {
            id: ComponentKindId::new(),
            slug: "kafka".to_owned(),
            spec: kafka_spec(ComponentType::CustomImage),
        })
        .await
        .expect("add_component_kind");
    store
        .delete_component_kind(mine.id)
        .await
        .expect("a person's kind is deleted");
    assert!(
        kinds(store).await.iter().all(|row| row.slug != "kafka"),
        "{case}: gone"
    );
    assert_eq!(
        store.delete_component_kind(mine.id).await,
        Err(StoreError::NotFound {
            entity: "component_kind",
            id: mine.id.to_string(),
        }),
        "{case}"
    );
}

async fn the_catalogue_url_is_set_and_cleared<S: ComponentKindStore>(store: &S) {
    let case = "the_catalogue_url_is_set_and_cleared";
    let before = state(store).await;
    let url = "https://example.com/catalogue/components.toml";
    let set = store
        .set_component_catalogue_url(Some(url.to_owned()))
        .await
        .expect("set_component_catalogue_url");
    assert_eq!(
        set,
        ComponentCatalogueState {
            url: Some(url.to_owned()),
            ..before.clone()
        },
        "{case}: only the URL moves"
    );
    assert_eq!(state(store).await, set, "{case}");
    let refusal = catalogue_url_refusal("ftp://example.com/c.toml").expect("ftp is refused");
    assert_eq!(
        store
            .set_component_catalogue_url(Some("ftp://example.com/c.toml".to_owned()))
            .await,
        Err(StoreError::Constraint(refusal)),
        "{case}"
    );
    assert_eq!(state(store).await.url.as_deref(), Some(url), "{case}");
    let cleared = store
        .set_component_catalogue_url(None)
        .await
        .expect("set_component_catalogue_url");
    assert_eq!(cleared, before, "{case}: cleared");
    assert_eq!(state(store).await, before, "{case}");
}
