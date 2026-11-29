//! Shared conformance suite for [`ServerStore`] across `MemStore` and `PgStore` (MOD-47 M1).

use std::future::Future;

use chrono::{Duration, Utc};
use serde_json::json;

use crate::model::{
    BoxId, EnrolWorkerRequest, EnrolmentTokenId, Executor, NewEnrolmentToken, OsFamily, StepId,
    TargetKind, UserId, WorkerCredentialId, enrolment_field_nul, enrolment_hostname_empty,
    enrolment_token_consumed, enrolment_token_expired, enrolment_token_invalid,
    enrolment_token_revoked, invalid_sha256_hash,
};
use crate::store::{ServerStore, StoreError, WriteStore};

/// Every [`ServerStore`] conformance case name.
pub const SERVER_CASES: &[&str] = &[
    "create_and_list_enrolment_tokens",
    "revoke_unused_enrolment_token_and_reject_unknown",
    "cannot_revoke_consumed_enrolment_token",
    "redeem_mints_box_enrolled_target_and_credential",
    "redeem_disambiguates_duplicate_target_name",
    "redeem_rejects_replay_and_writes_nothing",
    "redeem_rejects_expired_token",
    "redeem_rejects_revoked_token",
    "redeem_rejects_unknown_token",
    "redeem_rejects_malformed_hashes_and_blank_hostname",
    "authenticate_active_updates_last_used_and_last_seen",
    "authenticate_rejects_unknown_and_malformed_hash",
    "revoke_credential_and_revoke_box_credentials_block_auth",
    "is_credential_active_and_touch_enrolled_box",
];

/// Runs a single named [`ServerStore`] conformance case.
///
/// # Panics
///
/// Panics on the first failed assertion or an unknown `name`.
pub async fn run_server_case<S>(name: &str, store: &S)
where
    S: ServerStore + WriteStore,
{
    match name {
        "create_and_list_enrolment_tokens" => create_and_list_enrolment_tokens(store).await,
        "revoke_unused_enrolment_token_and_reject_unknown" => {
            revoke_unused_enrolment_token_and_reject_unknown(store).await;
        }
        "cannot_revoke_consumed_enrolment_token" => {
            cannot_revoke_consumed_enrolment_token(store).await;
        }
        "redeem_mints_box_enrolled_target_and_credential" => {
            redeem_mints_box_enrolled_target_and_credential(store).await;
        }
        "redeem_disambiguates_duplicate_target_name" => {
            redeem_disambiguates_duplicate_target_name(store).await;
        }
        "redeem_rejects_replay_and_writes_nothing" => {
            redeem_rejects_replay_and_writes_nothing(store).await;
        }
        "redeem_rejects_expired_token" => redeem_rejects_expired_token(store).await,
        "redeem_rejects_revoked_token" => redeem_rejects_revoked_token(store).await,
        "redeem_rejects_unknown_token" => redeem_rejects_unknown_token(store).await,
        "redeem_rejects_malformed_hashes_and_blank_hostname" => {
            redeem_rejects_malformed_hashes_and_blank_hostname(store).await;
        }
        "authenticate_active_updates_last_used_and_last_seen" => {
            authenticate_active_updates_last_used_and_last_seen(store).await;
        }
        "authenticate_rejects_unknown_and_malformed_hash" => {
            authenticate_rejects_unknown_and_malformed_hash(store).await;
        }
        "revoke_credential_and_revoke_box_credentials_block_auth" => {
            revoke_credential_and_revoke_box_credentials_block_auth(store).await;
        }
        "is_credential_active_and_touch_enrolled_box" => {
            is_credential_active_and_touch_enrolled_box(store).await;
        }
        other => panic!("unknown server case `{other}`; SERVER_CASES and run_server_case disagree"),
    }
}

/// Runs every case in [`SERVER_CASES`], each against a fresh store from `make`.
///
/// # Panics
///
/// Panics on the first failed assertion.
pub async fn run_all_server<S, F, Fut>(make: F)
where
    S: ServerStore + WriteStore,
    F: Fn() -> Fut,
    Fut: Future<Output = S>,
{
    for name in SERVER_CASES {
        run_server_case(name, &make().await).await;
    }
}

fn hex_digest(byte: u8) -> String {
    format!("{byte:02x}").repeat(32)
}

async fn actor_of<S: WriteStore>(store: &S) -> UserId {
    store
        .boxes()
        .await
        .expect("list boxes for actor")
        .into_iter()
        .next()
        .expect("store fixture must contain at least one registered box")
        .row
        .user_id
}

