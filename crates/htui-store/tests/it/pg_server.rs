//! Postgres conformance and concurrency tests for [`ServerStore`](htui_core::store::ServerStore) (MOD-47 M1).
#![cfg(feature = "test-support")]

use chrono::{Duration, Utc};
use htui_core::model::{
    AgentBox, BoxProbe, EnrolWorkerRequest, EnrolledProbeReport, EnrolmentTokenId,
    NewEnrolmentToken, OsFamily,
};
use htui_core::store::StoreError;
use htui_core::store::server::conformance::{
    LIVE_TICKET_CASES, SERVER_CASES, run_live_ticket_case, run_server_case,
};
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

/// MOD-47 M4 T2: the live relay ticket cases, each over a fresh database.
#[tokio::test]
async fn live_ticket_cases_pass_on_pg() {
    for name in LIVE_TICKET_CASES {
        let Some(db) = Box::pin(common::fresh_db()).await else {
            return;
        };
        Box::pin(run_live_ticket_case(name, &db.store)).await;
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

/// A probe that waits on a revoke in flight finds the credential gone and is refused: it never
/// clears the revoked marker the revoke left on the target.
#[tokio::test]
async fn a_probe_racing_a_revoke_does_not_clear_the_revoked_marker() {
    let Some(db) = Box::pin(common::demo_db()).await else {
        return;
    };
    let actor = db.store.boxes().await.expect("boxes")[0].row.user_id;
    let token_hash = "34".repeat(32);
    db.store
        .create_enrolment_token(NewEnrolmentToken {
            id: EnrolmentTokenId::new(),
            token_hash: token_hash.clone(),
            label: "probe-race".to_owned(),
            expires_at: Utc::now() + Duration::hours(1),
            created_by: actor,
        })
        .await
        .expect("create token");
    let worker = db
        .store
        .redeem_enrolment_token(EnrolWorkerRequest {
            token_hash,
            worker_key_hash: "ef".repeat(32),
            hostname: "probe-race-box".to_owned(),
            os_family: OsFamily::Linux,
            os_version: "24.04".to_owned(),
            arch: "x86_64".to_owned(),
            cpu: "x86_64".to_owned(),
            ram_mb: Some(8192),
            gpu_present: false,
            gpu_vendor: None,
            htui_version: "0.2.0".to_owned(),
            target_name: Some("probe-race-target".to_owned()),
            machine_fingerprint: None,
        })
        .await
        .expect("redeem");
    let report = EnrolledProbeReport {
        probe: BoxProbe {
            box_id: worker.box_id,
            os_version: "24.04".to_owned(),
            cpu: "test cpu".to_owned(),
            ram_mb: Some(8192),
            gpu_present: false,
            gpu_vendor: None,
            tools: Vec::new(),
            probed_tags: vec!["git".to_owned()],
            htui_version: "0.2.1".to_owned(),
            spec_digest: "77".repeat(32),
            probed_at: Utc::now(),
        },
        agents: Vec::<AgentBox>::new(),
        os_family: OsFamily::Linux,
        arch: "aarch64".to_owned(),
    };

    // A revoke in flight: the credential row is locked and revoked, not yet committed.
    let mut revoke = db.pool.begin().await.expect("begin the revoke");
    sqlx::query("UPDATE worker_credential SET revoked_at = now() WHERE id = $1")
        .bind(worker.credential_id.as_uuid())
        .execute(&mut *revoke)
        .await
        .expect("revoke the credential");
    let store = db.store.clone();
    let box_id = worker.box_id;
    let probe = tokio::spawn(async move { store.apply_enrolled_probe(box_id, &report).await });
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(!probe.is_finished(), "the probe waits for the revoke");
    sqlx::query("UPDATE target SET probe_error = 'worker credential revoked' WHERE id = $1")
        .bind(worker.target_id.as_uuid())
        .execute(&mut *revoke)
        .await
        .expect("mark the target");
    revoke.commit().await.expect("commit the revoke");

    let result = probe.await.expect("join the probe");
    assert!(
        matches!(result, Err(StoreError::Constraint(_))),
        "the probe is refused: {result:?}"
    );
    let marker: Option<String> = sqlx::query_scalar("SELECT probe_error FROM target WHERE id = $1")
        .bind(worker.target_id.as_uuid())
        .fetch_one(&db.pool)
        .await
        .expect("read the target");
    assert_eq!(marker.as_deref(), Some("worker credential revoked"));
    db.drop_db().await;
}
