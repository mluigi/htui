//! `Settings > Secrets`, from the worker side out (MOD-10 milestone 4).
//!
//! The **worker half** (T2a, then T2b) drives `htui::store_worker::serve` directly: the keyring
//! read and the four keyring writes need no loop state, so `try_serve` answers them for the loop,
//! the harness and `--demo` alike (blueprint B.4). The provider check is the agent runtime's, so
//! its cases call `AgentRuntime::serve` over a fake source and wait on the reply channel.
//!
//! **Every case that can reach a keyring takes `common::mock_keyring()` (or
//! `mock_keyring_broken()`) as its first statement**: the guard installs a process-wide fake and
//! holds a lock while it lives, so the developer's OS store is never opened. The cases that take no
//! guard are the `Backend::Memory` ones, which prove that no keyring is read at all (D10), where a
//! guard would hide the bug they exist to catch, and the `Debug` and runtime cases, which reach no
//! keyring.
//!
//! The **section half** (T3) drives `SecretsSection` through `SectionBench`: keys in, `Action`s
//! and frames out, with no store behind it (`R-NF-3`). Its replies are built by hand, or served
//! by `serve` over a `MemStore` where the case is about a write's own answer.
#![cfg(feature = "testkit")]

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use htui::agent_worker::{AgentRuntime, Served};
use htui::app::{Action, Handled};
use htui::hierarchy::{self, HierarchySnapshot, ScopeWrite};
use htui::qdrant_settings_info::{QdrantSnapshot, QdrantState};
use htui::secrets_settings::{
    CHECK_SECRET_PROVIDER, CHECK_SECRET_SCOPE, DEMO_SESSION, IDENTITY_INCOMPLETE, IdentityEntry,
    IdentityState, NO_PROVIDER_TO_CHECK, NO_SOURCE_TO_CHECK, Redacted, SET_PROJECT_SECRET_SCOPE,
    SecretCheck, SecretsSnapshot, UrlState,
};
use htui::store_worker::{Origin, ReplyEnvelope, RequestEnvelope, StoreReply, StoreRequest, serve};
use htui::testkit::{Harness, SectionBench};
use htui::ui::tabs::settings::{HierarchySection, QdrantSection, SecretsSection, SettingsSection};
use htui_agent::registry::DriverFactory;
use htui_core::fixtures::ids;
use htui_core::model::{NewProject, Project, ProjectId, Scope};
use htui_core::secret::fake::{FakeSecretProvider, FakeSecretSource};
use htui_core::secret::{
    INFISICAL, MachineIdentity, ProviderHealth, ResolvedSecrets, SecretError, SecretFuture,
    SecretProvider, SecretScope, SecretSource, project_scope,
};
use htui_core::store::{MemStore, ReadStore, StoreError, WriteStore};
use htui_store::testkit as common;
use htui_store::{Backend, CacheStore, PgStore, secret};
use tokio::sync::mpsc;

/// A client secret: long and not pattern-shaped, so a leak is unmistakable.
const SECRET: &str = "zq7-client-secret-0123456789";
/// A client ID as typed.
const CLIENT_ID: &str = "cid-typed-1";
/// A Qdrant API key as typed.
const QDRANT_KEY: &str = "qk-typed-123";
/// A URL with a password in it, which normalisation refuses.
const URL_WITH_PASSWORD: &str = "https://user:hunter2@x.example";

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

/// A throwaway config root with an opened mirror under `fingerprint`.
async fn mirror(fingerprint: &str) -> (tempfile::TempDir, CacheStore) {
    let root = tempfile::tempdir().expect("a throwaway config root");
    let cache = CacheStore::open(root.path(), fingerprint, PgStore::schema_version())
        .await
        .expect("a fresh mirror");
    (root, cache)
}

/// An offline backend over a fresh mirror: anything but `Memory`, so the keyring is consulted.
async fn offline(fingerprint: &str) -> (tempfile::TempDir, Backend) {
    let (root, cache) = mirror(fingerprint).await;
    (
        root,
        Backend::Offline {
            cache,
            since: Some(Utc::now()),
        },
    )
}

fn demo() -> Backend {
    Backend::memory(MemStore::demo())
}

