//! MOD-47 M4 T2: the Postgres half of the live relay ticket (`0068_live_relay_ticket.sql`):
//! atomic redeem, the table's five-minute CHECK, the prune on mint, the box cascade, and that no
//! hint is sent. Every case takes a `fresh_db()`; with `HTUI_TEST_DATABASE_URL` unset it prints
//! `common::SKIP` and passes.
#![cfg(feature = "test-support")]

use std::time::Duration;

use htui_core::model::{BoxId, LiveTicketId, NewLiveTicket};
use htui_core::store::{LiveTicketStore as _, ServerStore as _};
use htui_store::testkit as common;
use htui_store::{HintListener, hints};

fn new_ticket(hash: &str, box_id: BoxId, ttl_seconds: u32) -> NewLiveTicket {
    NewLiveTicket {
        id: LiveTicketId::new(),
        ticket_hash: hash.to_owned(),
        box_id,
        ttl_seconds,
    }
}

#[tokio::test]
async fn concurrent_redeems_of_one_ticket_give_one_winner() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let hash = "5a".repeat(32);
    db.store
        .mint_live_ticket(new_ticket(&hash, db.store.this_box(), 60))
        .await
        .expect("mint");

    let mut tasks = Vec::new();
    for _ in 0..8 {
        let store = db.store.clone();
        let hash = hash.clone();
        tasks.push(tokio::spawn(async move {
            store.redeem_live_ticket(&hash).await
        }));
    }
    let mut winners = 0;
    for task in tasks {
        if task.await.expect("join").expect("redeem").is_some() {
            winners += 1;
        }
    }
    assert_eq!(winners, 1, "exactly one concurrent redeem wins");
    db.drop_db().await;
}

#[tokio::test]
async fn a_ttl_over_five_minutes_is_refused_by_the_table() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let refused = sqlx::query(
        "INSERT INTO live_relay_ticket (id, ticket_hash, box_id, expires_at) \
         VALUES ($1, $2, $3, now() + interval '301 seconds')",
    )
    .bind(LiveTicketId::new().as_uuid())
    .bind("6b".repeat(32))
    .bind(db.store.this_box().as_uuid())
    .execute(&db.pool)
    .await
    .expect_err("301 seconds is over the CHECK");
    match refused {
        sqlx::Error::Database(err) => {
            assert_eq!(err.constraint(), Some("chk_live_relay_ticket_ttl"));
        }
        other => panic!("expected a database refusal, got {other:?}"),
    }
    sqlx::query(
        "INSERT INTO live_relay_ticket (id, ticket_hash, box_id, expires_at) \
         VALUES ($1, $2, $3, now() + interval '300 seconds')",
    )
    .bind(LiveTicketId::new().as_uuid())
    .bind("6c".repeat(32))
    .bind(db.store.this_box().as_uuid())
    .execute(&db.pool)
    .await
    .expect("300 seconds is the longest");
    db.drop_db().await;
}

#[tokio::test]
async fn a_mint_prunes_tickets_expired_over_an_hour_ago() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let old = LiveTicketId::new();
    let recent = LiveTicketId::new();
    for (id, hash, created) in [
        (old, "7a".repeat(32), "3 hours"),
        (recent, "7b".repeat(32), "31 minutes"),
    ] {
        sqlx::query(
            "INSERT INTO live_relay_ticket (id, ticket_hash, box_id, created_at, expires_at) \
             VALUES ($1, $2, $3, now() - $4::interval, now() - $4::interval + interval '1 minute')",
        )
        .bind(id.as_uuid())
        .bind(hash)
        .bind(db.store.this_box().as_uuid())
        .bind(created)
        .execute(&db.pool)
        .await
        .expect("plant a backdated ticket");
    }

    let minted = new_ticket(&"7c".repeat(32), db.store.this_box(), 60);
    let minted_id = minted.id;
    db.store.mint_live_ticket(minted).await.expect("mint");

    let left: Vec<uuid::Uuid> =
        sqlx::query_scalar("SELECT id FROM live_relay_ticket ORDER BY created_at")
            .fetch_all(&db.pool)
            .await
            .expect("read the tickets");
    assert_eq!(
        left,
        vec![recent.as_uuid(), minted_id.as_uuid()],
        "the ticket expired three hours ago is gone; the one expired half an hour ago stays"
    );
    db.drop_db().await;
}

#[tokio::test]
async fn deleting_the_box_deletes_its_tickets() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let other = BoxId::new();
    sqlx::query(
        "INSERT INTO box (id, user_id, hostname, os_family, os_version, arch, htui_version, \
                          machine_fingerprint) \
         VALUES ($1, (SELECT id FROM app_user ORDER BY created_at, id LIMIT 1), 'ticket-box', \
                 'linux', '', 'x86_64', '0.0.0', repeat('b', 64))",
    )
    .bind(other.as_uuid())
    .execute(&db.pool)
    .await
    .expect("plant a box");
    db.store
        .mint_live_ticket(new_ticket(&"8a".repeat(32), other, 60))
        .await
        .expect("mint for the planted box");
    db.store
        .mint_live_ticket(new_ticket(&"8b".repeat(32), db.store.this_box(), 60))
        .await
        .expect("mint for this box");

    sqlx::query("DELETE FROM box WHERE id = $1")
        .bind(other.as_uuid())
        .execute(&db.pool)
        .await
        .expect("delete the box");
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM live_relay_ticket")
        .fetch_one(&db.pool)
        .await
        .expect("count");
    assert_eq!(left, 1, "only the other box's ticket is left");
    db.drop_db().await;
}

#[tokio::test]
async fn no_hint_is_sent_for_a_ticket() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let mut listener = HintListener::connect(&db.store, hints::HINT_PROBE)
        .await
        .expect("listen");
    let hash = "9a".repeat(32);
    db.store
        .mint_live_ticket(new_ticket(&hash, db.store.this_box(), 60))
        .await
        .expect("mint");
    assert!(
        db.store
            .redeem_live_ticket(&hash)
            .await
            .expect("redeem")
            .is_some()
    );
    if let Ok(heard) = tokio::time::timeout(Duration::from_millis(500), listener.next()).await {
        panic!("a ticket mint and redeem send nothing, heard {heard:?}");
    }
    db.drop_db().await;
}
