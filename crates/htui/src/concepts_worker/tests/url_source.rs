//! The `url_source` topic of `tests`.
#![cfg(test)]

use super::*;

/// MOD-158 D6: no store published (offline, `--demo`, before a connect) and no override.
#[tokio::test]
async fn no_published_store_reads_as_postgres_not_connected() {
    let source = source(None, None, no_key);
    let why = source
        .url()
        .await
        .expect_err("nothing to read the row through");
    assert!(matches!(why, Unresolved::Offline), "{why:?}");
    assert_eq!(why.sentence(), URL_OFFLINE);
    let why = source.settings().await.expect_err("no URL, no settings");
    assert_eq!(why.sentence(), URL_OFFLINE);

    source.publish(Some(Arc::new(MemStore::new())));
    source.publish(None);
    assert!(
        matches!(source.url().await, Err(Unresolved::Offline)),
        "a withdrawn store is offline again"
    );
}

/// MOD-158 D3: `HTUI_QDRANT_URL` needs no store, and wins over the row when there is one.
#[tokio::test]
async fn the_env_url_wins_and_needs_no_store() {
    let source = source(Some(" http://env:6334 "), None, no_key);
    assert_eq!(
        source.url().await.expect("the override"),
        url("http://env:6334")
    );
    let store = MemStore::new();
    set_row(&store, "http://row:6334").await;
    source.publish(Some(Arc::new(store)));
    let settings = source.settings().await.expect("the override");
    assert_eq!(settings.url, url("http://env:6334"));
    assert!(settings.api_key.is_none());
}

/// MOD-158 D3: an override that is not a Qdrant URL is an error naming the variable, never a
/// fall-through to the row, and never echoes the value (it may hold a password).
#[tokio::test]
async fn an_invalid_env_url_is_an_error_never_a_fallback() {
    let source = source(Some("http://user:SENTINEL@env:6334"), None, no_key);
    let store = MemStore::new();
    set_row(&store, "http://row:6334").await;
    source.publish(Some(Arc::new(store)));
    let why = source.url().await.expect_err("an invalid override");
    let Unresolved::Unusable(sentence) = &why else {
        panic!("{why:?}")
    };
    assert!(
        sentence.starts_with("HTUI_QDRANT_URL is not a usable Qdrant URL: "),
        "{sentence}"
    );
    assert!(!sentence.contains("SENTINEL"), "{sentence}");
    assert!(!sentence.contains("row"), "{sentence}");
    assert!(source.settings().await.is_err());
}

/// MOD-158 D3: `Debug` prints the override only once it parses; a refused one may hold a
/// password and is never echoed, and the key never is.
#[test]
fn the_debug_never_prints_an_unusable_override() {
    let shown = format!(
        "{:?}",
        source(
            Some("http://user:SENTINEL@env:6334"),
            Some("KEY-SENTINEL"),
            no_key
        )
    );
    assert!(!shown.contains("SENTINEL"), "{shown}");
    assert!(shown.contains("<not a usable URL>"), "{shown}");
    let shown = format!("{:?}", source(Some(" http://env:6334 "), None, no_key));
    assert!(shown.contains("http://env:6334"), "{shown}");
    let shown = format!("{:?}", source(None, None, no_key));
    assert!(!shown.contains("usable"), "{shown}");
}

/// MOD-158 D6: the row is read per call, so one set between two reads is read by the second.
#[tokio::test]
async fn a_row_set_between_two_reads_is_read_by_the_second() {
    let source = source(None, None, no_key);
    let store = MemStore::new();
    source.publish(Some(Arc::new(store.clone())));
    let why = source.url().await.expect_err("no row yet");
    assert!(matches!(why, Unresolved::NoUrl), "{why:?}");
    assert_eq!(why.sentence(), concepts::NO_QDRANT_URL);

    set_row(&store, "http://first:6334").await;
    assert_eq!(
        source.url().await.expect("the row"),
        url("http://first:6334")
    );
    set_row(&store, "http://second:6334").await;
    let settings = source.settings().await.expect("the row");
    assert_eq!(settings.url, url("http://second:6334"));
}

