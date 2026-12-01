//! Live relay wire types and the subscriber client (MOD-47 M4 D1, D6, D7).
//!
//! A TUI subscribes to `GET /v1/live` with a short-lived single-use ticket in the
//! `Authorization: Bearer` header (never in the URI) and receives [`LiveServerFrame`]s: the text
//! deltas an enrolled worker's recorder has not flushed yet, and wake notices for permissions the
//! server served. Nothing here is durable: a lost frame costs nothing the database does not hold.

use std::fmt;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use http::Request;
use htui_core::model::{ItemId, LiveDelta, PermissionId, RunId, StepId};
use serde::{Deserialize, Serialize};
use tokio::net::TcpStream;
use tokio::time::{Instant, Interval, MissedTickBehavior};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async_tls_with_config};
use url::Url;
use zeroize::Zeroizing;

use crate::crypto::sha256_hex;
use crate::tls::validate_server_url;
use crate::ws_client::{KEEPALIVE_INTERVAL, build_tls_connector};
use crate::ws_protocol::{PROTOCOL_MAX_HEADER, PROTOCOL_MIN_HEADER};
use crate::ws_server::WS_MAX_MESSAGE_BYTES;

/// Path of the subscriber WebSocket endpoint.
pub const LIVE_WS_PATH: &str = "/v1/live";

/// Oldest live protocol version this build speaks.
pub const LIVE_PROTOCOL_MIN: u16 = 1;

/// Newest live protocol version this build speaks.
pub const LIVE_PROTOCOL_MAX: u16 = 1;

/// Capacity of the server's one broadcast hub; a slower subscriber lags and is caught up.
pub const LIVE_HUB_CAPACITY: usize = 256;

/// Most subscribers one server serves at once.
pub const LIVE_MAX_SUBSCRIBERS: usize = 64;

/// How long a live connection may stay silent before it counts as dead, in either direction: the
/// subscriber pings every keepalive interval and the server answers each ping, so three missed
/// intervals mean the peer is gone. The server drops a subscriber session that sends nothing for
/// this long; the client drops a connection that hears nothing for this long.
pub const LIVE_IDLE_LIMIT: Duration = Duration::from_secs(KEEPALIVE_INTERVAL.as_secs() * 3);

/// Most characters of a 426 body kept in a [`LiveConnectError::ProtocolMismatch`]: the body comes
/// from whatever host the URL setting names and ends up in a status line.
const MISMATCH_BODY_MAX_CHARS: usize = 200;

/// A permission the server served for a worker: a wake, not the permission itself (D1). The TUI
/// still reads the `step_permission` row and answers through its own DSN.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LivePermission {
    /// The run the permission belongs to.
    pub run_id: RunId,
    /// The step that asked.
    pub step_id: StepId,
    /// The run's item, when the server knew it.
    pub item_id: Option<ItemId>,
    /// The parked permission row.
    pub permission_id: PermissionId,
}

/// One thing the relay carries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LiveEvent {
    /// Text of a worker's open recorder row.
    Delta(LiveDelta),
    /// A permission was served for a worker.
    Permission(LivePermission),
}

/// Server-to-subscriber frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LiveServerFrame {
    /// First frame after the upgrade.
    Hello {
        /// The negotiated live protocol version.
        protocol_version: u16,
        /// The server's store identifier.
        server_id: String,
    },
    /// A relayed event.
    Event(LiveEvent),
    /// The subscriber fell behind the hub and missed events; catch up from Postgres.
    Lagged {
        /// How many events it missed.
        missed: u64,
    },
    /// Reply to [`LiveSubscriberFrame::Ping`].
    Pong {
        /// The sequence number echoed.
        seq: u64,
    },
}

/// Subscriber-to-server frame.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum LiveSubscriberFrame {
    /// Application keepalive.
    Ping {
        /// Monotonic sequence number echoed in [`LiveServerFrame::Pong`].
        seq: u64,
    },
}

/// A raw single-use live relay ticket (`htui_lt_…`). Only [`Self::hash`] is stored anywhere.
pub struct LiveTicket(pub(crate) Zeroizing<String>);

impl LiveTicket {
    /// The raw ticket, for the `Authorization` header only.
    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    /// The SHA-256 hex digest the ticket table holds.
    #[must_use]
    pub fn hash(&self) -> String {
        sha256_hex(self.0.as_str())
    }
}

