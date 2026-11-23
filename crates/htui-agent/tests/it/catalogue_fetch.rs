//! MOD-117 M1 T3: the published catalogue file, the registry tag reads and the update that
//! applies both (plan D7, D9, D12), against a loopback responder. Every case runs offline: each
//! registry API host a case could reach is mapped to the responder through
//! `InstallConfig::registry_hosts`.
//!
//! The responder is `tool_support.rs`'s, copied rather than shared (as that file's is
//! `install.rs`'s), and extended for the OCI flow: it records each request's headers, keys a
//! route by its full target (path and query, so each `next` page is its own route) before its
//! path, and answers a guarded route `401` with a challenge unless the request carries the
//! route's bearer token.
#![expect(
    clippy::disallowed_methods,
    reason = "test fakes run under no TUI panic hook"
)]

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use htui_agent::install::component_catalogue::{
    published_catalogue, registry_tags, update_component_catalogue,
};
use htui_agent::install::{InstallConfig, Installer};
use htui_core::model::component_kind::bundled;
use htui_core::model::ids::ComponentKindId;
use htui_core::model::{
    CatalogueSource, CatalogueSourceUsed, ImageRef, NewComponentKind, PUBLISHED_CATALOGUE_URL,
};
use htui_core::store::{CasOutcome, ComponentKindStore, MemStore};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

// ---------------------------------------------------------------------------------------------
// The fixture server
// ---------------------------------------------------------------------------------------------

/// One scripted answer.
#[derive(Debug, Clone, Default)]
struct Route {
    /// The status line's code.
    status: u16,
    /// Extra response headers.
    headers: Vec<(String, String)>,
    /// The body.
    body: Vec<u8>,
    /// `(token, challenge)`: without `authorization: Bearer <token>` the route answers `401`
    /// with `www-authenticate: <challenge>` instead.
    bearer: Option<(String, String)>,
    /// Holds the connection open and never answers.
    silent: bool,
}

impl Route {
    /// `200` with `body`.
    fn ok(body: impl Into<Vec<u8>>) -> Self {
        Self {
            status: 200,
            body: body.into(),
            ..Self::default()
        }
    }

    /// `200` with `value` as JSON.
    fn json(value: &serde_json::Value) -> Self {
        Self::ok(serde_json::to_vec(value).expect("a JSON value serialises"))
    }

    /// A bare status.
    fn status(status: u16) -> Self {
        Self {
            status,
            ..Self::default()
        }
    }

    /// A route that reads the request and never answers.
    fn silent() -> Self {
        Self {
            silent: true,
            ..Self::default()
        }
    }

    /// This route with one more response header.
    fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.to_owned(), value.to_owned()));
        self
    }

    /// This route behind a bearer token.
    fn guarded(mut self, token: &str, challenge: &str) -> Self {
        self.bearer = Some((token.to_owned(), challenge.to_owned()));
        self
    }
}

/// One request the responder saw.
#[derive(Debug, Clone)]
struct Seen {
    /// The request target, path and query.
    target: String,
    /// Its headers, names lowercased.
    headers: Vec<(String, String)>,
}

impl Seen {
    /// The first value of header `name` (lowercase).
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(each, _)| each == name)
            .map(|(_, value)| value.as_str())
    }
}

/// A loopback HTTP/1.1 responder with a scripted route table and a request recorder.
#[derive(Debug, Clone)]
struct Fixture {
    addr: SocketAddr,
    log: Arc<Mutex<Vec<Seen>>>,
    routes: Arc<Mutex<HashMap<String, Route>>>,
}

