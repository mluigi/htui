//! The live relay ticket mint (MOD-47 M4 D7, D8): kept apart from `ServerStore` so the TUI, which
//! mints with its own DSN, needs no server surface, and from `WriteStore` so that trait stays whole.

use std::future::Future;

use crate::model::{LiveTicketRecord, NewLiveTicket};
use crate::store::error::Result;

/// Mints the short-lived single-use ticket a TUI redeems at `GET /v1/live`.
///
/// Redeeming is [`ServerStore::redeem_live_ticket`](crate::store::ServerStore::redeem_live_ticket).
pub trait LiveTicketStore: Send + Sync {
    /// Stores a ticket (its hash only), expiring `ttl_seconds` from the store's own clock, and
    /// in the same step deletes tickets that expired more than an hour ago.
    ///
    /// # Errors
    ///
    /// [`StoreError::Constraint`](crate::store::StoreError::Constraint) for a malformed hash
    /// ([`is_sha256_hex`](crate::model::is_sha256_hex)), a TTL over
    /// [`LIVE_TICKET_MAX_TTL_SECONDS`](crate::model::LIVE_TICKET_MAX_TTL_SECONDS), a duplicate
    /// hash or id, or an unknown box.
    fn mint_live_ticket(
        &self,
        new: NewLiveTicket,
    ) -> impl Future<Output = Result<LiveTicketRecord>> + Send;
}
