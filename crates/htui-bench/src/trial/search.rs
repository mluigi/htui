//! `BenchConceptSearch`: implements [`htui_mcp::search::ConceptSearch`] over a scratch
//! [`QdrantStore`] populated from a benchmark [`Corpus`] (MOD-162 M3).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::Context as _;
use htui_core::store::StoreError;
use htui_mcp::search::{
    ConceptAbout, ConceptAnswer, ConceptHit, ConceptQuery, ConceptSearch, ConceptType, OwnerKind,
};
use htui_store::embed::{DenseEmbedder, RtenEmbedder};
use htui_store::qdrant_settings::QdrantSettings;
use htui_store::vector::{
    Hit, HitAbout, Owner, PointType, QdrantStore, SearchQuery, VectorStore as _,
};
use qdrant_client::Qdrant;

use crate::corpus::Corpus;

/// Points per `VectorStore::upsert` call, matching [`crate::run`].
const UPSERT_CHUNK: usize = 64;

/// Point types an agent searches when `ConceptQuery::types` is empty (matching `htui`'s `McpSearch`).
const AGENT_TYPES: [PointType; 6] = [
    PointType::Item,
    PointType::Document,
    PointType::Requirement,
    PointType::Note,
    PointType::Transcript,
    PointType::Memory,
];

/// Object-safe wrapper so concrete [`QdrantStore`] instantiations whose `embed` future is `Send`
/// can back [`BenchConceptSearch`] without requiring `+ Send` on [`DenseEmbedder::embed`].
pub trait SearchBackend: Send + Sync {
    /// Runs a hybrid [`SearchQuery`].
    fn search_hits<'a>(
        &'a self,
        query: &'a SearchQuery,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<Hit>, StoreError>> + Send + 'a>>;
}

impl SearchBackend for QdrantStore<RtenEmbedder> {
    fn search_hits<'a>(
        &'a self,
        query: &'a SearchQuery,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<Hit>, StoreError>> + Send + 'a>> {
        Box::pin(self.search(query))
    }
}

#[cfg(test)]
impl SearchBackend for QdrantStore<htui_store::embed::HashEmbedder> {
    fn search_hits<'a>(
        &'a self,
        query: &'a SearchQuery,
    ) -> Pin<Box<dyn Future<Output = Result<Vec<Hit>, StoreError>> + Send + 'a>> {
        Box::pin(self.search(query))
    }
}

/// [`ConceptSearch`] adapter backed by a benchmark [`QdrantStore`].
#[derive(Clone)]
pub struct BenchConceptSearch {
    store: Arc<dyn SearchBackend>,
}

impl std::fmt::Debug for BenchConceptSearch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BenchConceptSearch").finish_non_exhaustive()
    }
}

impl BenchConceptSearch {
    /// Wraps `store` as an `htui_mcp::search::ConceptSearch`.
    #[must_use]
    pub fn new<S: SearchBackend + 'static>(store: Arc<S>) -> Self {
        Self { store }
    }
}

impl ConceptSearch for BenchConceptSearch {
    fn search(
        &self,
        query: ConceptQuery,
    ) -> Pin<Box<dyn Future<Output = Result<ConceptAnswer, String>> + Send + '_>> {
        let search_query = SearchQuery {
            text: query.text,
            projects: query.projects,
            types: if query.types.is_empty() {
                AGENT_TYPES.to_vec()
            } else {
                query.types.into_iter().map(point_type).collect()
            },
            statuses: query.statuses,
            resolutions: Vec::new(),
            limit: query.limit,
        };
        Box::pin(async move {
            let hits = self
                .store
                .search_hits(&search_query)
                .await
                .map_err(|err| err.to_string())?;
            Ok(ConceptAnswer {
                hits: hits.into_iter().filter_map(concept_hit).collect(),
                unavailable: Vec::new(),
            })
        })
    }

    fn offered(&self) -> bool {
        true
    }
}

const fn point_type(t: ConceptType) -> PointType {
    match t {
        ConceptType::Item => PointType::Item,
        ConceptType::Document => PointType::Document,
        ConceptType::Requirement => PointType::Requirement,
        ConceptType::Note => PointType::Note,
        ConceptType::Transcript => PointType::Transcript,
        ConceptType::Memory => PointType::Memory,
    }
}