fn enrol_req(token_hash: String, key_hash: String, hostname: &str) -> EnrolWorkerRequest {
    EnrolWorkerRequest {
        token_hash,
        worker_key_hash: key_hash,
        hostname: hostname.to_owned(),
        os_family: OsFamily::Linux,
        os_version: "24.04".to_owned(),
        arch: "x86_64".to_owned(),
        cpu: "x86_64".to_owned(),
        ram_mb: Some(16_384),
        gpu_present: false,
        gpu_vendor: None,
        htui_version: "0.2.0".to_owned(),
        target_name: None,
        machine_fingerprint: None,
    }
}

async fn create_and_list_enrolment_tokens<S: ServerStore + WriteStore>(store: &S) {
    let actor = actor_of(store).await;
    let id1 = EnrolmentTokenId::new();
    let id2 = EnrolmentTokenId::new();
    let expires_at = Utc::now() + Duration::hours(1);

    let r1 = store
        .create_enrolment_token(NewEnrolmentToken {
            id: id1,
            token_hash: hex_digest(0x11),
            label: "box-one".to_owned(),
            expires_at,
            created_by: actor,
        })
        .await
        .expect("create token 1");
    assert_eq!(r1.id, id1);
    assert_eq!(r1.label, "box-one");
    assert_eq!(r1.consumed_at, None);
    assert_eq!(r1.revoked_at, None);
    assert_eq!(r1.created_by, actor);

    let r2 = store
        .create_enrolment_token(NewEnrolmentToken {
            id: id2,
            token_hash: hex_digest(0x12),
            label: "box-two".to_owned(),
            expires_at,
            created_by: actor,
        })
        .await
        .expect("create token 2");
    assert_eq!(r2.id, id2);

    let listed = store.list_enrolment_tokens().await.expect("list tokens");
    assert_eq!(listed.len(), 2);
    assert!(listed.iter().any(|t| t.id == id1 && t.label == "box-one"));
    assert!(listed.iter().any(|t| t.id == id2 && t.label == "box-two"));
}

async fn revoke_unused_enrolment_token_and_reject_unknown<S: ServerStore + WriteStore>(store: &S) {
    let actor = actor_of(store).await;
    let id = EnrolmentTokenId::new();
    store
        .create_enrolment_token(NewEnrolmentToken {
            id,
            token_hash: hex_digest(0x21),
            label: "revocable".to_owned(),
            expires_at: Utc::now() + Duration::hours(1),
            created_by: actor,
        })
        .await
        .expect("create token");

    assert!(
        store
            .revoke_enrolment_token(id)
            .await
            .expect("first revoke"),
        "revoking an unused token returns true"
    );
    assert!(
        !store
            .revoke_enrolment_token(id)
            .await
            .expect("second revoke"),
        "revoking an already revoked token returns false"
    );

    let missing = EnrolmentTokenId::new();
    let err = store
        .revoke_enrolment_token(missing)
        .await
        .expect_err("unknown id returns NotFound");
    assert!(matches!(
        err,
        StoreError::NotFound {
            entity: "enrolment_token",
            ..
        }
    ));
}

async fn cannot_revoke_consumed_enrolment_token<S: ServerStore + WriteStore>(store: &S) {
    let actor = actor_of(store).await;
    let id = EnrolmentTokenId::new();
    let th = hex_digest(0x31);
    store
        .create_enrolment_token(NewEnrolmentToken {
            id,
            token_hash: th.clone(),
            label: "used".to_owned(),
            expires_at: Utc::now() + Duration::hours(1),
            created_by: actor,
        })
        .await
        .expect("create token");

    store
        .redeem_enrolment_token(enrol_req(th, hex_digest(0x32), "consumed-host"))
        .await
        .expect("redeem token");

    assert!(
        !store
            .revoke_enrolment_token(id)
            .await
            .expect("revoking consumed token returns false"),
        "a consumed token cannot be revoked"
    );
}

