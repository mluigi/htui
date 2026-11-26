//! Box-choice and container-attach refusals.

use super::*;

// ---- MOD-106 P4: an archived repo leaves box choices -----------------------------------------

/// MOD-106 P4: an archived repo leaves `box_choices`' default scope, so another machine is no
/// longer asked for a checkout of it. The conformance suite cannot reach this: no `WriteStore`
/// verb creates a second machine, so it is planted (as the refusal-6 case below plants one).
#[tokio::test]
async fn an_archived_repo_leaves_box_choices() {
    use crate::model::{ItemPatch, NewRepo, Vcs};
    use crate::store::UpdateOutcome;

    let store = MemStore::demo();
    let second = BoxId::new();
    let mut machine = store
        .box_row(ids::BOX)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture box");
    machine.id = second;
    machine.hostname = "second".to_owned();
    store.write(|state| {
        state.boxes.insert(second, machine);
    });
    let repo = |name: &str| NewRepo {
        id: RepoId::new(),
        project_id: ids::PROJECT_HTUI,
        name: name.to_owned(),
        vcs: Vcs::Git,
        remote_url: None,
        default_branch: Some("main".to_owned()),
        is_primary: false,
    };
    store.create_repo(repo("core")).await.expect("core");
    let old = store.create_repo(repo("old")).await.expect("old");
    let head = store
        .item(ids::HTUI_ANA_2)
        .await
        .expect("read")
        .expect("the fixture item");
    let patched = store
        .update_item(
            ids::HTUI_ANA_2,
            head.version,
            ItemPatch {
                touched_paths: Some(vec!["core:src/**".to_owned(), "old:src/**".to_owned()]),
                author_id: ids::USER,
                box_id: Some(ids::BOX),
                reason: "touches both".to_owned(),
                ..ItemPatch::default()
            },
        )
        .await
        .expect("update");
    assert!(matches!(patched, UpdateOutcome::Updated(_)), "{patched:?}");
    let asked = async || {
        let mut names = store
            .box_choices(ids::HTUI_ANA_2)
            .await
            .expect("box choices")
            .boxes
            .into_iter()
            .find(|choice| choice.box_id == second)
            .expect("the second machine is listed")
            .no_checkout;
        names.sort();
        names
    };
    assert_eq!(asked().await, vec!["core".to_owned(), "old".to_owned()]);
    store
        .archive_repo(old.id, old.updated_at, None)
        .await
        .expect("archive");
    assert_eq!(
        asked().await,
        vec!["core".to_owned()],
        "the archived repo is left out"
    );
}

// ---- MOD-130 M1 R1: a container under another machine (refusal 6) -------------------------

/// MOD-130 M1 R1 (blueprint B3, refusal 6): a stored container attached again under a second
/// machine is `box_not_a_child_of`, and writes nothing. The conformance case cannot reach this
/// arm: no `WriteStore` verb creates a machine, so the second one is planted.
#[tokio::test]
async fn a_container_attached_under_another_machine_is_refused() {
    use crate::model::{NewChildBox, NewTarget, TargetId, TargetKind};
    use crate::store::traits::box_not_a_child_of;

    let store = MemStore::demo();
    let second = BoxId::new();
    let mut machine = store
        .box_row(ids::BOX)
        .await
        .expect("MemStore never fails a read")
        .expect("the fixture box");
    machine.id = second;
    machine.hostname = "second".to_owned();
    store.write(|state| {
        state.boxes.insert(second, machine);
    });
    let target = |name: &str| NewTarget {
        id: TargetId::new(),
        name: name.to_owned(),
        kind: TargetKind::Docker,
        locator: serde_json::json!({}),
    };
    let docker = store
        .create_target(target("dev docker"))
        .await
        .expect("create");
    let spare = store
        .create_target(target("spare docker"))
        .await
        .expect("create");
    let child = BoxId::new();
    let attach = |parent: BoxId, target: TargetId| NewChildBox {
        id: child,
        parent,
        hostname: "dev-rust".to_owned(),
        target,
    };
    store
        .attach_child_box(attach(ids::BOX, docker.id))
        .await
        .expect("attach under the fixture machine");
    let before = store.boxes().await.expect("boxes");

    for target in [docker.id, spare.id] {
        let refused = store.attach_child_box(attach(second, target)).await;
        assert!(
            matches!(&refused, Err(StoreError::Constraint(m))
                if *m == box_not_a_child_of(child, second)),
            "{refused:?}"
        );
    }
    assert_eq!(
        store.boxes().await.expect("boxes"),
        before,
        "nothing written"
    );
    assert_eq!(
        store.target(spare.id).await.expect("read"),
        spare,
        "the spare target stays unbound"
    );
}