impl fmt::Debug for LiveTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("LiveTicket(<redacted>)")
    }
}

/// Failure connecting to, or reading from, the live endpoint. No variant can hold the ticket.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LiveConnectError {
    /// The server refused the ticket (401/403): unknown, consumed or expired.
    #[error("live relay ticket refused by the server")]
    Unauthorized,
    /// No common live protocol version (426, or a Hello outside the range).
    #[error("live relay protocol mismatch: {0}")]
    ProtocolMismatch(String),
    /// The server is at its subscriber cap (503).
    #[error("live relay server has too many subscribers")]
    TooManySubscribers,
    /// Bad URL, socket failure, malformed frame, timeout or an unexpected close.
    #[error("live relay transport error: {0}")]
    Transport(String),
    /// TLS policy or handshake failure.
    #[error("live relay TLS error: {0}")]
    Tls(String),
}

type LiveWs = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// The live endpoint URI for `server_url`: `ws`/`wss`, path [`LIVE_WS_PATH`], no query or fragment.
///
/// # Errors
///
/// [`LiveConnectError::Tls`] when `server_url` is plain `http` to a non-loopback host or
/// otherwise unfit ([`validate_server_url`] decides, as it does for workers);
/// [`LiveConnectError::Transport`] for a scheme with no WebSocket form.
pub fn live_ws_uri(server_url: &Url) -> Result<String, LiveConnectError> {
    validate_server_url(server_url).map_err(|err| LiveConnectError::Tls(err.to_string()))?;
    let mut url = server_url.clone();
    let scheme = match url.scheme() {
        "http" => "ws",
        "https" => "wss",
        other => {
            return Err(LiveConnectError::Transport(format!(
                "unsupported server scheme `{other}`"
            )));
        }
    };
    url.set_scheme(scheme)
        .map_err(|()| LiveConnectError::Transport("failed to set WebSocket scheme".to_owned()))?;
    url.set_path(LIVE_WS_PATH);
    url.set_query(None);
    url.set_fragment(None);
    Ok(url.into())
}

/// An open subscription: the server's Hello is already read.
pub struct LiveConnection {
    ws: LiveWs,
    keepalive: Interval,
    next_ping: u64,
    last_heard: Instant,
    closed: bool,
}

impl fmt::Debug for LiveConnection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LiveConnection")
            .field("closed", &self.closed)
            .finish_non_exhaustive()
    }
}

/// `body` as text with control characters dropped, cut to [`MISMATCH_BODY_MAX_CHARS`].
fn bounded_body(body: &[u8]) -> String {
    String::from_utf8_lossy(body)
        .chars()
        .filter(|c| !c.is_control())
        .take(MISMATCH_BODY_MAX_CHARS)
        .collect()
}

fn map_connect_err(err: tokio_tungstenite::tungstenite::Error) -> LiveConnectError {
    use tokio_tungstenite::tungstenite::Error;
    match err {
        Error::Http(resp) => {
            let status = resp.status().as_u16();
            match status {
                401 | 403 => LiveConnectError::Unauthorized,
                426 => LiveConnectError::ProtocolMismatch(
                    resp.body()
                        .as_ref()
                        .map(|b| bounded_body(b))
                        .filter(|s| !s.is_empty())
                        .unwrap_or_else(|| "426 Upgrade Required".to_owned()),
                ),
                503 => LiveConnectError::TooManySubscribers,
                other => LiveConnectError::Transport(format!("HTTP {other}")),
            }
        }
        Error::Tls(tls) => LiveConnectError::Tls(tls.to_string()),
        other => LiveConnectError::Transport(other.to_string()),
    }
}

