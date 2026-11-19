//! The component catalogue of `Settings › Catalogue` (MOD-117 M1, plan D11, D13): [`serve`], the
//! five catalogue requests the store loop serves through the writer. The sixth,
//! `UpdateComponentCatalogue`, reads the network and is the agent runtime's
//! (`agent_worker`), which runs `htui_agent`'s update; only its name lives here.
//!
//! Neither table is mirrored (plan D5), so offline every request is refused before any read. A
//! store refusal is the store's own sentence, sent bare (B-11).

use htui_core::store::{CasOutcome, ComponentKindStore as _, Result as StoreResult, StoreError};
use htui_store::{Backend, DATABASE_UNREACHABLE, Writer};

use crate::store_worker::{StoreReply, StoreRequest};

/// The six request names, in [`StoreRequest`] order (MOD-117 M1). `StoreRequest::name`'s arms
/// spell the same six and `request_names_match_the_name_arms` pins them together.
pub const REQUEST_NAMES: [&str; 6] = [
    "component_kinds",
    "add_component_kind",
    "edit_component_kind",
    "delete_component_kind",
    "set_component_catalogue_url",
    "update_component_catalogue",
];

/// The read's name: a refused read leaves the section with no list.
pub const READ_NAME: &str = REQUEST_NAMES[0];

/// The update's name: what the runtime answers it by, and what the section's `busy` holds.
pub const UPDATE_NAME: &str = REQUEST_NAMES[5];

/// Serves the five catalogue requests (MOD-117 M1 plan D11, D13) in the store loop.
///
/// Offline there is no writer, and all five are `Err(Unreachable(DATABASE_UNREACHABLE))` before
/// any read (`R-STO-4`). A store `Constraint` from a write is `Ok(Failed)` carrying its sentence
/// byte for byte (B-11); every other error propagates, so an `Unreachable` still drops an
/// `Online` backend onto the mirror. An edit whose token is spent answers
/// [`StoreReply::ComponentKindStale`] with the row as it is now; setting the URL answers the
/// kinds and the state re-read after the write.
///
/// # Errors
/// Whatever the store reports, `Unreachable` offline, and `Backend` for a request that is not one
/// of the five.
pub async fn serve(backend: &Backend, request: &StoreRequest) -> StoreResult<StoreReply> {
    let writer = backend
        .writer()
        .ok_or_else(|| StoreError::Unreachable(DATABASE_UNREACHABLE.to_owned()))?;

    let written = match request {
        StoreRequest::ComponentKinds => return read(&writer).await,
        StoreRequest::AddComponentKind { new } => writer
            .add_component_kind((**new).clone())
            .await
            .map(|row| StoreReply::ComponentKindSaved(Box::new(row))),
        StoreRequest::EditComponentKind { id, expected, spec } => writer
            .edit_component_kind(*id, *expected, (**spec).clone())
            .await
            .map(|outcome| match outcome {
                CasOutcome::Applied(row) => StoreReply::ComponentKindSaved(Box::new(row)),
                CasOutcome::Stale(row) => StoreReply::ComponentKindStale(Box::new(row)),
            }),
        StoreRequest::DeleteComponentKind { id } => writer
            .delete_component_kind(*id)
            .await
            .map(|()| StoreReply::ComponentKindDeleted(*id)),
        StoreRequest::SetComponentCatalogueUrl { url } => {
            match writer.set_component_catalogue_url(url.clone()).await {
                // The section renders the whole catalogue: re-read it after the write.
                Ok(_) => return read(&writer).await,
                Err(error) => Err(error),
            }
        }
        other => {
            return Err(StoreError::Backend(format!(
                "not a component catalogue request served by the store loop: {}",
                other.name()
            )));
        }
    };
    match written {
        Err(StoreError::Constraint(sentence)) => Ok(refused(request, sentence)),
        other => other,
    }
}

/// The kinds and the catalogue state, as the section renders them.
async fn read(writer: &Writer) -> StoreResult<StoreReply> {
    Ok(StoreReply::ComponentKinds {
        kinds: writer.component_kinds().await?,
        state: writer.component_catalogue_state().await?,
    })
}

