//! Settings > Live relay's worker half (MOD-47 M4 D9): the database-wide `live_relay_url` row,
//! read and written by compare-and-set through the T2 verbs on [`PgStore`](htui_store::PgStore).
//!
//! Shaped like `qdrant_settings_info::serve_with_entry`'s URL half. `Backend::Memory` (`--demo`)
//! answers not applicable and refuses every write with the demo sentence; `Backend::Offline` answers
//! applicable but not writable (the mirror holds no `app_setting` rows, so no URL is read) and
//! refuses writes in words; online reads and writes through Postgres, a compare-and-set miss
//! answering [`StoreReply::LiveRelayStale`]. The relay's own state (`link`) is the store loop's to
//! stamp: it holds the listener, this module does not, so every reply leaves with
//! [`LiveLink::Off`].

use htui_core::model::StoredLiveRelayUrl;
use htui_core::store::{CasOutcome, Result, StoreError};
use htui_store::Backend;

use crate::live_relay::LiveLink;
use crate::secrets_settings::DEMO_SESSION;
use crate::store_worker::{StoreReply, StoreRequest};

/// The Settings > Live relay request names, in [`StoreRequest`] order: every request
/// [`StoreRequest::is_live_relay`] routes here.
pub const REQUEST_NAMES: [&str; 3] = [
    "live_relay_info",
    "set_live_relay_url",
    "clear_live_relay_url",
];

/// What a write answers on `Backend::Offline`.
pub const OFFLINE_WRITE: &str = "the relay URL is stored in Postgres: connect first";

/// What Settings > Live relay shows (MOD-47 M4 D9, D10).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveRelaySnapshot {
    /// `false` in a demo session: there is no database and no relay.
    pub applicable: bool,
    /// `true` when a write can be taken: Postgres is connected.
    pub writable: bool,
    /// The `live_relay_url` row, malformed or not; `None` for no row, and while not writable.
    pub url: Option<StoredLiveRelayUrl>,
    /// Where this TUI's relay link stands; stamped by the store loop, `Off` from [`serve`].
    pub link: LiveLink,
}

impl LiveRelaySnapshot {
    /// A demo session's: nothing applies.
    #[must_use]
    pub const fn not_applicable() -> Self {
        Self {
            applicable: false,
            writable: false,
            url: None,
            link: LiveLink::Off,
        }
    }

    /// Reads the row through `backend`.
    ///
    /// # Errors
    ///
    /// The row's read failure; [`StoreError::Unreachable`] drops the loop offline.
    pub async fn fetch(backend: &Backend) -> Result<Self> {
        Ok(match backend {
            Backend::Memory(_) => Self::not_applicable(),
            Backend::Offline { .. } => Self {
                applicable: true,
                writable: false,
                url: None,
                link: LiveLink::Off,
            },
            Backend::Online { pg, .. } => Self {
                applicable: true,
                writable: true,
                url: pg.live_relay_url().await?,
                link: LiveLink::Off,
            },
        })
    }
}

fn failed(request: &StoreRequest, message: &str) -> StoreReply {
    StoreReply::Failed {
        request: request.name(),
        message: message.to_owned(),
    }
}

fn not_ours(request: &StoreRequest) -> StoreError {
    StoreError::Backend(format!("{} is not a live relay request", request.name()))
}

/// The live relay requests over `backend`, for `try_serve` (the loop, the harness and `--demo`).
///
/// # Errors
///
/// A store failure, rendered by the caller under the request's name, and [`StoreError::Backend`]
/// for a request that is not one of these.
pub(crate) async fn serve(backend: &Backend, request: &StoreRequest) -> Result<StoreReply> {
    if matches!(backend, Backend::Memory(_)) {
        return Ok(match request {
            StoreRequest::LiveRelayInfo => {
                StoreReply::LiveRelay(LiveRelaySnapshot::not_applicable())
            }
            other if other.is_live_relay() => failed(request, DEMO_SESSION),
            other => return Err(not_ours(other)),
        });
    }
    let pg = backend.writable();
    Ok(match request {
        StoreRequest::LiveRelayInfo => {
            StoreReply::LiveRelay(LiveRelaySnapshot::fetch(backend).await?)
        }
        StoreRequest::SetLiveRelayUrl { url, expected } => {
            let Some(pg) = pg else {
                return Ok(failed(request, OFFLINE_WRITE));
            };
            let outcome = pg.set_live_relay_url(url, *expected).await?;
            cas(backend, &outcome).await?
        }
        StoreRequest::ClearLiveRelayUrl { expected } => {
            let Some(pg) = pg else {
                return Ok(failed(request, OFFLINE_WRITE));
            };
            let outcome = pg.clear_live_relay_url(*expected).await?;
            cas(backend, &outcome).await?
        }
        other => return Err(not_ours(other)),
    })
}

/// A compare-and-set outcome as a reply: the fresh snapshot, under `LiveRelayStale` on a miss.
async fn cas<T>(backend: &Backend, outcome: &CasOutcome<T>) -> Result<StoreReply> {
    let fresh = LiveRelaySnapshot::fetch(backend).await?;
    Ok(match outcome {
        CasOutcome::Applied(_) => StoreReply::LiveRelay(fresh),
        CasOutcome::Stale(_) => StoreReply::LiveRelayStale(Box::new(fresh)),
    })
}