/// Connects to `server_url`'s live endpoint with `ticket` and waits for the server's Hello.
///
/// `timeout` bounds the handshake and the wait for Hello separately.
///
/// # Errors
///
/// A [`LiveConnectError`]: the ticket is never part of one.
pub async fn connect_live(
    server_url: &Url,
    ticket: &LiveTicket,
    timeout: Duration,
) -> Result<LiveConnection, LiveConnectError> {
    let uri = live_ws_uri(server_url)?;
    let connector =
        build_tls_connector(None).map_err(|err| LiveConnectError::Tls(err.to_string()))?;
    let mut req: Request<()> = uri
        .as_str()
        .into_client_request()
        .map_err(|err| LiveConnectError::Transport(err.to_string()))?;
    // The header text is wiped when it drops; the `HeaderValue` copy is marked sensitive.
    let bearer = Zeroizing::new(format!("Bearer {}", ticket.as_str()));
    let mut auth = http::HeaderValue::from_str(bearer.as_str())
        .map_err(|_| LiveConnectError::Transport("auth header is not valid".to_owned()))?;
    auth.set_sensitive(true);
    let headers = req.headers_mut();
    headers.insert(http::header::AUTHORIZATION, auth);
    headers.insert(
        PROTOCOL_MIN_HEADER,
        LIVE_PROTOCOL_MIN
            .to_string()
            .parse()
            .unwrap_or_else(|_| http::HeaderValue::from_static("1")),
    );
    headers.insert(
        PROTOCOL_MAX_HEADER,
        LIVE_PROTOCOL_MAX
            .to_string()
            .parse()
            .unwrap_or_else(|_| http::HeaderValue::from_static("1")),
    );

    let ws_config = WebSocketConfig::default()
        .max_message_size(Some(WS_MAX_MESSAGE_BYTES))
        .max_frame_size(Some(WS_MAX_MESSAGE_BYTES));
    let connect = connect_async_tls_with_config(req, Some(ws_config), false, Some(connector));
    let (mut ws, _) = tokio::time::timeout(timeout, connect)
        .await
        .map_err(|_| LiveConnectError::Transport("WebSocket connect timed out".to_owned()))?
        .map_err(map_connect_err)?;

    let hello = tokio::time::timeout(timeout, read_hello(&mut ws))
        .await
        .map_err(|_| LiveConnectError::Transport("timed out waiting for Hello".to_owned()))??;
    if !(LIVE_PROTOCOL_MIN..=LIVE_PROTOCOL_MAX).contains(&hello) {
        return Err(LiveConnectError::ProtocolMismatch(format!(
            "server chose live protocol {hello}, expected {LIVE_PROTOCOL_MIN}..={LIVE_PROTOCOL_MAX}"
        )));
    }
    let mut keepalive =
        tokio::time::interval_at(Instant::now() + KEEPALIVE_INTERVAL, KEEPALIVE_INTERVAL);
    keepalive.set_missed_tick_behavior(MissedTickBehavior::Delay);
    Ok(LiveConnection {
        ws,
        keepalive,
        next_ping: 0,
        last_heard: Instant::now(),
        closed: false,
    })
}

/// Reads frames until the server's Hello and returns its protocol version.
async fn read_hello(ws: &mut LiveWs) -> Result<u16, LiveConnectError> {
    while let Some(msg) = ws.next().await {
        match msg {
            Ok(Message::Text(text)) => {
                return match serde_json::from_str::<LiveServerFrame>(text.as_str()) {
                    Ok(LiveServerFrame::Hello {
                        protocol_version, ..
                    }) => Ok(protocol_version),
                    Ok(_) => Err(LiveConnectError::Transport(
                        "expected Hello frame first".to_owned(),
                    )),
                    Err(_) => Err(LiveConnectError::Transport(
                        "malformed Hello frame".to_owned(),
                    )),
                };
            }
            Ok(Message::Ping(payload)) => {
                ws.send(Message::Pong(payload))
                    .await
                    .map_err(|err| LiveConnectError::Transport(err.to_string()))?;
            }
            Ok(Message::Close(_)) => {
                return Err(LiveConnectError::Transport(
                    "server closed before Hello".to_owned(),
                ));
            }
            Ok(_) => {}
            Err(err) => return Err(LiveConnectError::Transport(err.to_string())),
        }
    }
    Err(LiveConnectError::Transport(
        "server closed before sending Hello".to_owned(),
    ))
}