/// A store refusal as the section shows it (I-8, B-11): `Failed` carrying the sentence itself,
/// never `constraint violated: …`.
fn refused(request: &StoreRequest, sentence: String) -> StoreReply {
    StoreReply::Failed {
        request: request.name(),
        message: sentence,
    }
}

#[cfg(test)]
mod tests {
    use super::{READ_NAME, REQUEST_NAMES, UPDATE_NAME, serve};
    use crate::store_worker::{StoreReply, StoreRequest};
    use chrono::Duration;
    use htui_core::model::{
        CatalogueSource, ComponentCatalogueState, ComponentKind, ComponentKindId, KindOrigin,
        NewComponentKind, catalogue_url_refusal,
    };
    use htui_core::store::{
        MemStore, StoreError, component_kind_is_bundled, component_kind_slug_taken,
    };
    use htui_store::{Backend, CacheStore, DATABASE_UNREACHABLE};

    fn demo() -> Backend {
        Backend::memory(MemStore::demo())
    }

    async fn offline() -> (tempfile::TempDir, Backend) {
        let root = tempfile::tempdir().expect("temp root");
        let cache = CacheStore::open(root.path(), "component-kinds-offline", 1)
            .await
            .expect("open a throwaway mirror");
        (root, Backend::Offline { cache, since: None })
    }

    /// The kinds and state as the read answers them.
    async fn catalogue(backend: &Backend) -> (Vec<ComponentKind>, Option<ComponentCatalogueState>) {
        match serve(backend, &StoreRequest::ComponentKinds).await {
            Ok(StoreReply::ComponentKinds { kinds, state }) => (kinds, state),
            other => panic!("the read answered {other:?}"),
        }
    }

    async fn kind(backend: &Backend, slug: &str) -> ComponentKind {
        catalogue(backend)
            .await
            .0
            .into_iter()
            .find(|row| row.slug == slug)
            .unwrap_or_else(|| panic!("`{slug}` is in the catalogue"))
    }

    /// A person's kind: postgres's spec under `slug`.
    async fn new_kind(backend: &Backend, slug: &str) -> NewComponentKind {
        NewComponentKind {
            id: ComponentKindId::new(),
            slug: slug.to_owned(),
            spec: kind(backend, "postgres").await.spec,
        }
    }

    #[track_caller]
    fn saved(reply: StoreReply) -> ComponentKind {
        match reply {
            StoreReply::ComponentKindSaved(row) => *row,
            other => panic!("expected `ComponentKindSaved`, not {other:?}"),
        }
    }

    #[track_caller]
    fn failed(reply: StoreReply, name: &str) -> String {
        match reply {
            StoreReply::Failed { request, message } => {
                assert_eq!(request, name);
                assert!(!message.contains("constraint violated"), "{message}");
                message
            }
            other => panic!("expected `Failed` for {name}, not {other:?}"),
        }
    }

    #[test]
    fn the_read_and_update_names_are_the_first_and_last() {
        assert_eq!(READ_NAME, "component_kinds");
        assert_eq!(UPDATE_NAME, "update_component_catalogue");
    }

    /// The demo store starts seeded with the bundled catalogue, as Postgres does (plan D10).
    #[tokio::test]
    async fn the_read_answers_the_kinds_and_the_state() {
        let (kinds, state) = catalogue(&demo()).await;
        assert!(kinds.iter().any(|row| row.slug == "postgres"), "{kinds:?}");
        assert!(
            kinds.iter().all(|row| row.origin == KindOrigin::Bundled),
            "only bundled kinds before anyone adds one"
        );
        let state = state.expect("the demo store applied the bundled catalogue");
        assert_eq!(state.source, CatalogueSource::Bundled);
        assert_eq!(state.url, None);
    }

    #[tokio::test]
    async fn an_add_answers_the_saved_row() {
        let backend = demo();
        let new = new_kind(&backend, "my-postgres").await;
        let id = new.id;

        let row = saved(
            serve(
                &backend,
                &StoreRequest::AddComponentKind { new: Box::new(new) },
            )
            .await
            .expect("the add is served"),
        );

        assert_eq!((row.id, row.slug.as_str()), (id, "my-postgres"));
        assert_eq!(row.origin, KindOrigin::User);
        assert_eq!(
            kind(&backend, "my-postgres").await,
            row,
            "the read holds it"
        );
    }

