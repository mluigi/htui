//! The live relay's model (MOD-47 M4): the text delta a worker's open recorder row shows before it
//! flushes, the short-lived ticket a TUI redeems to subscribe, and the `live_relay_url` setting.
//!
//! Nothing here is durable truth. A delta is droppable and superseded by the flushed rows, a
//! ticket is a one-use bearer that lives at most [`LIVE_TICKET_MAX_TTL_SECONDS`], and the setting is
//! one `app_setting` row. Every name says `live`: `relay` already means MOD-42's permission relay.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{BoxId, LiveTicketId};
use crate::qdrant::{QdrantUrlError, check_authority};

/// How many new bytes of an open row the recorder's tap waits for before it works again (D2): a
/// 16 KiB row costs at most 32 steps.
pub const LIVE_SCAN_STEP: usize = 512;

/// The most text one [`LiveDelta`] carries (D5); the server drops a larger one.
pub const LIVE_DELTA_MAX_TEXT: usize = 64 * 1024;

/// The time a freshly minted ticket lives (D7): the TUI passes this.
pub const LIVE_TICKET_TTL_SECONDS: u32 = 60;

/// The longest a ticket may live (D7). The same bound is a `CHECK` on the table.
pub const LIVE_TICKET_MAX_TTL_SECONDS: u32 = 300;

/// `app_setting.key` of the live relay URL (D9). The value is a JSON string.
pub const LIVE_RELAY_URL_KEY: &str = "live_relay_url";

/// One chunk of the open recorder row of an enrolled worker's step (D3).
///
/// `base_seq` is the recorder's `next_seq` while the row is open; `offset` is the byte offset of
/// `text` inside the row's scrubbed stable prefix. A consumer keeps at most one pending tail per
/// step: same `base_seq` and `offset == len` appends, `offset < len` truncates then appends,
/// `offset > len` drops the tail, a higher `base_seq` with `offset == 0` replaces it, and a
/// `base_seq` at or below a `seq` already in the log is stale. Correctness never depends on
/// `base_seq` beyond "drop".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LiveDelta {
    /// `run.id` the step belongs to.
    pub run_id: super::RunId,
    /// `run_step.id` whose row is open.
    pub step_id: super::StepId,
    /// The recorder's `next_seq` while the row is open.
    pub base_seq: i32,
    /// The `message_id` of the chunk's message, when the agent gave one.
    pub message_id: Option<String>,
    /// `true` for a thought chunk, `false` for an assistant one.
    pub thought: bool,
    /// Byte offset of `text` inside the row's scrubbed stable prefix.
    pub offset: u32,
    /// The scrubbed text.
    pub text: String,
}

/// Where a recorder offers its live deltas (D8).
///
/// `offer` never blocks and drops the delta when it cannot take it: a delta is superseded by the
/// flushed rows, so losing one costs nothing durable.
pub trait LiveSink: Send + Sync + core::fmt::Debug {
    /// Offers one delta.
    fn offer(&self, delta: LiveDelta);
}

/// The input of `LiveTicketStore::mint_live_ticket` (D7).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewLiveTicket {
    /// `live_relay_ticket.id`.
    pub id: LiveTicketId,
    /// Lowercase 64-char SHA-256 hex digest of the raw ticket.
    pub ticket_hash: String,
    /// The box the ticket is minted for.
    pub box_id: BoxId,
    /// Seconds the ticket lives, by the store's own clock: 0..=[`LIVE_TICKET_MAX_TTL_SECONDS`].
    pub ttl_seconds: u32,
}

/// A minted ticket as the store keeps it (never its hash or its raw form).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveTicketRecord {
    /// `live_relay_ticket.id`.
    pub id: LiveTicketId,
    /// The box the ticket was minted for.
    pub box_id: BoxId,
    /// When the ticket stops redeeming, by the store's clock.
    pub expires_at: DateTime<Utc>,
    /// When it was minted, by the store's clock.
    pub created_at: DateTime<Utc>,
}

/// What a successful redeem answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveTicketRedeemed {
    /// `live_relay_ticket.id`.
    pub id: LiveTicketId,
    /// The box the ticket was minted for.
    pub box_id: BoxId,
}

