//! Postgres conformance and concurrency tests for [`ServerStore`](htui_core::store::ServerStore) (MOD-47 M1).
#![cfg(feature = "test-support")]

use chrono::{Duration, Utc};
use htui_core::model::{EnrolWorkerRequest, EnrolmentTokenId, NewEnrolmentToken, OsFamily};
use htui_core::store::server::conformance::{SERVER_CASES, run_server_case};
use htui_core::store::{ServerStore, WriteStore};
use htui_store::testkit as common;

#[tokio::test]
async fn server_cases_pass_on_pg() {
    for name in SERVER_CASES {
        // `demo_db`: MOD-47 M3's probe case names the fixture's agent and box.
        let Some(db) = Box::pin(common::demo_db()).await else {
            return;
        };
        Box::pin(run_server_case(name, &db.store)).await;
        db.drop_db().await;
    }
}

#[tokio::test]
async fn concurrent_redemption_allows_exactly_one_winner() {
    let Some(db) = common::fresh_db().await else {
        return;
    };
    let actor = db.store.boxes().await.expect("boxes")[0].row.user_id;
    let token_hash = "12".repeat(32);
    db.store
        .create_enrolment_token(NewEnrolmentToken {
            id: EnrolmentTokenId::new(),
            token_hash: token_hash.clone(),
            label: "race".to_owned(),
            expires_at: Utc::now() + Duration::hours(1),
            created_by: actor,
        })
        .await
        .expect("create token");

    let req1 = EnrolWorkerRequest {
        token_hash: token_hash.clone(),
        worker_key_hash: "ab".repeat(32),
        hostname: "racer-1".to_owned(),
        os_family: OsFamily::Linux,
        os_version: "24.04".to_owned(),
        arch: "x86_64".to_owned(),
        cpu: "x86_64".to_owned(),
        ram_mb: Some(8192),
        gpu_present: false,
        gpu_vendor: None,
        htui_version: "0.2.0".to_owned(),
        target_name: Some("race-target".to_owned()),
        machine_fingerprint: None,
    };
    let mut req2 = req1.clone();
    req2.worker_key_hash = "cd".repeat(32);
    req2.hostname = "racer-2".to_owned();

    let (r1, r2) = tokio::join!(
        db.store.redeem_enrolment_token(req1),
        db.store.redeem_enrolment_token(req2)
    );
    let successes = usize::from(r1.is_ok()) + usize::from(r2.is_ok());
    let failures = usize::from(r1.is_err()) + usize::from(r2.is_err());
    assert_eq!(successes, 1, "exactly one concurrent redeemer wins");
    assert_eq!(failures, 1, "the losing redeemer is refused");
    assert_eq!(
        db.store
            .list_enrolled_workers()
            .await
            .expect("list workers")
            .len(),
        1
    );

    db.drop_db().await;
}