impl Fixture {
    /// Binds an ephemeral port and starts accepting.
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("an ephemeral loopback port");
        let addr = listener.local_addr().expect("the bound address");
        let fixture = Self {
            addr,
            log: Arc::new(Mutex::new(Vec::new())),
            routes: Arc::new(Mutex::new(HashMap::new())),
        };
        let serving = fixture.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let serving = serving.clone();
                tokio::spawn(async move { serving.answer(stream).await });
            }
        });
        fixture
    }

    /// An address nothing listens on: bound, read, and immediately dropped.
    async fn refused() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("an ephemeral loopback port");
        listener.local_addr().expect("the bound address")
    }

    /// `http://127.0.0.1:<port>`.
    fn base(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// The absolute URL of one target on this server.
    fn url(&self, target: &str) -> String {
        format!("http://{}{target}", self.addr)
    }

    /// Scripts one target: a full `path?query`, or a path that answers any query.
    fn route(&self, target: &str, route: Route) {
        self.routes
            .lock()
            .expect("the route table")
            .insert(target.to_owned(), route);
    }

    /// Every request seen, in order.
    fn seen(&self) -> Vec<Seen> {
        self.log.lock().expect("the recorder").clone()
    }

    /// Every request target seen, in order.
    fn targets(&self) -> Vec<String> {
        self.seen().into_iter().map(|seen| seen.target).collect()
    }

    /// Reads one request, records it, and writes the scripted answer.
    async fn answer(self, mut stream: TcpStream) {
        let Some(head) = read_head(&mut stream).await else {
            return;
        };
        let mut lines = head.lines();
        let Some(request_line) = lines.next() else {
            return;
        };
        let target = request_line
            .split_whitespace()
            .nth(1)
            .unwrap_or_default()
            .to_owned();
        let headers: Vec<(String, String)> = lines
            .filter_map(|line| line.split_once(':'))
            .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
            .collect();
        let seen = Seen {
            target: target.clone(),
            headers,
        };
        let path = target.split('?').next().unwrap_or(&target).to_owned();

        // The guard is dropped before the first `.await` below: no lock across a suspension.
        let route = {
            let routes = self.routes.lock().expect("the route table");
            routes.get(&target).or_else(|| routes.get(&path)).cloned()
        };
        let authorization = seen.header("authorization").map(str::to_owned);
        self.log.lock().expect("the recorder").push(seen);
        let Some(mut route) = route else {
            let _ = stream.write_all(NOT_FOUND).await;
            return;
        };
        if route.silent {
            let _open = stream;
            std::future::pending::<()>().await;
            return;
        }
        if let Some((token, challenge)) = route.bearer.take()
            && authorization.as_deref() != Some(format!("Bearer {token}").as_str())
        {
            route = Route::status(401).header("www-authenticate", &challenge);
        }

        let mut response = format!("HTTP/1.1 {} {}\r\n", route.status, reason(route.status));
        response.push_str("connection: close\r\n");
        for (name, value) in &route.headers {
            response.push_str(&format!("{name}: {value}\r\n"));
        }
        response.push_str(&format!("content-length: {}\r\n\r\n", route.body.len()));
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.write_all(&route.body).await;
        let _ = stream.flush().await;
    }
}

/// What an unscripted target answers.
const NOT_FOUND: &[u8] =
    b"HTTP/1.1 404 Not Found\r\nconnection: close\r\ncontent-length: 0\r\n\r\n";

/// The reason phrase for the statuses this responder sends.
fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        401 => "Unauthorized",
        404 => "Not Found",
        _ => "Internal Server Error",
    }
}