/// The refusal for a ticket TTL over [`LIVE_TICKET_MAX_TTL_SECONDS`].
#[must_use]
pub fn live_ticket_ttl_out_of_range(ttl: u32) -> String {
    format!("a live relay ticket lives 0 to {LIVE_TICKET_MAX_TTL_SECONDS} seconds, not {ttl}")
}

/// The refusal for a ticket minted for a box that does not exist.
#[must_use]
pub fn unknown_ticket_box(box_id: BoxId) -> String {
    format!("live relay ticket names box {box_id}, which does not exist")
}

/// A live relay base URL that passed D9: trimmed; `https://`, or `http://` for a loopback host
/// only; a host, an optional port, no path beyond `/` (the client sets the path), no user info,
/// query or fragment, printable ASCII only. Not secret: `Debug`/`Display` print it.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LiveRelayUrl(String);

impl LiveRelayUrl {
    /// Checks `text` in a fixed order so the refusal is deterministic: empty, space, scheme,
    /// query, fragment, credentials, host, port, path, plain `http` beyond loopback.
    ///
    /// # Errors
    /// [`LiveRelayUrlError`]; never echoes `text`.
    pub fn parse(text: &str) -> Result<Self, LiveRelayUrlError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(LiveRelayUrlError::Empty);
        }
        if !text.chars().all(|c| c.is_ascii_graphic()) {
            return Err(LiveRelayUrlError::Space);
        }
        let Some((scheme, rest)) = text.split_once("://") else {
            return Err(LiveRelayUrlError::Scheme);
        };
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return Err(LiveRelayUrlError::Scheme);
        }
        if rest.contains('?') {
            return Err(LiveRelayUrlError::Query);
        }
        if rest.contains('#') {
            return Err(LiveRelayUrlError::Fragment);
        }
        if rest.contains('@') {
            return Err(LiveRelayUrlError::Credentials);
        }
        let (authority, path) = rest.find('/').map_or((rest, ""), |at| rest.split_at(at));
        check_authority(authority).map_err(|why| match why {
            QdrantUrlError::NoHost => LiveRelayUrlError::NoHost,
            QdrantUrlError::Port => LiveRelayUrlError::Port,
            _ => LiveRelayUrlError::Host,
        })?;
        if !path.is_empty() && path != "/" {
            return Err(LiveRelayUrlError::Path);
        }
        let url = Self(format!("{scheme}://{rest}"));
        if scheme == "http" && !url.is_loopback() {
            return Err(LiveRelayUrlError::PlainHttp);
        }
        Ok(url)
    }

    /// The URL as text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// The `app_setting.value` this URL is stored as.
    #[must_use]
    pub fn to_value(&self) -> Value {
        Value::String(self.0.clone())
    }

    /// Whether the host is loopback: case-insensitive `localhost`, or an IP literal that
    /// [`core::net::IpAddr::is_loopback`] accepts (the rule of `htui-server`'s `tls`, which this
    /// crate cannot call).
    #[must_use]
    pub fn is_loopback(&self) -> bool {
        let rest = self
            .0
            .split_once("://")
            .map_or(self.0.as_str(), |(_, rest)| rest);
        let authority = rest.split('/').next().unwrap_or(rest);
        let host = match authority.strip_prefix('[') {
            Some(bracketed) => bracketed.split(']').next().unwrap_or(bracketed),
            None => authority
                .rsplit_once(':')
                .map_or(authority, |(host, _)| host),
        };
        host.eq_ignore_ascii_case("localhost")
            || host
                .parse::<core::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    }
}