async fn redeem_mints_box_enrolled_target_and_credential<S: ServerStore + WriteStore>(store: &S) {
    let actor = actor_of(store).await;
    let token_id = EnrolmentTokenId::new();
    let th = hex_digest(0x41);
    let kh = hex_digest(0x42);

    store
        .create_enrolment_token(NewEnrolmentToken {
            id: token_id,
            token_hash: th.clone(),
            label: "nat-box".to_owned(),
            expires_at: Utc::now() + Duration::hours(1),
            created_by: actor,
        })
        .await
        .expect("create token");

    let mut req = enrol_req(th, kh, "worker-alpha");
    req.target_name = Some("nat-alpha".to_owned());
    req.machine_fingerprint = Some(hex_digest(0xaa));
    let enrolled = store.redeem_enrolment_token(req).await.expect("redeem");

    assert_eq!(enrolled.hostname, "worker-alpha");
    assert_eq!(enrolled.target_name, "nat-alpha");
    assert_eq!(enrolled.os_family, OsFamily::Linux);
    assert_eq!(enrolled.revoked_at, None);

    let boxes = store.boxes().await.expect("boxes");
    let bx = boxes
        .iter()
        .find(|b| b.row.id == enrolled.box_id)
        .expect("minted box exists");
    assert_eq!(bx.row.user_id, actor);
    assert_eq!(bx.row.settings, json!({ "executor": "worker" }));

    let targets = store.targets().await.expect("targets");
    let tgt = targets
        .iter()
        .find(|t| t.id == enrolled.target_id)
        .expect("minted target exists");
    assert_eq!(tgt.kind, TargetKind::Enrolled);
    assert_eq!(tgt.box_id, Some(enrolled.box_id));
    assert_eq!(tgt.name, "nat-alpha");

    let tokens = store.list_enrolment_tokens().await.expect("tokens");
    let tok = tokens.iter().find(|t| t.id == token_id).expect("token row");
    assert!(tok.consumed_at.is_some());
    assert_eq!(tok.consumed_by_box_id, Some(enrolled.box_id));
}

async fn redeem_disambiguates_duplicate_target_name<S: ServerStore + WriteStore>(store: &S) {
    let actor = actor_of(store).await;
    let th1 = hex_digest(0x51);
    let th2 = hex_digest(0x52);
    let expires_at = Utc::now() + Duration::hours(1);

    for (i, th) in [th1.clone(), th2.clone()].into_iter().enumerate() {
        store
            .create_enrolment_token(NewEnrolmentToken {
                id: EnrolmentTokenId::new(),
                token_hash: th,
                label: format!("dup-{i}"),
                expires_at,
                created_by: actor,
            })
            .await
            .expect("create token");
    }

    let first = store
        .redeem_enrolment_token(enrol_req(th1, hex_digest(0x53), "shared-host"))
        .await
        .expect("first redeem");
    let second = store
        .redeem_enrolment_token(enrol_req(th2, hex_digest(0x54), "shared-host"))
        .await
        .expect("second redeem");

    assert_eq!(first.target_name, "shared-host");
    assert_ne!(first.box_id, second.box_id);
    assert_ne!(first.target_id, second.target_id);
    assert!(
        second.target_name.starts_with("shared-host ("),
        "expected disambiguated name, got {}",
        second.target_name
    );
}

async fn redeem_rejects_replay_and_writes_nothing<S: ServerStore + WriteStore>(store: &S) {
    let actor = actor_of(store).await;
    let th = hex_digest(0x61);
    store
        .create_enrolment_token(NewEnrolmentToken {
            id: EnrolmentTokenId::new(),
            token_hash: th.clone(),
            label: "single-use".to_owned(),
            expires_at: Utc::now() + Duration::hours(1),
            created_by: actor,
        })
        .await
        .expect("create token");

    store
        .redeem_enrolment_token(enrol_req(th.clone(), hex_digest(0x62), "once-host"))
        .await
        .expect("first redeem succeeds");

    let boxes_before = store.boxes().await.expect("boxes before").len();
    let targets_before = store.targets().await.expect("targets before").len();
    let workers_before = store.list_enrolled_workers().await.expect("workers").len();

    let err = store
        .redeem_enrolment_token(enrol_req(th, hex_digest(0x63), "replay-host"))
        .await
        .expect_err("replay must fail");
    assert_eq!(
        err,
        StoreError::Constraint(enrolment_token_consumed().to_owned())
    );

    assert_eq!(
        store.boxes().await.expect("boxes after").len(),
        boxes_before
    );
    assert_eq!(
        store.targets().await.expect("targets after").len(),
        targets_before
    );
    assert_eq!(
        store
            .list_enrolled_workers()
            .await
            .expect("workers after")
            .len(),
        workers_before
    );
}

async fn redeem_rejects_expired_token<S: ServerStore + WriteStore>(store: &S) {
    let actor = actor_of(store).await;
    let th = hex_digest(0x71);
    store
        .create_enrolment_token(NewEnrolmentToken {
            id: EnrolmentTokenId::new(),
            token_hash: th.clone(),
            label: "expired".to_owned(),
            expires_at: Utc::now() - Duration::seconds(5),
            created_by: actor,
        })
        .await
        .expect("create expired token");

    let err = store
        .redeem_enrolment_token(enrol_req(th, hex_digest(0x72), "late-host"))
        .await
        .expect_err("expired token must fail");
    assert_eq!(
        err,
        StoreError::Constraint(enrolment_token_expired().to_owned())
    );
    assert!(
        store
            .list_enrolled_workers()
            .await
            .expect("list workers")
            .is_empty()
    );
}

