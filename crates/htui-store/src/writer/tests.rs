//! Tests of `writer`.
#![cfg(test)]

use super::*;
use crate::Backend;
use crate::CacheStore;
use htui_core::fixtures::ids;
use htui_core::store::StoreError;

#[tokio::test]
async fn a_memory_writer_round_trips_a_chat_run() {
    let store = MemStore::demo();
    let backend = Backend::memory(store.clone());
    let writer = backend.writer().expect("a memory backend is writable");
    assert_eq!(writer.label(), "memory");

    let scope = Scope {
        workspace_id: ids::WORKSPACE_PLATFORM,
        project_ids: vec![ids::PROJECT_HTUI],
    };
    let before = store.active_runs(&scope).await.expect("count");

    let chat = ChatRunSpec::mint(
        ids::PROJECT_HTUI,
        ids::BOX,
        ids::USER,
        Some(ids::AGENT_CLAUDE),
        None,
    );
    writer.start_chat_run(&chat).await.expect("the rows mint");
    assert_eq!(
        store.active_runs(&scope).await.expect("count"),
        before + 1,
        "a live chat counts as an active run"
    );

    writer
        .finish_chat_run(
            chat.run_id,
            chat.step_id,
            RunStatus::Done,
            htui_core::fixtures::demo_at(0, 0),
        )
        .await
        .expect("the run closes");
    assert_eq!(
        store.active_runs(&scope).await.expect("count"),
        before,
        "a closed chat stops counting"
    );
}

#[tokio::test]
async fn an_offline_backend_hands_out_no_writer_and_no_user() {
    let root = tempfile::tempdir().expect("temp root");
    let cache = CacheStore::open(root.path(), "writer-test", 1)
        .await
        .expect("open a throwaway mirror");
    let backend = Backend::Offline {
        cache: cache.clone(),
        since: None,
    };
    assert!(
        backend.writer().is_none(),
        "since MOD-25 there is no offline write path at all: a chat off the server is \
             refused, not buffered"
    );
    assert!(
        !backend.is_writable(),
        "and the server is still unreachable: the re-dial ticker keys on this"
    );
    assert!(
        matches!(backend.this_user().await, Err(StoreError::NotFound { .. })),
        "and no author for a run row: this mirror has never synced one (MOD-2 D33)"
    );
    cache.close().await;
}

#[tokio::test]
async fn a_memory_backend_answers_the_fixture_user() {
    let backend = Backend::memory(MemStore::demo());
    assert_eq!(
        backend.this_user().await.expect("the fixture has a user"),
        ids::USER
    );

    let empty = Backend::memory(MemStore::new());
    assert!(
        matches!(empty.this_user().await, Err(StoreError::NotFound { .. })),
        "an empty store has no user to start a run as"
    );
}