impl core::fmt::Display for LiveRelayUrl {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Why a text is not a live relay URL. No variant carries the text: a refused URL may hold a
/// password.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum LiveRelayUrlError {
    /// Nothing but whitespace.
    #[error("the live relay URL is empty")]
    Empty,
    /// A character outside printable ASCII inside.
    #[error(
        "a live relay URL may only contain printable ASCII characters (no spaces or control characters)"
    )]
    Space,
    /// Not `http://` or `https://`.
    #[error("a live relay URL starts with https:// (or http:// for this machine)")]
    Scheme,
    /// No host after the scheme.
    #[error("a live relay URL needs a host")]
    NoHost,
    /// A host name holding a character outside letters, digits, `-._~` and `%XX`.
    #[error(
        "the host of a live relay URL may only contain letters, digits, `-`, `.`, `_`, `~` and `%XX` \
         escapes, or be an IPv6 address in brackets"
    )]
    Host,
    /// A port that is not 1..=65535.
    #[error("the port of a live relay URL is a number from 1 to 65535")]
    Port,
    /// A user name or password.
    #[error("a live relay URL may not carry a user name or password")]
    Credentials,
    /// A query string.
    #[error("a live relay URL may not carry a query (`?...`)")]
    Query,
    /// A fragment.
    #[error("a live relay URL may not carry a fragment (`#...`)")]
    Fragment,
    /// A path beyond `/`.
    #[error("a live relay URL is the server's address alone, with no path")]
    Path,
    /// Plain `http` to a host that is not this machine.
    #[error(
        "a live relay URL uses https:// unless the host is this machine (localhost or a loopback address)"
    )]
    PlainHttp,
    /// A stored value that is not a JSON string.
    #[error("the stored value is not text")]
    NotAString,
}

/// The `live_relay_url` row: its value as D9 reads it, and its compare-and-set token
/// (`app_setting.updated_at`). A malformed value is kept with its token, so it can be overwritten
/// or cleared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredLiveRelayUrl {
    /// The URL, or why the stored value is not one.
    pub url: Result<LiveRelayUrl, LiveRelayUrlError>,
    /// `app_setting.updated_at`: the token a write presents.
    pub token: DateTime<Utc>,
}

impl StoredLiveRelayUrl {
    /// From a stored `(value, updated_at)`: a JSON string that parses, else `Err(why)`.
    #[must_use]
    pub fn from_row(value: &Value, token: DateTime<Utc>) -> Self {
        let url = value
            .as_str()
            .ok_or(LiveRelayUrlError::NotAString)
            .and_then(LiveRelayUrl::parse);
        Self { url, token }
    }
}