/// Reads bytes until the blank line that ends the request head.
async fn read_head(stream: &mut TcpStream) -> Option<String> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    loop {
        if stream.read(&mut byte).await.ok()? == 0 {
            return None;
        }
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") {
            return String::from_utf8(head).ok();
        }
        if head.len() > 16 * 1024 {
            return None;
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------------------------

/// The registry host the update cases' own kinds live on.
const TEST_REGISTRY: &str = "registry.test";

/// An installer whose every listed API host answers at `base`.
fn installer_for(hosts: &[&str], base: &str) -> Installer {
    let registry_hosts: BTreeMap<String, String> = hosts
        .iter()
        .map(|host| ((*host).to_owned(), base.to_owned()))
        .collect();
    Installer::new(InstallConfig {
        registry_hosts,
        ..InstallConfig::default()
    })
    .expect("the installer builds")
}

/// An installer that sends every API host of the bundled catalogue, and [`TEST_REGISTRY`], to
/// `base`, so no update case leaves the loopback.
fn offline_installer(base: &str) -> Installer {
    offline_installer_with(base, InstallConfig::default())
}

/// [`offline_installer`] over `config`'s other fields.
fn offline_installer_with(base: &str, config: InstallConfig) -> Installer {
    let mut hosts: Vec<String> = bundled()
        .kinds
        .iter()
        .flat_map(|(_, spec)| spec.containers.iter())
        .map(|container| {
            ImageRef::parse(&container.image)
                .expect("a bundled image parses")
                .api_host
        })
        .collect();
    hosts.push(TEST_REGISTRY.to_owned());
    let registry_hosts = hosts
        .into_iter()
        .map(|host| (host, base.to_owned()))
        .collect();
    Installer::new(InstallConfig {
        registry_hosts,
        ..config
    })
    .expect("the installer builds")
}

/// The bundled file at `revision`, with postgres's image moved to `image`.
fn published_with_postgres_image(revision: u32, image: &str) -> String {
    let from = "image = \"postgres\"\n";
    let text = published_text(revision, "");
    assert_eq!(text.matches(from).count(), 1, "the bundled postgres image");
    text.replacen(from, &format!("image = \"{image}\"\n"), 1)
}

/// The tag list route of `repository`.
fn tags_target(repository: &str) -> String {
    format!("/v2/{repository}/tags/list?n=1000")
}

/// A tag list body.
fn tag_list(repository: &str, tags: &[&str]) -> Route {
    Route::json(&serde_json::json!({ "name": repository, "tags": tags }))
}

/// The bundled file's text.
const BUNDLED_TEXT: &str = include_str!("../../../../catalogue/components.toml");

/// The bundled file at `revision`, with `extra` appended.
fn published_text(revision: u32, extra: &str) -> String {
    let from = format!("\nrevision = {}\n", bundled().revision);
    assert!(
        BUNDLED_TEXT.contains(&from),
        "the bundled file states its revision"
    );
    let text = BUNDLED_TEXT.replacen(&from, &format!("\nrevision = {revision}\n"), 1);
    format!("{text}\n{extra}")
}

/// One single-container kind on [`TEST_REGISTRY`], with a tag pattern.
fn test_kind(slug: &str, repository: &str) -> String {
    format!(
        r#"
[[kind]]
slug = "{slug}"
type = "database"
name = "Test {slug}"
versions = ["1"]
default_version = "1"
tag_pattern = '^\d+$'
max_versions = 2

[[kind.container]]
key = "main"
label = "Test"
image = "{TEST_REGISTRY}/{repository}"
port = [{{ name = "db", container = 7000, host = 7000 }}]
"#
    )
}

/// A demo store whose published URL is `url`.
async fn store_with_url(url: &str) -> MemStore {
    let store = MemStore::demo();
    store
        .set_component_catalogue_url(Some(url.to_owned()))
        .await
        .expect("the demo store is seeded, so the URL is set");
    store
}

// ---------------------------------------------------------------------------------------------
// Registry tags
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn anonymous_tags_list_answers_at_once() {
    let fixture = Fixture::start().await;
    fixture.route(
        &tags_target("azure-storage/azurite"),
        tag_list("azure-storage/azurite", &["3.30.0", "latest", "3.31.0"]),
    );
    let installer = installer_for(&["mcr.microsoft.com"], &fixture.base());
    let image = ImageRef::parse("mcr.microsoft.com/azure-storage/azurite").expect("an image");

    let tags = registry_tags(&installer, &image)
        .await
        .expect("the tags read");

    assert_eq!(
        tags,
        ["3.30.0", "latest", "3.31.0"],
        "server order, unfiltered"
    );
    let seen = fixture.seen();
    assert_eq!(seen.len(), 1, "one request: {:?}", fixture.targets());
    assert_eq!(seen[0].header("authorization"), None);
}

#[tokio::test]
async fn a_401_gets_a_token_and_one_retry() {
    let fixture = Fixture::start().await;
    let challenge = format!(
        r#"Bearer realm="{}",service="registry.docker.io",scope="repository:library/postgres:pull""#,
        fixture.url("/token")
    );
    fixture.route(
        &tags_target("library/postgres"),
        tag_list("library/postgres", &["17", "18"]).guarded("tok-1", &challenge),
    );
    fixture.route(
        "/token",
        Route::json(&serde_json::json!({ "token": "tok-1" })),
    );
    let installer = installer_for(&["registry-1.docker.io"], &fixture.base());
    let image = ImageRef::parse("postgres").expect("an image");

    let tags = registry_tags(&installer, &image)
        .await
        .expect("the tags read");

    assert_eq!(tags, ["17", "18"]);
    let seen = fixture.seen();
    assert_eq!(seen.len(), 3, "list, token, list: {:?}", fixture.targets());
    assert_eq!(seen[0].target, tags_target("library/postgres"));
    assert_eq!(seen[0].header("authorization"), None);
    assert!(seen[1].target.starts_with("/token?"), "{}", seen[1].target);
    assert!(
        seen[1].target.contains("service=registry.docker.io"),
        "{}",
        seen[1].target
    );
    assert!(
        seen[1]
            .target
            .contains("scope=repository%3Alibrary%2Fpostgres%3Apull"),
        "{}",
        seen[1].target
    );
    assert_eq!(
        seen[1].header("authorization"),
        None,
        "the token request carries nothing the anonymous one did not"
    );
    assert_eq!(seen[2].header("authorization"), Some("Bearer tok-1"));
}

#[tokio::test]
async fn a_second_401_is_not_retried() {
    let fixture = Fixture::start().await;
    let challenge = format!(r#"Bearer realm="{}""#, fixture.url("/token"));
    fixture.route(
        &tags_target("library/postgres"),
        tag_list("library/postgres", &["18"]).guarded("the-right-one", &challenge),
    );
    fixture.route(
        "/token",
        Route::json(&serde_json::json!({ "token": "wrong" })),
    );
    let installer = installer_for(&["registry-1.docker.io"], &fixture.base());
    let image = ImageRef::parse("postgres").expect("an image");

    let error = registry_tags(&installer, &image)
        .await
        .expect_err("the token is refused");

    assert_eq!(error, "postgres: registry answered 401");
    assert_eq!(fixture.seen().len(), 3, "{:?}", fixture.targets());
}

#[tokio::test]
async fn ghcr_access_token_field_is_read() {
    let fixture = Fixture::start().await;
    let challenge = format!(
        r#"Bearer realm="{}",service="ghcr.io",scope="repository:acme/tool:pull""#,
        fixture.url("/token")
    );
    fixture.route(
        &tags_target("acme/tool"),
        tag_list("acme/tool", &["v1"]).guarded("tok-2", &challenge),
    );
    fixture.route(
        "/token",
        Route::json(&serde_json::json!({ "access_token": "tok-2" })),
    );
    let installer = installer_for(&["ghcr.io"], &fixture.base());
    let image = ImageRef::parse("ghcr.io/acme/tool").expect("an image");

    let tags = registry_tags(&installer, &image)
        .await
        .expect("the tags read");

    assert_eq!(tags, ["v1"]);
    assert_eq!(
        fixture.seen()[2].header("authorization"),
        Some("Bearer tok-2")
    );
}

#[tokio::test]
async fn a_tokenless_answer_names_the_realm() {
    let fixture = Fixture::start().await;
    let realm = fixture.url("/token");
    let challenge = format!(r#"Bearer realm="{realm}""#);
    fixture.route(
        &tags_target("acme/tool"),
        tag_list("acme/tool", &["v1"]).guarded("tok", &challenge),
    );
    fixture.route("/token", Route::json(&serde_json::json!({ "other": 1 })));
    let installer = installer_for(&["ghcr.io"], &fixture.base());
    let image = ImageRef::parse("ghcr.io/acme/tool").expect("an image");

    let error = registry_tags(&installer, &image)
        .await
        .expect_err("no token");

    assert_eq!(error, format!("ghcr.io/acme/tool: no token from {realm}"));
}

#[tokio::test]
async fn a_foreign_http_realm_is_refused() {
    let fixture = Fixture::start().await;
    let realm = format!("http://localhost:{}/token", fixture.addr.port());
    let challenge = format!(r#"Bearer realm="{realm}",service="x""#);
    fixture.route(
        &tags_target("acme/tool"),
        tag_list("acme/tool", &["v1"]).guarded("tok", &challenge),
    );
    fixture.route(
        "/token",
        Route::json(&serde_json::json!({ "token": "tok" })),
    );
    let installer = installer_for(&["ghcr.io"], &fixture.base());
    let image = ImageRef::parse("ghcr.io/acme/tool").expect("an image");

    let error = registry_tags(&installer, &image)
        .await
        .expect_err("the realm is refused");

    assert_eq!(
        error,
        format!("ghcr.io/acme/tool: refused token realm {realm}")
    );
    assert_eq!(
        fixture.targets(),
        [tags_target("acme/tool")],
        "the realm is never asked"
    );
}

#[tokio::test]
async fn next_links_are_followed_and_capped_at_ten() {
    let fixture = Fixture::start().await;
    let first = tags_target("acme/many");
    for page in 0..15 {
        let target = if page == 0 {
            first.clone()
        } else {
            format!("{first}&last=t{}", page - 1)
        };
        let next = format!("{first}&last=t{page}");
        // Odd pages link absolutely, even ones relatively: both are followed.
        let link = if page % 2 == 1 {
            format!(r#"<{}>; rel="next""#, fixture.url(&next))
        } else {
            format!(r#"<{next}>; rel="next""#)
        };
        fixture.route(
            &target,
            tag_list("acme/many", &[&format!("t{page}")]).header("link", &link),
        );
    }
    let installer = installer_for(&["ghcr.io"], &fixture.base());
    let image = ImageRef::parse("ghcr.io/acme/many").expect("an image");

    let tags = registry_tags(&installer, &image)
        .await
        .expect("the tags read");

    let expected: Vec<String> = (0..10).map(|page| format!("t{page}")).collect();
    assert_eq!(tags, expected, "ten pages, in order");
    assert_eq!(fixture.seen().len(), 10, "{:?}", fixture.targets());
}

#[tokio::test]
async fn a_refused_port_is_one_sentence() {
    let refused = Fixture::refused().await;
    let installer = installer_for(&["ghcr.io"], &format!("http://{refused}"));
    let image = ImageRef::parse("ghcr.io/acme/tool").expect("an image");

    let error = registry_tags(&installer, &image)
        .await
        .expect_err("nothing listens");

    assert!(error.starts_with("ghcr.io/acme/tool: "), "{error}");
    assert!(!error.contains('\n'), "one line: {error}");
}

#[tokio::test]
async fn a_bad_body_is_not_a_tag_list() {
    let fixture = Fixture::start().await;
    fixture.route(
        &tags_target("library/postgres"),
        Route::ok("<html>hello</html>"),
    );
    let installer = installer_for(&["registry-1.docker.io"], &fixture.base());
    let image = ImageRef::parse("postgres").expect("an image");

    let error = registry_tags(&installer, &image)
        .await
        .expect_err("not JSON");

    assert_eq!(error, "postgres: not a tag list");
}

#[tokio::test]
async fn a_missing_repository_names_the_status() {
    let fixture = Fixture::start().await;
    let installer = installer_for(&["registry-1.docker.io"], &fixture.base());
    let image = ImageRef::parse("postgres").expect("an image");

    let error = registry_tags(&installer, &image)
        .await
        .expect_err("unscripted");

    assert_eq!(error, "postgres: registry answered 404");
}

// ---------------------------------------------------------------------------------------------
// The published file
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn the_published_file_is_read_as_text() {
    let fixture = Fixture::start().await;
    fixture.route("/components.toml", Route::ok(BUNDLED_TEXT));
    let installer = installer_for(&[], &fixture.base());

    let text = published_catalogue(&installer, &fixture.url("/components.toml"))
        .await
        .expect("the file reads");

    assert_eq!(text, BUNDLED_TEXT);
}

#[tokio::test]
async fn an_oversized_file_is_refused() {
    let fixture = Fixture::start().await;
    fixture.route(
        "/components.toml",
        Route::ok(vec![b'#'; 4 * 1024 * 1024 + 1]),
    );
    let installer = installer_for(&[], &fixture.base());

    let error = published_catalogue(&installer, &fixture.url("/components.toml"))
        .await
        .expect_err("too big");

    assert!(error.contains("more than"), "{error}");
}

// ---------------------------------------------------------------------------------------------
// The update
// ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn no_url_uses_the_bundled_file_and_says_so() {
    assert!(
        PUBLISHED_CATALOGUE_URL.is_none(),
        "this case reads the built-in URL's absence; with one set it would leave the loopback"
    );
    let fixture = Fixture::start().await;
    fixture.route(
        &tags_target("library/postgres"),
        tag_list("library/postgres", &["19", "18", "latest", "17"]),
    );
    let installer = offline_installer(&fixture.base());
    let store = MemStore::demo();

    let report = update_component_catalogue(&installer, &store)
        .await
        .expect("the update applies");

    assert_eq!(
        report.used,
        CatalogueSourceUsed::Bundled {
            revision: bundled().revision,
            reason: "no published catalogue URL is set".to_owned(),
        }
    );
    assert_eq!(
        report.outcome.versions_added.get("postgres"),
        Some(&vec!["19".to_owned()])
    );
    assert!(
        report
            .tag_failures
            .iter()
            .all(|(slug, _)| slug != "postgres"),
        "{:?}",
        report.tag_failures
    );
    let state = store
        .component_catalogue_state()
        .await
        .expect("a state read")
        .expect("seeded");
    assert_eq!(state.source, CatalogueSource::Bundled);
}

#[tokio::test]
async fn a_published_file_with_a_new_kind_is_applied() {
    let fixture = Fixture::start().await;
    let revision = bundled().revision + 1;
    fixture.route(
        "/components.toml",
        Route::ok(published_text(revision, &test_kind("acme-db", "acme/db"))),
    );
    let installer = offline_installer(&fixture.base());
    let url = fixture.url("/components.toml");
    let store = store_with_url(&url).await;

    let report = update_component_catalogue(&installer, &store)
        .await
        .expect("the update applies");

    assert_eq!(
        report.used,
        CatalogueSourceUsed::Published {
            url: url.clone(),
            revision
        }
    );
    assert_eq!(report.outcome.added, ["acme-db"]);
    let state = store
        .component_catalogue_state()
        .await
        .expect("a state read")
        .expect("seeded");
    assert_eq!(state.revision, revision);
    assert_eq!(state.source, CatalogueSource::Published);
    assert_eq!(state.url.as_deref(), Some(url.as_str()), "the URL survives");
    let kinds = store.component_kinds().await.expect("the kinds read");
    assert!(kinds.iter().any(|kind| kind.slug == "acme-db"));
}

#[tokio::test]
async fn an_unreachable_url_falls_back_to_bundled() {
    let refused = Fixture::refused().await;
    let fixture = Fixture::start().await;
    let installer = offline_installer(&fixture.base());
    let store = store_with_url(&format!("http://{refused}/components.toml")).await;

    let report = update_component_catalogue(&installer, &store)
        .await
        .expect("the update applies");

    let CatalogueSourceUsed::Bundled { revision, reason } = &report.used else {
        panic!("the bundled file is used: {:?}", report.used);
    };
    assert_eq!(*revision, bundled().revision);
    assert!(
        reason.starts_with("the published catalogue could not be read: "),
        "{reason}"
    );
}

#[tokio::test]
async fn an_invalid_file_falls_back_to_bundled() {
    let fixture = Fixture::start().await;
    fixture.route(
        "/components.toml",
        Route::ok("format = 1\nrevision = 9\n[[kind]]\nslug = \"BAD SLUG\"\n"),
    );
    let installer = offline_installer(&fixture.base());
    let store = store_with_url(&fixture.url("/components.toml")).await;

    let report = update_component_catalogue(&installer, &store)
        .await
        .expect("the update applies");

    let CatalogueSourceUsed::Bundled { reason, .. } = &report.used else {
        panic!("the bundled file is used: {:?}", report.used);
    };
    assert!(
        reason.starts_with("the published catalogue is not valid: "),
        "{reason}"
    );
    let state = store
        .component_catalogue_state()
        .await
        .expect("a state read")
        .expect("seeded");
    assert_eq!(
        state.revision,
        bundled().revision,
        "revision 9 never applied"
    );
}

#[tokio::test]
async fn a_failing_registry_is_reported_per_kind_and_the_rest_applies() {
    let fixture = Fixture::start().await;
    let revision = bundled().revision + 1;
    let extra = format!(
        "{}{}",
        test_kind("acme-ok", "acme/ok"),
        test_kind("acme-down", "acme/down")
    );
    fixture.route(
        "/components.toml",
        Route::ok(published_text(revision, &extra)),
    );
    fixture.route(
        &tags_target("acme/ok"),
        tag_list("acme/ok", &["1", "3", "2", "x"]),
    );
    fixture.route(&tags_target("acme/down"), Route::status(500));
    let installer = offline_installer(&fixture.base());
    let store = store_with_url(&fixture.url("/components.toml")).await;

    let report = update_component_catalogue(&installer, &store)
        .await
        .expect("the update applies");

    assert!(
        report.tag_failures.contains(&(
            "acme-down".to_owned(),
            format!("{TEST_REGISTRY}/acme/down: registry answered 500")
        )),
        "{:?}",
        report.tag_failures
    );
    assert!(
        report
            .tag_failures
            .iter()
            .all(|(slug, _)| slug != "acme-ok"),
        "{:?}",
        report.tag_failures
    );
    assert_eq!(
        report.outcome.versions_added.get("acme-ok"),
        Some(&vec!["3".to_owned(), "2".to_owned()])
    );
    let mut added = report.outcome.added.clone();
    added.sort();
    assert_eq!(added, ["acme-down", "acme-ok"]);
}

#[tokio::test]
async fn user_kinds_are_never_queried() {
    let fixture = Fixture::start().await;
    fixture.route(&tags_target("acme/mine"), tag_list("acme/mine", &["9"]));
    let installer = offline_installer(&fixture.base());
    let store = MemStore::demo();
    let (_, template) = bundled()
        .kinds
        .iter()
        .find(|(slug, _)| slug == "postgres")
        .expect("the bundled file has postgres");
    let mut spec = template.clone();
    spec.name = "Mine".to_owned();
    spec.containers[0].image = format!("{TEST_REGISTRY}/acme/mine");
    assert!(
        spec.tag_pattern.is_some(),
        "the kind would be queried if it were bundled"
    );
    store
        .add_component_kind(NewComponentKind {
            id: ComponentKindId::new(),
            slug: "mine".to_owned(),
            spec,
        })
        .await
        .expect("the kind is added");

    let report = update_component_catalogue(&installer, &store)
        .await
        .expect("the update applies");

    assert!(
        fixture
            .targets()
            .iter()
            .all(|target| !target.contains("/acme/mine/")),
        "{:?}",
        fixture.targets()
    );
    assert!(!report.outcome.versions_added.contains_key("mine"));
    assert!(report.tag_failures.iter().all(|(slug, _)| slug != "mine"));
}

#[tokio::test]
async fn a_skipped_fallback_reads_tags_for_the_stored_image() {
    let fixture = Fixture::start().await;
    let revision = bundled().revision + 1;
    let moved = format!("{TEST_REGISTRY}/acme/pg");
    fixture.route(
        "/components.toml",
        Route::ok(published_with_postgres_image(revision, &moved)),
    );
    let installer = offline_installer(&fixture.base());
    let store = store_with_url(&fixture.url("/components.toml")).await;
    update_component_catalogue(&installer, &store)
        .await
        .expect("the published file applies");

    // The URL now fails, so the bundled file (older than the stored revision) is skipped and
    // postgres keeps the published image: its tags are that image's, not the bundled one's.
    fixture.route("/components.toml", Route::status(404));
    fixture.route(&tags_target("acme/pg"), tag_list("acme/pg", &["30"]));
    fixture.route(
        &tags_target("library/postgres"),
        tag_list("library/postgres", &["31"]),
    );
    let report = update_component_catalogue(&installer, &store)
        .await
        .expect("the update applies");

    assert!(
        matches!(report.used, CatalogueSourceUsed::Bundled { .. }),
        "{:?}",
        report.used
    );
    assert_eq!(
        report.outcome.file_skipped,
        Some((bundled().revision, revision))
    );
    assert_eq!(
        report.outcome.versions_added.get("postgres"),
        Some(&vec!["30".to_owned()])
    );
    let kinds = store.component_kinds().await.expect("the kinds read");
    let postgres = kinds
        .iter()
        .find(|kind| kind.slug == "postgres")
        .expect("postgres");
    assert_eq!(postgres.spec.containers[0].image, moved);
    assert!(!postgres.spec.versions.contains(&"31".to_owned()));
}

#[tokio::test]
async fn an_edited_kind_reads_tags_for_the_image_the_file_moves_it_to() {
    let fixture = Fixture::start().await;
    let revision = bundled().revision + 1;
    let moved = format!("{TEST_REGISTRY}/acme/pg");
    fixture.route(
        "/components.toml",
        Route::ok(published_with_postgres_image(revision, &moved)),
    );
    fixture.route(&tags_target("acme/pg"), tag_list("acme/pg", &["30"]));
    fixture.route(
        &tags_target("library/postgres"),
        tag_list("library/postgres", &["31"]),
    );
    let installer = offline_installer(&fixture.base());
    let store = store_with_url(&fixture.url("/components.toml")).await;
    let kinds = store.component_kinds().await.expect("the kinds read");
    let postgres = kinds
        .iter()
        .find(|kind| kind.slug == "postgres")
        .expect("postgres");
    let mut spec = postgres.spec.clone();
    spec.name = "My PostgreSQL".to_owned();
    let edited = store
        .edit_component_kind(postgres.id, postgres.updated_at, spec)
        .await
        .expect("the edit applies");
    assert!(matches!(edited, CasOutcome::Applied(_)), "{edited:?}");

    let report = update_component_catalogue(&installer, &store)
        .await
        .expect("the update applies");

    assert!(
        report.outcome.kept_edited.contains_key("postgres"),
        "{:?}",
        report.outcome
    );
    assert_eq!(
        report.outcome.versions_added.get("postgres"),
        Some(&vec!["30".to_owned()])
    );
    let kinds = store.component_kinds().await.expect("the kinds read");
    let postgres = kinds
        .iter()
        .find(|kind| kind.slug == "postgres")
        .expect("postgres");
    assert_eq!(postgres.spec.name, "My PostgreSQL");
    assert_eq!(postgres.spec.containers[0].image, moved);
    assert!(!postgres.spec.versions.contains(&"31".to_owned()));
}

#[tokio::test]
async fn tag_reads_stop_at_the_deadline_and_name_what_never_answered() {
    let fixture = Fixture::start().await;
    let revision = bundled().revision + 1;
    let extra = format!(
        "{}{}",
        test_kind("acme-ok", "acme/ok"),
        test_kind("acme-slow", "acme/slow")
    );
    fixture.route(
        "/components.toml",
        Route::ok(published_text(revision, &extra)),
    );
    fixture.route(&tags_target("acme/ok"), tag_list("acme/ok", &["3"]));
    fixture.route(&tags_target("acme/slow"), Route::silent());
    let installer = offline_installer_with(
        &fixture.base(),
        InstallConfig {
            catalogue_tags_deadline: Duration::from_millis(500),
            ..InstallConfig::default()
        },
    );
    let store = store_with_url(&fixture.url("/components.toml")).await;

    let started = Instant::now();
    let report = update_component_catalogue(&installer, &store)
        .await
        .expect("the update applies");

    assert!(
        started.elapsed() < Duration::from_secs(5),
        "the deadline bounds the tag phase: {:?}",
        started.elapsed()
    );
    assert!(
        report.tag_failures.contains(&(
            "acme-slow".to_owned(),
            format!("{TEST_REGISTRY}/acme/slow: no answer within 0.5 s")
        )),
        "{:?}",
        report.tag_failures
    );
    assert_eq!(
        report.outcome.versions_added.get("acme-ok"),
        Some(&vec!["3".to_owned()])
    );
    let mut added = report.outcome.added.clone();
    added.sort();
    assert_eq!(added, ["acme-ok", "acme-slow"]);
}