    /// B-11: the store's sentence, byte for byte.
    #[tokio::test]
    async fn a_refused_add_answers_the_stores_sentence_bare() {
        let backend = demo();
        let before = catalogue(&backend).await.0;
        let new = new_kind(&backend, "postgres").await;

        let reply = serve(
            &backend,
            &StoreRequest::AddComponentKind { new: Box::new(new) },
        )
        .await
        .expect("served");

        assert_eq!(
            failed(reply, "add_component_kind"),
            component_kind_slug_taken("postgres")
        );
        assert_eq!(catalogue(&backend).await.0, before, "nothing was written");
    }

    #[tokio::test]
    async fn an_edit_answers_the_saved_row() {
        let backend = demo();
        let before = kind(&backend, "postgres").await;
        let mut spec = before.spec.clone();
        spec.name = "Postgres (mine)".to_owned();

        let row = saved(
            serve(
                &backend,
                &StoreRequest::EditComponentKind {
                    id: before.id,
                    expected: before.updated_at,
                    spec: Box::new(spec),
                },
            )
            .await
            .expect("served"),
        );

        assert_eq!(row.id, before.id);
        assert_eq!(row.spec.name, "Postgres (mine)");
        assert!(
            row.edited,
            "a bundled kind reads edited once its spec moves"
        );
        assert!(row.updated_at > before.updated_at);
    }

    /// D11: a spent token answers the row as it is now, and writes nothing.
    #[tokio::test]
    async fn an_edit_with_a_spent_token_answers_stale() {
        let backend = demo();
        let before = kind(&backend, "postgres").await;
        let mut spec = before.spec.clone();
        spec.name = "Postgres (mine)".to_owned();

        let reply = serve(
            &backend,
            &StoreRequest::EditComponentKind {
                id: before.id,
                expected: before.updated_at - Duration::seconds(1),
                spec: Box::new(spec),
            },
        )
        .await
        .expect("served");

        match reply {
            StoreReply::ComponentKindStale(row) => assert_eq!(*row, before),
            other => panic!("a spent token is `ComponentKindStale`, not {other:?}"),
        }
        assert_eq!(kind(&backend, "postgres").await, before, "unchanged");
    }

    #[tokio::test]
    async fn a_refused_edit_answers_the_stores_sentence_bare() {
        let backend = demo();
        let before = kind(&backend, "postgres").await;
        let mut spec = before.spec.clone();
        spec.versions.clear();
        let expected = spec.refusal("postgres").expect("no versions is refused");

        let reply = serve(
            &backend,
            &StoreRequest::EditComponentKind {
                id: before.id,
                expected: before.updated_at,
                spec: Box::new(spec),
            },
        )
        .await
        .expect("served");

        assert_eq!(failed(reply, "edit_component_kind"), expected);
        assert_eq!(kind(&backend, "postgres").await, before, "unchanged");
    }

    #[tokio::test]
    async fn a_delete_answers_the_id_and_the_row_is_gone() {
        let backend = demo();
        let new = new_kind(&backend, "my-postgres").await;
        let id = new.id;
        serve(
            &backend,
            &StoreRequest::AddComponentKind { new: Box::new(new) },
        )
        .await
        .expect("the add is served");

        let reply = serve(&backend, &StoreRequest::DeleteComponentKind { id })
            .await
            .expect("served");

        match reply {
            StoreReply::ComponentKindDeleted(deleted) => assert_eq!(deleted, id),
            other => panic!("a delete answers `ComponentKindDeleted`, not {other:?}"),
        }
        let (kinds, _) = catalogue(&backend).await;
        assert!(kinds.iter().all(|row| row.id != id), "{kinds:?}");
    }

    /// D11: a bundled kind is refused with the store's sentence (a seed would bring it back).
    #[tokio::test]
    async fn a_bundled_delete_answers_the_bundled_sentence() {
        let backend = demo();
        let postgres = kind(&backend, "postgres").await;

        let reply = serve(
            &backend,
            &StoreRequest::DeleteComponentKind { id: postgres.id },
        )
        .await
        .expect("served");

        assert_eq!(
            failed(reply, "delete_component_kind"),
            component_kind_is_bundled("postgres")
        );
        assert_eq!(kind(&backend, "postgres").await, postgres, "still there");
    }