async fn redeem_rejects_revoked_token<S: ServerStore + WriteStore>(store: &S) {
    let actor = actor_of(store).await;
    let id = EnrolmentTokenId::new();
    let th = hex_digest(0x81);
    store
        .create_enrolment_token(NewEnrolmentToken {
            id,
            token_hash: th.clone(),
            label: "revoked".to_owned(),
            expires_at: Utc::now() + Duration::hours(1),
            created_by: actor,
        })
        .await
        .expect("create token");
    assert!(store.revoke_enrolment_token(id).await.expect("revoke"));

    let err = store
        .redeem_enrolment_token(enrol_req(th, hex_digest(0x82), "revoked-host"))
        .await
        .expect_err("revoked token must fail");
    assert_eq!(
        err,
        StoreError::Constraint(enrolment_token_revoked().to_owned())
    );
}

async fn redeem_rejects_unknown_token<S: ServerStore + WriteStore>(store: &S) {
    let err = store
        .redeem_enrolment_token(enrol_req(hex_digest(0x91), hex_digest(0x92), "ghost"))
        .await
        .expect_err("unknown token must fail");
    assert_eq!(
        err,
        StoreError::Constraint(enrolment_token_invalid().to_owned())
    );
}

async fn redeem_rejects_malformed_hashes_and_blank_hostname<S: ServerStore + WriteStore>(
    store: &S,
) {
    let err_hash = store
        .redeem_enrolment_token(enrol_req("not-hex".to_owned(), hex_digest(0xa1), "ok"))
        .await
        .expect_err("bad token hash");
    assert_eq!(
        err_hash,
        StoreError::Constraint(invalid_sha256_hash().to_owned())
    );

    let err_key_hash = store
        .redeem_enrolment_token(enrol_req(hex_digest(0xa2), "UPPER".to_owned(), "ok"))
        .await
        .expect_err("bad worker key hash");
    assert_eq!(
        err_key_hash,
        StoreError::Constraint(invalid_sha256_hash().to_owned())
    );

    let err_host = store
        .redeem_enrolment_token(enrol_req(hex_digest(0xa3), hex_digest(0xa4), "   "))
        .await
        .expect_err("blank hostname");
    assert_eq!(
        err_host,
        StoreError::Constraint(enrolment_hostname_empty().to_owned())
    );

    let mut nul_req = enrol_req(hex_digest(0xa5), hex_digest(0xa6), "ok-host");
    nul_req.target_name = Some("bad\0target".to_owned());
    let err_nul = store
        .redeem_enrolment_token(nul_req)
        .await
        .expect_err("NUL byte in target_name must be rejected");
    assert_eq!(
        err_nul,
        StoreError::Constraint(enrolment_field_nul().to_owned())
    );
}

async fn authenticate_active_updates_last_used_and_last_seen<S: ServerStore + WriteStore>(
    store: &S,
) {
    let actor = actor_of(store).await;
    let th = hex_digest(0xb1);
    let kh = hex_digest(0xb2);
    store
        .create_enrolment_token(NewEnrolmentToken {
            id: EnrolmentTokenId::new(),
            token_hash: th.clone(),
            label: "auth-box".to_owned(),
            expires_at: Utc::now() + Duration::hours(1),
            created_by: actor,
        })
        .await
        .expect("create token");

    let enrolled = store
        .redeem_enrolment_token(enrol_req(th, kh.clone(), "auth-host"))
        .await
        .expect("redeem");
    assert_eq!(enrolled.last_used_at, None);

    let box_before = store
        .boxes()
        .await
        .expect("boxes before")
        .into_iter()
        .find(|b| b.row.id == enrolled.box_id)
        .expect("enrolled box");

    let authed = store
        .authenticate_worker(&kh)
        .await
        .expect("auth call")
        .expect("active credential authenticates");
    assert_eq!(authed.credential_id, enrolled.credential_id);
    assert_eq!(authed.box_id, enrolled.box_id);
    assert_eq!(authed.user_id, actor);
    assert_eq!(authed.hostname, "auth-host");

    let listed = store.list_enrolled_workers().await.expect("list workers");
    let worker = listed
        .iter()
        .find(|w| w.credential_id == enrolled.credential_id)
        .expect("listed worker");
    assert!(worker.last_used_at.is_some());

    let box_after = store
        .boxes()
        .await
        .expect("boxes after")
        .into_iter()
        .find(|b| b.row.id == enrolled.box_id)
        .expect("enrolled box after");
    assert!(box_after.row.last_seen_at >= box_before.row.last_seen_at);
}