/// MOD-158 D1, P-3: a malformed row is an error naming the key, never "no URL".
#[tokio::test]
async fn a_malformed_row_is_an_error_naming_the_key_not_no_url() {
    let source = source(None, None, no_key);
    let store = MemStore::new();
    store.set_app_setting(htui_core::qdrant::QDRANT_URL_KEY, serde_json::json!(42));
    source.publish(Some(Arc::new(store)));
    let why = source.url().await.expect_err("a malformed row");
    let Unresolved::Unusable(sentence) = &why else {
        panic!("{why:?}")
    };
    assert!(sentence.contains("`qdrant_url`"), "{sentence}");
    assert!(sentence.contains("htui --set-qdrant-url"), "{sentence}");
}

/// A row that cannot be read is said as such, not as "no URL".
#[tokio::test]
async fn an_unreadable_row_is_a_read_error() {
    struct Broken;
    impl UrlRow for Broken {
        fn qdrant_url(&self) -> BoxFuture<'_, Result<Option<StoredQdrantUrl>, StoreError>> {
            Box::pin(async { Err(StoreError::Unreachable("refused".into())) })
        }
    }
    let source = source(None, None, no_key);
    source.publish(Some(Arc::new(Broken)));
    let why = source.url().await.expect_err("an unreadable row");
    assert!(matches!(why, Unresolved::Read(_)), "{why:?}");
    assert!(why.sentence().contains("could not be read"), "{why}");
}

/// MOD-158 D4: `HTUI_QDRANT_API_KEY` wins over the keyring; without it the keyring's key is
/// read, and a keyring that fails is an error for an interactive process.
#[tokio::test]
async fn the_env_key_wins_over_the_keyring() {
    fn ring() -> htui_core::store::Result<Option<String>> {
        Ok(Some("ring-key".to_owned()))
    }
    fn broken() -> htui_core::store::Result<Option<String>> {
        Err(StoreError::Backend("no Secret Service".into()))
    }
    let key = |settings: &QdrantSettings| settings.api_key.as_deref().cloned();

    let env = source(Some("http://env:6334"), Some("env-key"), ring);
    let settings = env.settings().await.expect("settings");
    assert_eq!(key(&settings).as_deref(), Some("env-key"));
    let env = source(Some("http://env:6334"), Some("env-key"), broken);
    assert!(env.settings().await.is_ok(), "the keyring is not read");

    let keyring = source(Some("http://env:6334"), None, ring);
    let settings = keyring.settings().await.expect("settings");
    assert_eq!(key(&settings).as_deref(), Some("ring-key"));
    let broken = source(Some("http://env:6334"), None, broken);
    let why = broken.settings().await.expect_err("an unreadable keyring");
    assert!(matches!(why, Unresolved::Key(_)), "{why:?}");
    assert!(
        source(None, None, ring).settings().await.is_err(),
        "no URL: the key alone is nothing"
    );
}

/// MOD-158 D4: `htui worker`'s source: its stdin line, and nothing after it, when given.
#[tokio::test]
async fn a_headless_key_line_is_the_key() {
    fn ring() -> htui_core::store::Result<Option<String>> {
        Ok(Some("ring-key".to_owned()))
    }
    let source = source(Some("http://env:6334"), None, ring);
    source.set_key_source(KeySource::Headless {
        stdin: Some(Zeroizing::new("line-key".to_owned())),
        credentials_dir: None,
    });
    let settings = source.settings().await.expect("settings");
    assert_eq!(
        settings.api_key.as_deref().map(String::as_str),
        Some("line-key")
    );
    let shown = format!("{source:?}");
    assert!(!shown.contains("line-key"), "{shown}");
}