const fn plain_owner(owner: Owner) -> Option<OwnerKind> {
    match owner {
        Owner::Item(_) => Some(OwnerKind::Item),
        Owner::Requirement(_) => Some(OwnerKind::Requirement),
        Owner::Document(_) => Some(OwnerKind::Project),
        Owner::Note(_) | Owner::Step(_) | Owner::Memory(_) => None,
    }
}

fn concept_hit(hit: Hit) -> Option<ConceptHit> {
    let (point_type, owner_kind, about) = match (hit.point_type, hit.owner, hit.about) {
        (PointType::Note, Owner::Note(_), Some(HitAbout::Note { by_step, .. })) => (
            ConceptType::Note,
            OwnerKind::Item,
            Some(ConceptAbout::Note { by_step }),
        ),
        (
            PointType::Transcript,
            Owner::Step(_),
            Some(HitAbout::Transcript {
                run,
                step,
                phase,
                seq,
                kind,
                role,
                ..
            }),
        ) => (
            ConceptType::Transcript,
            OwnerKind::Item,
            Some(ConceptAbout::Transcript {
                run,
                step,
                phase,
                seq,
                kind,
                role,
            }),
        ),
        (
            PointType::Memory,
            Owner::Memory(_),
            Some(HitAbout::Memory {
                kind,
                scope,
                source,
                trust,
                subject,
                body,
            }),
        ) => (
            ConceptType::Memory,
            OwnerKind::Project,
            Some(ConceptAbout::Memory {
                kind,
                scope,
                source,
                trust,
                subject,
                body,
            }),
        ),
        (PointType::Item, owner, None) => (ConceptType::Item, plain_owner(owner)?, None),
        (PointType::Document, owner, None) => (ConceptType::Document, plain_owner(owner)?, None),
        (PointType::Requirement, owner, None) => {
            (ConceptType::Requirement, plain_owner(owner)?, None)
        }
        _ => return None,
    };
    Some(ConceptHit {
        point_type,
        owner_kind,
        key: hit.key,
        document_kind: hit.document.map(|(_, kind)| kind),
        resolution: hit.resolution.map(|r| r.as_str().to_owned()),
        state: hit.state.map(|s| s.as_str().to_owned()),
        score: hit.score,
        snippet: hit.snippet,
        project_id: hit.project_id,
        about,
    })
}

/// Deletes any previous scratch collection named `collection` (must start with `htui_bench`),
/// creates a fresh Qdrant collection with `embedder`, and upserts every point in `corpus`.
///
/// # Errors
///
/// Fails if `collection` does not start with `htui_bench`, Qdrant is unreachable, or point upsert fails.
pub async fn index_trial_collection<E: DenseEmbedder>(
    qdrant: &QdrantSettings,
    collection: &str,
    embedder: E,
    corpus: &Corpus,
) -> anyhow::Result<Arc<QdrantStore<E>>> {
    if !collection.starts_with("htui_bench") {
        anyhow::bail!("trial collection {collection:?} must start with \"htui_bench\"");
    }
    let mut builder = Qdrant::from_url(qdrant.url.as_str()).skip_compatibility_check();
    if let Some(key) = &qdrant.api_key {
        builder = builder.api_key(key.as_str());
    }
    let raw = builder.build().context("building Qdrant client")?;
    if raw
        .collection_exists(collection)
        .await
        .with_context(|| format!("checking collection {collection}"))?
    {
        raw.delete_collection(collection)
            .await
            .with_context(|| format!("deleting previous collection {collection}"))?;
    }
    let store = QdrantStore::connect_to(qdrant, embedder, collection)
        .await
        .with_context(|| format!("creating collection {collection}"))?;
    let points = corpus.points();
    for chunk in points.chunks(UPSERT_CHUNK) {
        store
            .upsert(chunk.to_vec())
            .await
            .context("upserting trial corpus points")?;
    }
    Ok(Arc::new(store))
}