impl LiveConnection {
    /// The next frame from the server: [`LiveServerFrame::Event`] or [`LiveServerFrame::Lagged`]
    /// (and a stray Hello). Keepalive is handled inside: WebSocket pings are answered, a
    /// [`LiveSubscriberFrame::Ping`] goes out every keepalive interval, and its
    /// [`LiveServerFrame::Pong`] is swallowed. `None` once the server closed; an `Err` ends the
    /// stream too (the next call answers `None`).
    pub async fn next_event(&mut self) -> Option<Result<LiveServerFrame, LiveConnectError>> {
        if self.closed {
            return None;
        }
        loop {
            tokio::select! {
                msg = self.ws.next() => {
                    self.last_heard = Instant::now();
                    match msg {
                        Some(Ok(Message::Text(text))) => {
                            match serde_json::from_str::<LiveServerFrame>(text.as_str()) {
                                Ok(LiveServerFrame::Pong { .. }) => {}
                                Ok(frame) => return Some(Ok(frame)),
                                Err(_) => return Some(Err(self.fail(
                                    LiveConnectError::Transport("malformed live frame".to_owned()),
                                ))),
                            }
                        }
                        Some(Ok(Message::Ping(payload))) => {
                            if let Err(err) = self.ws.send(Message::Pong(payload)).await {
                                return Some(Err(self.fail(LiveConnectError::Transport(err.to_string()))));
                            }
                        }
                        Some(Ok(Message::Close(_)) | Err(
                            tokio_tungstenite::tungstenite::Error::ConnectionClosed
                            | tokio_tungstenite::tungstenite::Error::AlreadyClosed,
                        )) | None => {
                            self.closed = true;
                            return None;
                        }
                        Some(Ok(Message::Binary(_))) => {
                            return Some(Err(self.fail(
                                LiveConnectError::Transport("unexpected binary frame".to_owned()),
                            )));
                        }
                        Some(Ok(_)) => {}
                        Some(Err(err)) => {
                            return Some(Err(self.fail(LiveConnectError::Transport(err.to_string()))));
                        }
                    }
                }
                _ = self.keepalive.tick() => {
                    if self.last_heard.elapsed() > LIVE_IDLE_LIMIT {
                        return Some(Err(self.fail(
                            LiveConnectError::Transport("live connection went silent".to_owned()),
                        )));
                    }
                    let seq = self.next_ping;
                    self.next_ping += 1;
                    let Ok(json) = serde_json::to_string(&LiveSubscriberFrame::Ping { seq }) else {
                        continue;
                    };
                    if let Err(err) = self.ws.send(Message::text(json)).await {
                        return Some(Err(self.fail(LiveConnectError::Transport(err.to_string()))));
                    }
                }
            }
        }
    }

    fn fail(&mut self, err: LiveConnectError) -> LiveConnectError {
        self.closed = true;
        err
    }
}

#[cfg(test)]
mod tests {
    use std::net::SocketAddr;