/// The snapshot a reply carries, or a panic naming what came instead.
fn snapshot_of(reply: StoreReply) -> SecretsSnapshot {
    match reply {
        StoreReply::Secrets(snapshot) => snapshot,
        other => panic!("expected a secrets snapshot, got {other:?}"),
    }
}

/// A keyring write's own answer, named `request` (R1 M-1), or a panic naming what came instead.
#[track_caller]
fn keyring_written_of(reply: StoreReply, request: &str) -> SecretsSnapshot {
    match reply {
        StoreReply::SecretsWritten {
            request: named,
            snapshot,
            ..
        } if named == request => snapshot,
        other => panic!("expected `{request}`'s own reply, got {other:?}"),
    }
}

/// `SecretsInfo` through `serve`.
async fn info(backend: &Backend) -> SecretsSnapshot {
    snapshot_of(serve(backend, &StoreRequest::SecretsInfo).await)
}

/// A `Failed` reply's `(request, message)`, or a panic.
fn failed_of(reply: StoreReply) -> (&'static str, String) {
    match reply {
        StoreReply::Failed { request, message } => (request, message),
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn identity_entry(client_id: &str, client_secret: &str) -> IdentityEntry {
    IdentityEntry::new(
        client_id.to_owned(),
        Redacted::new(client_secret.to_owned()),
    )
}

fn envelope(seq: u64, request: StoreRequest) -> RequestEnvelope {
    RequestEnvelope {
        seq,
        origin: Origin::App,
        request,
    }
}

/// A runtime holding `source`, its reply channel, and the answer to one `CheckSecretProvider`.
async fn check_through(source: Option<Arc<dyn SecretSource>>) -> (Served, Option<ReplyEnvelope>) {
    let mut runtime = AgentRuntime::new(DriverFactory::new());
    if let Some(source) = source {
        runtime = runtime.with_secret_source(source);
    }
    let (tx, mut rx) = mpsc::unbounded_channel();
    let served = runtime
        .serve(
            &demo(),
            &tx,
            &envelope(7, StoreRequest::CheckSecretProvider),
        )
        .await;
    let reply = match served {
        Served::Deferred => Some(
            tokio::time::timeout(Duration::from_secs(5), rx.recv())
                .await
                .expect("the check answers within five seconds")
                .expect("the runtime keeps the channel open"),
        ),
        _ => None,
    };
    runtime.finish_background(Duration::from_secs(5)).await;
    (served, reply)
}

/// The provider check's outcome out of a deferred reply at `seq` 7.
fn provider_outcome(reply: Option<ReplyEnvelope>) -> Result<ProviderHealth, SecretError> {
    let envelope = reply.expect("a deferred check answers through the channel");
    assert_eq!(envelope.seq, 7, "the answer goes to the request's address");
    match envelope.reply {
        StoreReply::SecretCheck(SecretCheck::Provider { outcome, .. }) => outcome,
        other => panic!("expected a provider check, got {other:?}"),
    }
}

/// A provider whose `health` is a refused login, like Infisical's 401.
#[derive(Debug)]
struct RefusingHealth;

impl SecretProvider for RefusingHealth {
    fn kind(&self) -> &'static str {
        INFISICAL
    }

    fn health(&self) -> SecretFuture<'_, ProviderHealth> {
        Box::pin(async { Err(SecretError::BadCredentials) })
    }

    fn list_keys<'a>(&'a self, _scope: &'a SecretScope) -> SecretFuture<'a, Vec<String>> {
        Box::pin(async { Err(SecretError::BadCredentials) })
    }

    fn resolve<'a>(&'a self, _scope: &'a SecretScope) -> SecretFuture<'a, ResolvedSecrets> {
        Box::pin(async { Err(SecretError::BadCredentials) })
    }
}

/// A Qdrant snapshot with the URL stored and no key.
fn qdrant_stored() -> QdrantSnapshot {
    QdrantSnapshot {
        url: htui::qdrant_settings_info::UrlRowState::Set {
            url: htui_core::qdrant::QdrantUrl::parse("https://qdrant.example:6334")
                .expect("a valid URL"),
            token: chrono::DateTime::<Utc>::UNIX_EPOCH,
        },
        url_override: None,
        key_state: QdrantState::NotStored,
        key_override: false,
        old_url: None,
    }
}

