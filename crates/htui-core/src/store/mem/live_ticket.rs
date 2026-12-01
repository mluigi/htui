//! `impl LiveTicketStore for MemStore` and the redeem behind `ServerStore::redeem_live_ticket`
//! (MOD-47 M4 D7), over `State`: the reference semantics of the Postgres statements.

use chrono::{DateTime, Duration, Utc};

use crate::model::{
    BoxId, LIVE_TICKET_MAX_TTL_SECONDS, LiveTicketId, LiveTicketRecord, LiveTicketRedeemed,
    NewLiveTicket, invalid_sha256_hash, is_sha256_hex, live_ticket_ttl_out_of_range,
    unknown_ticket_box,
};
use crate::store::error::{Result, StoreError};
use crate::store::{LiveTicketStore, MemStore};

use super::State;

/// How long past its expiry a ticket is kept before the next mint deletes it.
const PRUNE_AFTER: Duration = Duration::hours(1);

/// In-memory row mirroring `live_relay_ticket`.
#[derive(Debug, Clone)]
pub(super) struct StoredLiveTicket {
    id: LiveTicketId,
    box_id: BoxId,
    expires_at: DateTime<Utc>,
    consumed_at: Option<DateTime<Utc>>,
}

impl LiveTicketStore for MemStore {
    async fn mint_live_ticket(&self, new: NewLiveTicket) -> Result<LiveTicketRecord> {
        let now = self.now();
        self.write(|state| state.mint_live_ticket(new, now))
    }
}

impl State {
    pub(super) fn mint_live_ticket(
        &mut self,
        new: NewLiveTicket,
        now: DateTime<Utc>,
    ) -> Result<LiveTicketRecord> {
        if !is_sha256_hex(&new.ticket_hash) {
            return Err(StoreError::Constraint(invalid_sha256_hash().to_owned()));
        }
        if new.ttl_seconds > LIVE_TICKET_MAX_TTL_SECONDS {
            return Err(StoreError::Constraint(live_ticket_ttl_out_of_range(
                new.ttl_seconds,
            )));
        }
        if !self.boxes.contains_key(&new.box_id) {
            return Err(StoreError::Constraint(unknown_ticket_box(new.box_id)));
        }
        if self.live_tickets.contains_key(&new.ticket_hash)
            || self.live_tickets.values().any(|row| row.id == new.id)
        {
            return Err(StoreError::Constraint(
                "live_relay_ticket id or ticket_hash already exists".to_owned(),
            ));
        }
        self.live_tickets
            .retain(|_, row| row.expires_at > now - PRUNE_AFTER);
        let expires_at = now + Duration::seconds(i64::from(new.ttl_seconds));
        self.live_tickets.insert(
            new.ticket_hash,
            StoredLiveTicket {
                id: new.id,
                box_id: new.box_id,
                expires_at,
                consumed_at: None,
            },
        );
        Ok(LiveTicketRecord {
            id: new.id,
            box_id: new.box_id,
            expires_at,
            created_at: now,
        })
    }

    pub(super) fn redeem_live_ticket(
        &mut self,
        ticket_hash: &str,
        now: DateTime<Utc>,
    ) -> Option<LiveTicketRedeemed> {
        let row = self.live_tickets.get_mut(ticket_hash)?;
        if row.consumed_at.is_some() || row.expires_at <= now {
            return None;
        }
        row.consumed_at = Some(now);
        Some(LiveTicketRedeemed {
            id: row.id,
            box_id: row.box_id,
        })
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::model::{LiveDelta, LiveSink, RunId, StepId};
    use crate::store::RecorderStore;

    #[derive(Debug, Default)]
    struct Spy(std::sync::Mutex<Vec<LiveDelta>>);

    impl LiveSink for Spy {
        fn offer(&self, delta: LiveDelta) {
            self.0.lock().expect("spy lock").push(delta);
        }
    }

    #[test]
    fn set_live_sink_is_what_live_sink_answers() {
        let store = MemStore::new();
        assert!(RecorderStore::live_sink(&store).is_none());
        let spy = Arc::new(Spy::default());
        store.set_live_sink(Some(spy.clone()));
        let clone = store.clone();
        let sink = RecorderStore::live_sink(&clone).expect("a sink");
        sink.offer(LiveDelta {
            run_id: RunId::new(),
            step_id: StepId::new(),
            base_seq: 1,
            message_id: None,
            thought: false,
            offset: 0,
            text: "x".to_owned(),
        });
        assert_eq!(spy.0.lock().expect("spy lock").len(), 1);
        store.set_live_sink(None);
        assert!(RecorderStore::live_sink(&clone).is_none());
    }
}