    use http::HeaderMap;
    use tokio::net::TcpListener;
    use tokio::sync::oneshot;
    use tokio_tungstenite::accept_hdr_async;
    use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};

    use super::*;
    use crate::crypto::generate_live_ticket;

    /// What the in-test server saw in the handshake.
    #[derive(Debug)]
    struct Seen {
        uri: String,
        headers: HeaderMap,
    }

    fn text(frame: &LiveServerFrame) -> Message {
        Message::text(serde_json::to_string(frame).expect("serialize"))
    }

    fn hello(version: u16) -> LiveServerFrame {
        LiveServerFrame::Hello {
            protocol_version: version,
            server_id: "test".to_owned(),
        }
    }

    /// Accepts one connection on loopback: refuses it with `refuse`, else sends `script` and
    /// closes. Reports the handshake request.
    async fn serve_once(
        refuse: Option<u16>,
        script: Vec<Message>,
    ) -> (Url, oneshot::Receiver<Seen>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let addr: SocketAddr = listener.local_addr().expect("addr");
        let (tx, rx) = oneshot::channel();
        tokio::spawn(async move {
            let (stream, _) = listener.accept().await.expect("accept");
            let mut tx = Some(tx);
            #[allow(
                clippy::result_large_err,
                reason = "tungstenite's accept_hdr_async callback fixes the ErrorResponse type"
            )]
            let callback = |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
                if let Some(tx) = tx.take() {
                    let _ = tx.send(Seen {
                        uri: req.uri().to_string(),
                        headers: req.headers().clone(),
                    });
                }
                match refuse {
                    Some(code) => Err(http::Response::builder()
                        .status(code)
                        .body(Some(format!("refused {code}")))
                        .expect("response")),
                    None => Ok(resp),
                }
            };
            let Ok(mut ws) = accept_hdr_async(stream, callback).await else {
                return;
            };
            for msg in script {
                if ws.send(msg).await.is_err() {
                    return;
                }
            }
            let _ = ws.send(Message::Close(None)).await;
            while ws.next().await.is_some() {}
        });
        (Url::parse(&format!("http://{addr}")).expect("url"), rx)
    }

    async fn connect(url: &Url, ticket: &LiveTicket) -> Result<LiveConnection, LiveConnectError> {
        connect_live(url, ticket, Duration::from_secs(5)).await
    }

    #[tokio::test]
    async fn the_ticket_rides_the_authorization_header_and_never_the_uri() {
        let (url, seen) = serve_once(None, vec![text(&hello(1))]).await;
        let ticket = generate_live_ticket().expect("ticket");
        let _conn = connect(&url, &ticket).await.expect("connects");
        let seen = seen.await.expect("seen");
        assert_eq!(seen.uri, LIVE_WS_PATH, "no query: {}", seen.uri);
        assert!(!seen.uri.contains(ticket.as_str()));
        assert_eq!(
            seen.headers
                .get("authorization")
                .and_then(|v| v.to_str().ok()),
            Some(format!("Bearer {}", ticket.as_str()).as_str())
        );
    }

    #[tokio::test]
    async fn the_live_range_headers_are_sent() {
        let (url, seen) = serve_once(None, vec![text(&hello(1))]).await;
        let ticket = generate_live_ticket().expect("ticket");
        let _conn = connect(&url, &ticket).await.expect("connects");
        let seen = seen.await.expect("seen");
        let header = |name: &str| {
            seen.headers
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_owned)
        };
        assert_eq!(
            header(PROTOCOL_MIN_HEADER),
            Some(LIVE_PROTOCOL_MIN.to_string())
        );
        assert_eq!(
            header(PROTOCOL_MAX_HEADER),
            Some(LIVE_PROTOCOL_MAX.to_string())
        );
    }

    #[tokio::test]
    async fn a_401_is_unauthorized_a_426_is_a_protocol_mismatch_a_503_is_too_many() {
        let ticket = generate_live_ticket().expect("ticket");
        for (code, want) in [
            (401_u16, LiveConnectError::Unauthorized),
            (403, LiveConnectError::Unauthorized),
            (
                426,
                LiveConnectError::ProtocolMismatch("refused 426".to_owned()),
            ),
            (503, LiveConnectError::TooManySubscribers),
        ] {
            let (url, _seen) = serve_once(Some(code), Vec::new()).await;
            let err = connect(&url, &ticket).await.expect_err("refused");
            assert_eq!(err, want, "status {code}");
        }
        let (url, _seen) = serve_once(Some(500), Vec::new()).await;
        let err = connect(&url, &ticket).await.expect_err("refused");
        assert!(matches!(err, LiveConnectError::Transport(_)), "{err:?}");
    }

    #[tokio::test]
    async fn a_hello_outside_the_range_is_a_protocol_mismatch() {
        let ticket = generate_live_ticket().expect("ticket");
        let (url, _seen) = serve_once(None, vec![text(&hello(LIVE_PROTOCOL_MAX + 1))]).await;
        let err = connect(&url, &ticket).await.expect_err("out of range");
        assert!(
            matches!(err, LiveConnectError::ProtocolMismatch(_)),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn frames_decode_and_a_close_ends_the_stream() {
        let run_id = RunId::new();
        let delta = LiveDelta {
            run_id,
            step_id: StepId::new(),
            base_seq: 3,
            message_id: None,
            thought: false,
            offset: 0,
            text: "abc".to_owned(),
        };
        let permission = LivePermission {
            run_id,
            step_id: StepId::new(),
            item_id: Some(ItemId::new()),
            permission_id: PermissionId::new(),
        };
        let script = vec![
            text(&hello(1)),
            text(&LiveServerFrame::Pong { seq: 0 }),
            text(&LiveServerFrame::Event(LiveEvent::Delta(delta.clone()))),
            text(&LiveServerFrame::Event(LiveEvent::Permission(
                permission.clone(),
            ))),
            text(&LiveServerFrame::Lagged { missed: 9 }),
        ];
        let (url, _seen) = serve_once(None, script).await;
        let ticket = generate_live_ticket().expect("ticket");
        let mut conn = connect(&url, &ticket).await.expect("connects");
        assert_eq!(
            conn.next_event().await.expect("frame").expect("ok"),
            LiveServerFrame::Event(LiveEvent::Delta(delta)),
            "the Pong is swallowed"
        );
        assert_eq!(
            conn.next_event().await.expect("frame").expect("ok"),
            LiveServerFrame::Event(LiveEvent::Permission(permission))
        );
        assert_eq!(
            conn.next_event().await.expect("frame").expect("ok"),
            LiveServerFrame::Lagged { missed: 9 }
        );
        assert!(conn.next_event().await.is_none(), "a close ends the stream");
        assert!(conn.next_event().await.is_none(), "and it stays ended");
    }

    #[tokio::test]
    async fn a_malformed_frame_is_an_error_not_a_panic() {
        let script = vec![text(&hello(1)), Message::text("not json")];
        let (url, _seen) = serve_once(None, script).await;
        let ticket = generate_live_ticket().expect("ticket");
        let mut conn = connect(&url, &ticket).await.expect("connects");
        let err = conn
            .next_event()
            .await
            .expect("frame")
            .expect_err("malformed");
        assert!(matches!(err, LiveConnectError::Transport(_)), "{err:?}");
        assert!(conn.next_event().await.is_none());
    }

    #[tokio::test]
    async fn plain_http_to_a_remote_host_is_refused_before_connecting() {
        let ticket = generate_live_ticket().expect("ticket");
        let remote = Url::parse("http://example.invalid:9").expect("url");
        assert!(matches!(
            live_ws_uri(&remote),
            Err(LiveConnectError::Tls(_))
        ));
        let err = connect(&remote, &ticket).await.expect_err("refused");
        assert!(matches!(err, LiveConnectError::Tls(_)), "{err:?}");
        assert!(!format!("{err:?}").contains(ticket.as_str()));
    }

    #[test]
    fn the_uri_is_the_live_path_over_ws_or_wss() {
        let uri = |s: &str| live_ws_uri(&Url::parse(s).expect("url")).expect("uri");
        assert_eq!(
            uri("http://127.0.0.1:7/x?y=1#z"),
            "ws://127.0.0.1:7/v1/live"
        );
        assert_eq!(uri("http://localhost"), "ws://localhost/v1/live");
        assert_eq!(
            uri("https://host.example:8443/base"),
            "wss://host.example:8443/v1/live"
        );
    }

    #[test]
    fn debug_never_prints_a_ticket() {
        let ticket = generate_live_ticket().expect("ticket");
        let shown = format!("{ticket:?}");
        assert_eq!(shown, "LiveTicket(<redacted>)");
        assert!(!shown.contains(ticket.as_str()));
        for err in [
            LiveConnectError::Unauthorized,
            LiveConnectError::ProtocolMismatch("p".to_owned()),
            LiveConnectError::TooManySubscribers,
            LiveConnectError::Transport("t".to_owned()),
            LiveConnectError::Tls("l".to_owned()),
        ] {
            assert!(!format!("{err:?}").contains(ticket.as_str()));
            assert!(!err.to_string().contains(ticket.as_str()));
        }
    }

    #[test]
    fn live_frames_round_trip() {
        let run_id = RunId::new();
        let step_id = StepId::new();
        let frames = vec![
            hello(1),
            LiveServerFrame::Event(LiveEvent::Delta(LiveDelta {
                run_id,
                step_id,
                base_seq: 1,
                message_id: Some("m".to_owned()),
                thought: true,
                offset: 4,
                text: "t\u{e9}xt".to_owned(),
            })),
            LiveServerFrame::Event(LiveEvent::Permission(LivePermission {
                run_id,
                step_id,
                item_id: None,
                permission_id: PermissionId::new(),
            })),
            LiveServerFrame::Lagged { missed: 5 },
            LiveServerFrame::Pong { seq: 2 },
        ];
        for frame in frames {
            let json = serde_json::to_string(&frame).expect("serialize");
            let back: LiveServerFrame = serde_json::from_str(&json).expect("deserialize");
            assert_eq!(back, frame, "{json}");
        }
        let ping = LiveSubscriberFrame::Ping { seq: 3 };
        let json = serde_json::to_string(&ping).expect("serialize");
        assert_eq!(json, r#"{"Ping":{"seq":3}}"#);
        assert_eq!(
            serde_json::from_str::<LiveSubscriberFrame>(&json).expect("de"),
            ping
        );
    }

    #[test]
    fn a_426_body_is_cut_and_stripped_of_control_characters() {
        let body = format!("bad\x1b[31m\n{}", "x".repeat(500));
        let got = bounded_body(body.as_bytes());
        assert_eq!(got.chars().count(), MISMATCH_BODY_MAX_CHARS);
        assert!(got.starts_with("bad[31m"), "{got}");
        assert!(!got.chars().any(char::is_control));
        assert_eq!(bounded_body(b"\n\x07"), "");
    }
}