// ---------------------------------------------------------------------------------------------
// The section (T3): `SecretsSection` through `SectionBench` (D1, D3–D6, D8; A-1)
// ---------------------------------------------------------------------------------------------

/// The normalised URL the keyring rows show when one is stored.
const STORED_URL: &str = "https://infisical.example.com";

/// Row indices in cursor order: the four fixed rows, the workspace's own row (MOD-147 M3 D11),
/// then the projects.
const ROW_URL: usize = 1;
const ROW_IDENTITY: usize = 2;
const ROW_HEALTH: usize = 3;
const ROW_WORKSPACE: usize = 4;
const ROW_FIRST_PROJECT: usize = 5;

/// A keyring snapshot reply.
fn keyring(url: UrlState, identity: IdentityState) -> StoreReply {
    StoreReply::Secrets(SecretsSnapshot { url, identity })
}

/// Both rows stored.
fn configured() -> StoreReply {
    keyring(
        UrlState::Stored(STORED_URL.to_owned()),
        IdentityState::Stored,
    )
}

/// Neither row stored.
fn not_configured() -> StoreReply {
    keyring(UrlState::NotStored, IdentityState::NotStored)
}

/// `--demo`: no keyring consulted.
fn demo_keyring() -> StoreReply {
    keyring(UrlState::NotApplicable, IdentityState::NotApplicable)
}

/// A tree as the read answers it.
fn tree_reply(tree: &HierarchySnapshot) -> StoreReply {
    StoreReply::Hierarchy(Some(Box::new(tree.clone())))
}

/// A tree as the Secrets section's own read answers it (R1 L-3).
fn secrets_tree_reply(tree: &HierarchySnapshot) -> StoreReply {
    StoreReply::SecretsTree(Some(Box::new(tree.clone())))
}

/// `keyring_reply`'s rows as the keyring write `request`'s own answer (R1 M-1), the session's
/// first keyring write: generation 1 (R1 L-1).
#[track_caller]
fn keyring_landed(request: &'static str, keyring_reply: StoreReply) -> StoreReply {
    match keyring_reply {
        StoreReply::Secrets(snapshot) => StoreReply::SecretsWritten {
            request,
            generation: 1,
            mark_stored: true,
            snapshot,
        },
        other => panic!("expected a keyring snapshot, got {other:?}"),
    }
}

/// `tree` with `project` gone, as a re-read after a delete elsewhere answers it.
fn without(tree: &HierarchySnapshot, project: ProjectId) -> HierarchySnapshot {
    let mut tree = tree.clone();
    tree.projects.retain(|entry| entry.project.id != project);
    tree
}

/// A fixed check time, so the rows and snapshots are stable.
fn at(hour: u32, minute: u32, second: u32) -> chrono::DateTime<Utc> {
    use chrono::TimeZone;
    Utc.with_ymd_and_hms(2026, 10, 7, hour, minute, second)
        .single()
        .expect("a valid instant")
}

/// The `Action::Store`s the section emitted since the last drain.
fn requests(bench: &SectionBench) -> Vec<StoreRequest> {
    bench
        .drained()
        .into_iter()
        .filter_map(|action| match action {
            Action::Store(request) => Some(request),
            _ => None,
        })
        .collect()
}

/// Types `text` one key at a time.
fn type_text(bench: &SectionBench, section: &mut SecretsSection, text: &str) {
    for c in text.chars() {
        let chord = if c == ' ' {
            "space".to_owned()
        } else {
            c.to_string()
        };
        bench.key(section, &chord);
    }
}

/// Moves the cursor to `row` from the top.
fn go_to(bench: &SectionBench, section: &mut SecretsSection, row: usize) {
    for _ in 0..8 {
        bench.key(section, "k");
    }
    for _ in 0..row {
        bench.key(section, "j");
    }
}