/// The live relay URL off the resolved `app_setting` map: no row is `None`, a row is its parse.
#[must_use]
pub fn live_relay_url_of(
    app: &BTreeMap<String, Value>,
) -> Option<Result<LiveRelayUrl, LiveRelayUrlError>> {
    let value = app.get(LIVE_RELAY_URL_KEY)?;
    Some(
        value
            .as_str()
            .ok_or(LiveRelayUrlError::NotAString)
            .and_then(LiveRelayUrl::parse),
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::model::{RunId, StepId};

    const ALL_ERRORS: [LiveRelayUrlError; 12] = [
        LiveRelayUrlError::Empty,
        LiveRelayUrlError::Space,
        LiveRelayUrlError::Scheme,
        LiveRelayUrlError::NoHost,
        LiveRelayUrlError::Host,
        LiveRelayUrlError::Port,
        LiveRelayUrlError::Credentials,
        LiveRelayUrlError::Query,
        LiveRelayUrlError::Fragment,
        LiveRelayUrlError::Path,
        LiveRelayUrlError::PlainHttp,
        LiveRelayUrlError::NotAString,
    ];

    #[test]
    fn a_live_relay_url_takes_https_and_loopback_http_only() {
        for ok in [
            "https://h:7433",
            "https://h/",
            "http://127.0.0.1:7433",
            "http://localhost",
            "http://[::1]:1",
            "http://LOCALHOST:80",
        ] {
            assert!(LiveRelayUrl::parse(ok).is_ok(), "{ok}");
        }
        assert_eq!(
            LiveRelayUrl::parse("http://10.0.0.1"),
            Err(LiveRelayUrlError::PlainHttp)
        );
        assert_eq!(
            LiveRelayUrl::parse("https://h/x"),
            Err(LiveRelayUrlError::Path)
        );
        assert_eq!(
            LiveRelayUrl::parse("wss://h"),
            Err(LiveRelayUrlError::Scheme)
        );
        assert_eq!(LiveRelayUrl::parse("  "), Err(LiveRelayUrlError::Empty));
        assert_eq!(
            LiveRelayUrl::parse("https://h:0"),
            Err(LiveRelayUrlError::Port)
        );
        assert_eq!(
            LiveRelayUrl::parse("https://"),
            Err(LiveRelayUrlError::NoHost)
        );
        assert_eq!(
            LiveRelayUrl::parse("https://h h"),
            Err(LiveRelayUrlError::Space)
        );
        assert_eq!(
            LiveRelayUrl::parse("https://h\"y\""),
            Err(LiveRelayUrlError::Host)
        );
        let url = LiveRelayUrl::parse("HTTPS://h:7433").expect("parses");
        assert_eq!(url.as_str(), "https://h:7433");
        assert_eq!(url.to_value(), json!("https://h:7433"));
        assert!(!url.is_loopback());
        assert!(
            LiveRelayUrl::parse("http://[::1]:1")
                .expect("ok")
                .is_loopback()
        );
    }

    #[test]
    fn userinfo_query_and_fragment_are_refused_and_never_echoed() {
        for (text, want) in [
            ("https://user:hunter2@h", LiveRelayUrlError::Credentials),
            ("https://h/a@b", LiveRelayUrlError::Credentials),
            ("https://h?token=hunter2", LiveRelayUrlError::Query),
            ("https://h#hunter2", LiveRelayUrlError::Fragment),
        ] {
            let why = LiveRelayUrl::parse(text).expect_err(text);
            assert_eq!(why, want, "{text}");
            assert!(!why.to_string().contains("hunter2"), "{text}");
            assert!(!format!("{why:?}").contains("hunter2"), "{text}");
        }
    }

    #[test]
    fn no_live_relay_sentence_names_qdrant() {
        for why in ALL_ERRORS {
            assert!(
                !why.to_string().to_lowercase().contains("qdrant"),
                "{why:?}"
            );
        }
        assert!(
            !live_ticket_ttl_out_of_range(999)
                .to_lowercase()
                .contains("qdrant")
        );
    }

    #[test]
    fn a_stored_value_that_is_not_a_string_is_unusable_with_its_token() {
        let token = Utc::now();
        let stored = StoredLiveRelayUrl::from_row(&json!(7), token);
        assert_eq!(stored.url, Err(LiveRelayUrlError::NotAString));
        assert_eq!(stored.token, token);
        let stored = StoredLiveRelayUrl::from_row(&json!("https://h"), token);
        assert_eq!(stored.url.expect("parses").as_str(), "https://h");
        let stored = StoredLiveRelayUrl::from_row(&json!("ftp://h"), token);
        assert_eq!(stored.url, Err(LiveRelayUrlError::Scheme));
    }

    #[test]
    fn live_relay_url_of_reads_the_row_and_nothing_else() {
        let mut app = BTreeMap::new();
        assert_eq!(live_relay_url_of(&app), None);
        app.insert("qdrant_url".to_owned(), json!("https://q:6334"));
        assert_eq!(live_relay_url_of(&app), None);
        app.insert(LIVE_RELAY_URL_KEY.to_owned(), json!("https://h:7433"));
        assert_eq!(
            live_relay_url_of(&app)
                .expect("a row")
                .expect("parses")
                .as_str(),
            "https://h:7433"
        );
        app.insert(LIVE_RELAY_URL_KEY.to_owned(), json!(["x"]));
        assert_eq!(
            live_relay_url_of(&app),
            Some(Err(LiveRelayUrlError::NotAString))
        );
    }

    #[test]
    fn a_live_delta_round_trips_through_json() {
        let delta = LiveDelta {
            run_id: RunId::new(),
            step_id: StepId::new(),
            base_seq: 7,
            message_id: Some("m1".to_owned()),
            thought: true,
            offset: 12,
            text: "hello \u{1F600}".to_owned(),
        };
        let json = serde_json::to_string(&delta).expect("serialises");
        assert_eq!(
            serde_json::from_str::<LiveDelta>(&json).expect("parses"),
            delta
        );
    }

    #[test]
    fn the_ticket_bounds_agree() {
        const { assert!(LIVE_TICKET_TTL_SECONDS <= LIVE_TICKET_MAX_TTL_SECONDS) };
        const { assert!(LIVE_SCAN_STEP < LIVE_DELTA_MAX_TEXT) };
    }
}