    /// D9: setting the URL answers the kinds and the state re-read after the write.
    #[tokio::test]
    async fn setting_the_url_answers_the_reread_catalogue() {
        let backend = demo();
        let url = "https://example.invalid/catalogue/components.toml".to_owned();

        let reply = serve(
            &backend,
            &StoreRequest::SetComponentCatalogueUrl {
                url: Some(url.clone()),
            },
        )
        .await
        .expect("served");

        let StoreReply::ComponentKinds { kinds, state } = reply else {
            panic!("setting the URL answers `ComponentKinds`, not {reply:?}")
        };
        assert_eq!(state.expect("seeded").url, Some(url));
        assert_eq!(kinds, catalogue(&backend).await.0, "the kinds as they are");

        let cleared = serve(
            &backend,
            &StoreRequest::SetComponentCatalogueUrl { url: None },
        )
        .await
        .expect("served");
        let StoreReply::ComponentKinds { state, .. } = cleared else {
            panic!("clearing the URL answers `ComponentKinds`, not {cleared:?}")
        };
        assert_eq!(state.expect("seeded").url, None);
    }

    #[tokio::test]
    async fn a_refused_url_answers_the_stores_sentence_bare() {
        let backend = demo();
        let url = "ftp://example.invalid/components.toml";
        let expected = catalogue_url_refusal(url).expect("an ftp URL is refused");

        let reply = serve(
            &backend,
            &StoreRequest::SetComponentCatalogueUrl {
                url: Some(url.to_owned()),
            },
        )
        .await
        .expect("served");

        assert_eq!(failed(reply, "set_component_catalogue_url"), expected);
        assert_eq!(catalogue(&backend).await.1.expect("seeded").url, None);
    }

    /// R-STO-4: neither table is mirrored, so offline all five are refused before any read.
    #[tokio::test]
    async fn offline_every_request_is_unreachable() {
        let (_root, backend) = offline().await;
        let demo = demo();
        let postgres = kind(&demo, "postgres").await;
        for request in [
            StoreRequest::ComponentKinds,
            StoreRequest::AddComponentKind {
                new: Box::new(new_kind(&demo, "my-postgres").await),
            },
            StoreRequest::EditComponentKind {
                id: postgres.id,
                expected: postgres.updated_at,
                spec: Box::new(postgres.spec.clone()),
            },
            StoreRequest::DeleteComponentKind { id: postgres.id },
            StoreRequest::SetComponentCatalogueUrl { url: None },
        ] {
            match serve(&backend, &request).await {
                Err(StoreError::Unreachable(message)) => {
                    assert_eq!(message, DATABASE_UNREACHABLE, "{}", request.name());
                }
                other => panic!("{} offline is unreachable, not {other:?}", request.name()),
            }
        }
    }

    /// The update is the runtime's: one that reaches `serve` is a routing mistake, said by name.
    #[tokio::test]
    async fn the_update_is_not_served_here() {
        match serve(&demo(), &StoreRequest::UpdateComponentCatalogue).await {
            Err(StoreError::Backend(message)) => {
                assert!(message.contains(UPDATE_NAME), "{message}");
            }
            other => panic!("the update is refused, not {other:?}"),
        }
    }

    #[test]
    fn request_names_match_the_name_arms() {
        let id = ComponentKindId::new();
        let requests = [
            StoreRequest::ComponentKinds,
            StoreRequest::AddComponentKind {
                new: Box::new(NewComponentKind {
                    id,
                    slug: String::new(),
                    spec: htui_core::model::component_kind::bundled()
                        .kinds
                        .first()
                        .expect("the bundled file has kinds")
                        .1
                        .clone(),
                }),
            },
            StoreRequest::EditComponentKind {
                id,
                expected: chrono::Utc::now(),
                spec: Box::new(
                    htui_core::model::component_kind::bundled().kinds[0]
                        .1
                        .clone(),
                ),
            },
            StoreRequest::DeleteComponentKind { id },
            StoreRequest::SetComponentCatalogueUrl { url: None },
            StoreRequest::UpdateComponentCatalogue,
        ];
        assert_eq!(
            requests.iter().map(StoreRequest::name).collect::<Vec<_>>(),
            REQUEST_NAMES
        );
    }
}