async fn authenticate_rejects_unknown_and_malformed_hash<S: ServerStore + WriteStore>(store: &S) {
    assert_eq!(
        store
            .authenticate_worker(&hex_digest(0xc1))
            .await
            .expect("unknown key returns None"),
        None
    );

    let err = store
        .authenticate_worker("short")
        .await
        .expect_err("malformed hash returns Constraint");
    assert_eq!(
        err,
        StoreError::Constraint(invalid_sha256_hash().to_owned())
    );
}

async fn revoke_credential_and_revoke_box_credentials_block_auth<S: ServerStore + WriteStore>(
    store: &S,
) {
    let actor = actor_of(store).await;
    let th1 = hex_digest(0xd1);
    let kh1 = hex_digest(0xd2);
    let th2 = hex_digest(0xd3);
    let kh2 = hex_digest(0xd4);
    let expires_at = Utc::now() + Duration::hours(1);

    for (i, th) in [th1.clone(), th2.clone()].into_iter().enumerate() {
        store
            .create_enrolment_token(NewEnrolmentToken {
                id: EnrolmentTokenId::new(),
                token_hash: th,
                label: format!("rev-{i}"),
                expires_at,
                created_by: actor,
            })
            .await
            .expect("create token");
    }

    let w1 = store
        .redeem_enrolment_token(enrol_req(th1, kh1.clone(), "rev-one"))
        .await
        .expect("redeem 1");
    let w2 = store
        .redeem_enrolment_token(enrol_req(th2, kh2.clone(), "rev-two"))
        .await
        .expect("redeem 2");

    assert!(
        store
            .revoke_worker_credential(w1.credential_id)
            .await
            .expect("revoke cred 1")
    );
    assert!(
        !store
            .revoke_worker_credential(w1.credential_id)
            .await
            .expect("second revoke returns false")
    );
    assert_eq!(
        store.authenticate_worker(&kh1).await.expect("auth 1"),
        None,
        "revoked credential must stop authenticating immediately"
    );
    let err = store
        .revoke_worker_credential(WorkerCredentialId::new())
        .await
        .expect_err("unknown credential returns NotFound");
    assert!(matches!(
        err,
        StoreError::NotFound {
            entity: "worker_credential",
            ..
        }
    ));

    // Box-level revocation for w2
    assert_eq!(
        store
            .revoke_box_credentials(w2.box_id)
            .await
            .expect("revoke box 2"),
        1
    );
    assert_eq!(
        store
            .revoke_box_credentials(w2.box_id)
            .await
            .expect("repeat box revoke returns 0"),
        0
    );
    assert_eq!(
        store
            .revoke_box_credentials(BoxId::new())
            .await
            .expect("unknown box returns 0"),
        0
    );
    assert_eq!(
        store.authenticate_worker(&kh2).await.expect("auth 2"),
        None,
        "box-revoked credential must stop authenticating immediately"
    );
}

async fn is_credential_active_and_touch_enrolled_box<S: ServerStore + WriteStore>(store: &S) {
    let actor = actor_of(store).await;
    let th = hex_digest(0xe1);
    let kh = hex_digest(0xe2);
    store
        .create_enrolment_token(NewEnrolmentToken {
            id: EnrolmentTokenId::new(),
            token_hash: th.clone(),
            label: "active-touch".to_owned(),
            expires_at: Utc::now() + Duration::hours(1),
            created_by: actor,
        })
        .await
        .expect("create token");
    let w = store
        .redeem_enrolment_token(enrol_req(th, kh, "active-box"))
        .await
        .expect("redeem");

    assert!(
        store
            .is_credential_active(w.credential_id)
            .await
            .expect("active check")
    );
    assert!(
        !store
            .is_credential_active(WorkerCredentialId::new())
            .await
            .expect("unknown cred inactive")
    );
    assert!(
        store
            .touch_enrolled_box(w.box_id, &Executor::Worker)
            .await
            .expect("touch enrolled box")
    );
    assert!(
        !store
            .touch_enrolled_box(BoxId::new(), &Executor::Worker)
            .await
            .expect("touch unknown box false")
    );
    assert!(
        store
            .revoke_worker_credential(w.credential_id)
            .await
            .expect("revoke cred")
    );
    assert!(
        !store
            .is_credential_active(w.credential_id)
            .await
            .expect("revoked cred inactive")
    );
    assert_eq!(
        store
            .step_run(StepId::new())
            .await
            .expect("step_run unknown"),
        None
    );
}
