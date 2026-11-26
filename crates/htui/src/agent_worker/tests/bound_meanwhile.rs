//! A target another box bound between a probe's platform check and its own bind.

use super::super::bound_meanwhile;
use htui_core::fixtures::ids;
use htui_core::model::{BoxId, NewRemoteBox, NewTarget, OsFamily, Target, TargetId, TargetKind};
use htui_core::store::traits::target_bound_elsewhere;
use htui_core::store::{MemStore, ReadStore as _, StoreError, WriteStore as _};
use serde_json::json;

/// An ssh target, unbound.
async fn unbound(store: &MemStore) -> Target {
    store
        .create_target(NewTarget {
            id: TargetId::new(),
            name: "devbox".to_owned(),
            kind: TargetKind::Ssh,
            locator: json!({ "host": "devbox" }),
        })
        .await
        .expect("an ssh target")
}

/// `target` bound by this box to a new remote box: the target and that box's id.
async fn bound(store: &MemStore, target: &Target) -> (Target, BoxId) {
    let attached = store
        .bind_remote_box(NewRemoteBox {
            id: BoxId::new(),
            owner: ids::BOX,
            hostname: "dev-remote".to_owned(),
            os_family: OsFamily::Linux,
            target: target.id,
        })
        .await
        .expect("bound");
    (attached.target, attached.child.id)
}

/// The refusal a second bind gets, from the store itself.
async fn second_bind(store: &MemStore, target: &Target) -> StoreError {
    store
        .bind_remote_box(NewRemoteBox {
            id: BoxId::new(),
            owner: ids::BOX,
            hostname: "dev-remote-2".to_owned(),
            os_family: OsFamily::Linux,
            target: target.id,
        })
        .await
        .expect_err("a bound target is not bound twice")
}

/// The target another box bound between this probe's platform check and its bind: the
/// probe goes on against that box.
#[tokio::test]
async fn a_target_bound_meanwhile_is_probed_on_its_box() {
    let store = MemStore::demo();
    let target = unbound(&store).await;
    let (_, remote) = bound(&store, &target).await;
    let refused = second_bind(&store, &target).await;
    assert!(
        refused
            .to_string()
            .contains(&target_bound_elsewhere("devbox", remote)),
        "{refused}"
    );
    let reread = store.target(target.id).await.expect("the target");
    let goes_on = bound_meanwhile(refused, reread).expect("the probe goes on");
    assert_eq!(goes_on.box_id, Some(remote));
}

/// A refusal while the target is still unbound, or retired since, stays the answer.
#[tokio::test]
async fn an_unbound_or_retired_target_keeps_the_refusal() {
    let store = MemStore::demo();
    let target = unbound(&store).await;
    let refused = StoreError::Constraint("refused".to_owned());
    let reread = store.target(target.id).await.expect("the target");
    assert_eq!(
        bound_meanwhile(refused, reread)
            .expect_err("still unbound")
            .to_string(),
        StoreError::Constraint("refused".to_owned()).to_string()
    );

    let (mut retired, _) = bound(&store, &target).await;
    retired.retired_at = Some(chrono::Utc::now());
    let refused = StoreError::Constraint("refused".to_owned());
    assert!(bound_meanwhile(refused, retired).is_err());
}
