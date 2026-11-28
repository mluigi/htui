//! Tests of `concepts_worker`.
#![cfg(test)]

use super::*;
use crate::concepts::{self, DECISION_RESOLUTIONS};
use crate::store_worker;
use crate::ui::overlay::OverlayId;
use htui_core::fixtures::ids;
use htui_core::model::LeaseTake;
use htui_core::model::document::GOALS_KIND;
use htui_core::model::{DocumentId, NewOwnerDocument, OwnerDocument};
use htui_core::store::{MemStore, ReadStore as _, WriteStore as _};
use htui_store::vector::{Owner, PointType};
use std::sync::atomic::{AtomicUsize, Ordering};

/// The demo store and its `platform` workspace, the one FEAT-1 is in.
async fn platform() -> (Backend, Scope) {
    let backend = Backend::memory(MemStore::demo());
    let StoreReply::Workspaces(workspaces) =
        store_worker::serve(&backend, &StoreRequest::Workspaces).await
    else {
        panic!("workspaces answered with the wrong variant")
    };
    let platform = workspaces
        .iter()
        .find(|w| w.slug == "platform")
        .expect("the demo fixture holds the `platform` workspace");
    let scope = Scope::from_workspace(platform);
    (backend, scope)
}

/// FEAT-1's title: words the seeded fake is sure to match.
async fn feat_1_title(backend: &Backend) -> String {
    backend
        .item(ids::HTUI_FEAT_1)
        .await
        .expect("the memory store never fails")
        .expect("FEAT-1 is in the fixture")
        .title
}

fn envelope(seq: u64, request: StoreRequest) -> RequestEnvelope {
    RequestEnvelope {
        seq,
        origin: PROBE,
        request,
    }
}

/// Serves one request, awaits the runtime's tasks and drains every reply: a direct answer
/// first, addressed as the task's would be.
async fn serve_one(
    runtime: &mut ConceptsRuntime,
    backend: &Backend,
    envelope: &RequestEnvelope,
) -> Vec<ReplyEnvelope> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let mut out = Vec::new();
    if let ConceptsServed::Reply(reply) = runtime.serve(backend, &tx, envelope) {
        out.push(ReplyEnvelope {
            seq: envelope.seq,
            origin: envelope.origin.clone(),
            reply,
        });
    }
    assert_eq!(runtime.settle(Duration::from_secs(10)).await, 0);
    while let Ok(reply) = rx.try_recv() {
        out.push(reply);
    }
    out
}

fn hits(reply: &StoreReply) -> (&SearchQuery, &Result<Vec<Hit>, String>) {
    match concepts_reply(reply) {
        ConceptsReply::Hits { query, outcome, .. } => (query, outcome),
        other @ ConceptsReply::Indexed(_) => panic!("expected hits, got {other:?}"),
    }
}

fn outcome(reply: &StoreReply) -> &Result<IndexOutcome, String> {
    match concepts_reply(reply) {
        ConceptsReply::Indexed(outcome) => outcome,
        other @ ConceptsReply::Hits { .. } => panic!("expected an index report, got {other:?}"),
    }
}

/// An index run's report, or why it stopped; a lease held elsewhere is a panic.
fn indexed(reply: &StoreReply) -> Result<SyncReport, String> {
    match outcome(reply) {
        Ok(IndexOutcome::Synced(report)) => Ok(*report),
        Ok(IndexOutcome::HeldBy(lease)) => panic!("expected a sync, held by {lease:?}"),
        Ok(IndexOutcome::Requested(lease)) => panic!("expected a sync, asked {lease:?}"),
        Err(message) => Err(message.clone()),
    }
}

/// A point of `project`'s item `key`, saying `words`.
fn point(project: htui_core::model::ProjectId, key: &str, words: &str) -> vector::ConceptPoint {
    vector::ConceptPoint {
        subject: vector::Subject::Item {
            id: htui_core::model::ItemId::new(),
            kind_id: htui_core::model::ItemKindId::new(),
            status: htui_core::model::Status::Open,
            resolution: None,
        },
        key: key.to_owned(),
        project_id: project,
        updated_at: chrono::Utc::now(),
        document: None,
        text: format!("{key} {words}"),
    }
}

/// A source over `env_url` and `env_key`, its keyring answering `keyring`, nothing published.
fn source(env_url: Option<&str>, env_key: Option<&str>, keyring: KeyringRead) -> QdrantSource {
    QdrantSource::new(
        QdrantEnv::new(env_url.map(str::to_owned), env_key.map(str::to_owned)),
        KeySource::Interactive,
    )
    .with_keyring(keyring)
}

/// A keyring holding no key.
fn no_key() -> htui_core::store::Result<Option<String>> {
    Ok(None)
}

/// An index that records what is published to it, and counts the URL changes it is told.
#[derive(Default)]
struct Recording(Mutex<Vec<bool>>, AtomicUsize);

const PROBE: Origin = Origin::Overlay(OverlayId("probe"));

fn concepts_reply(reply: &StoreReply) -> &ConceptsReply {
    match reply {
        StoreReply::Concepts(concepts) => concepts,
        other => panic!("expected a concepts reply, got {other:?}"),
    }
}

fn settings(url: &str, key: Option<&str>) -> QdrantSettings {
    QdrantSettings::new(
        QdrantUrl::parse(url).expect("a valid URL"),
        key.map(str::to_owned),
    )
}

/// Sets the row of `store` to `text`, over whatever it holds.
async fn set_row(store: &MemStore, text: &str) {
    let token = store
        .qdrant_url()
        .await
        .expect("the memory store never fails")
        .map(|row| row.token);
    let outcome = store
        .set_qdrant_url(&url(text), token)
        .await
        .expect("the memory store never fails");
    assert!(
        matches!(outcome, htui_core::store::CasOutcome::Applied(_)),
        "{outcome:?}"
    );
}

/// A loader that counts its calls and never finishes: a test that sees a load fails its count.
fn counting(
    loads: &Arc<AtomicUsize>,
) -> impl Fn() -> BoxFuture<'static, Result<RtenEmbedder, String>> + Send + Sync + 'static {
    let loads = Arc::clone(loads);
    move || {
        loads.fetch_add(1, Ordering::SeqCst);
        Box::pin(std::future::pending())
    }
}

/// A query over one project, so the runtime would not answer it empty itself.
fn any_query() -> SearchQuery {
    concepts::query(
        "anything",
        vec![htui_core::model::ProjectId::new()],
        false,
        10,
    )
}

/// Whether the index caches no connection.
fn nothing_cached(index: &QdrantIndex) -> bool {
    index
        .connections
        .slots
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .is_empty()
}

fn url(text: &str) -> QdrantUrl {
    QdrantUrl::parse(text).expect("a valid URL")
}

// MOD-159 M1 T4 (plan D9, D12): per-collection searches and the `Ctrl+R` lease.

/// A hit of `project` with `snippet` and `score`, owned by a fresh item.
fn hit(project_key: &str, snippet: &str, score: f32) -> Hit {
    Hit {
        point_type: PointType::Item,
        owner: Owner::Item(htui_core::model::ItemId::new()),
        project_id: htui_core::model::ProjectId::default(),
        key: project_key.to_owned(),
        document: None,
        resolution: None,
        state: None,
        score,
        snippet: snippet.to_owned(),
        about: None,
    }
}

mod connections;
mod merge;
mod offers;
mod publish;
mod qdrant;
mod search;
mod sync;
mod url_source;