/// A section over `keyring_reply` and `store`'s `Graphics` tree, with nothing left to drain.
async fn loaded_over(
    store: &MemStore,
    keyring_reply: StoreReply,
) -> (SectionBench, SecretsSection, HierarchySnapshot) {
    let bench = SectionBench::new().await;
    let mut section = SecretsSection::new();
    let tree = graphics(store).await;
    bench.reply(&mut section, &keyring_reply);
    bench.reply(&mut section, &tree_reply(&tree));
    let _ = bench.drained();
    (bench, section, tree)
}

/// [`loaded_over`] the plain demo store.
async fn loaded(keyring_reply: StoreReply) -> (SectionBench, SecretsSection, HierarchySnapshot) {
    loaded_over(&MemStore::demo(), keyring_reply).await
}

/// The rendered section at 100 columns.
fn frame(bench: &SectionBench, section: &SecretsSection) -> String {
    bench.render_section(section, 100)
}

/// `tree` with `Vulkan`'s row replaced by the store's current one.
async fn refreshed(store: &MemStore) -> HierarchySnapshot {
    graphics(store).await
}

/// A scope write's own reply.
fn scope_written(project: ProjectId, tree: &HierarchySnapshot, outcome: ScopeWrite) -> StoreReply {
    StoreReply::SecretScopeWritten {
        project,
        tree: Box::new(tree.clone()),
        outcome,
    }
}

/// The scope-form request out of a drain, or a panic.
#[track_caller]
fn the_scope_write(
    requests: &[StoreRequest],
) -> (ProjectId, chrono::DateTime<Utc>, Option<SecretScope>) {
    match requests {
        [
            StoreRequest::SetProjectSecretScope {
                id,
                expected,
                scope,
            },
        ] => (*id, *expected, scope.clone()),
        other => panic!("exactly one scope write, got {other:?}"),
    }
}

/// A scope as the section would build it.
fn a_scope() -> SecretScope {
    SecretScope::new("p-graphics", "dev", "/app").expect("a valid scope")
}

/// The demo tree of `Graphics`, read from the store as the section's token would be.
async fn graphics(store: &MemStore) -> HierarchySnapshot {
    hierarchy::snapshot(store, ids::WORKSPACE_GRAPHICS, None)
        .await
        .expect("the store answers")
        .expect("the demo has `Graphics`")
}

/// `project`'s row inside `tree`, or a panic.
#[track_caller]
fn row_in(tree: &HierarchySnapshot, project: ProjectId) -> Project {
    tree.projects
        .iter()
        .find(|entry| entry.project.id == project)
        .map(|entry| entry.project.clone())
        .expect("the project is in the tree")
}

/// The project row as the store holds it now.
async fn stored(store: &MemStore, project: ProjectId) -> Project {
    store
        .project(project)
        .await
        .expect("the store answers")
        .expect("the project is there")
}

/// The demo store with `Vulkan` on Infisical at [`a_scope`].
fn scoped_store() -> MemStore {
    let store = MemStore::demo();
    store.set_project_secret_columns(
        ids::PROJECT_VULKAN,
        Some(INFISICAL),
        Some(&a_scope().to_column()),
    );
    store
}

// ---------------------------------------------------------------------------------------------
// MOD-67 M3: keys through the context stacks
// ---------------------------------------------------------------------------------------------

/// [`loaded`] with a bench handing the section the keys `file` loads to.
async fn loaded_with_keys(file: &str, keyring_reply: StoreReply) -> (SectionBench, SecretsSection) {
    let keys = htui::keys::load_str(file).expect("the key file loads");
    let bench = SectionBench::new().await.with_keys(keys);
    let mut section = SecretsSection::new();
    let tree = graphics(&MemStore::demo()).await;
    bench.reply(&mut section, &keyring_reply);
    bench.reply(&mut section, &tree_reply(&tree));
    let _ = bench.drained();
    (bench, section)
}

/// The frame as one line, so a sentence is found wherever it wrapped.
fn flat(frame: &str) -> String {
    frame.split_whitespace().collect::<Vec<_>>().join(" ")
}

mod adoption;
mod checks;
mod chords;
mod form_keys;
mod keyring_seam;
mod reads;
mod render;
mod scope_form;
mod scope_seam;
mod workspace_row;
