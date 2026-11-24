//! Component passwords in the keyring (MOD-117 M3 D5, T2b).
//!
//! A workspace instance's password (or an unbound owner's) lives in the OS keyring under service
//! `htui`, user `component-password/<workspace uuid>/<service>`. Every case runs on the
//! `test-support` fake: none of them may open the developer's keyring.
#![cfg(feature = "test-support")]

use htui_core::model::WorkspaceId;
use htui_store::{secret, testkit};

#[tokio::test]
async fn a_component_password_round_trips() {
    let _keyring = testkit::mock_keyring().await;
    let workspace = WorkspaceId::new();

    assert!(
        secret::get_component_password(workspace, "db")
            .expect("read an empty slot")
            .is_none(),
        "nothing is stored yet"
    );
    secret::set_component_password(workspace, "db", "0123abcd").expect("store");
    let read = secret::get_component_password(workspace, "db").expect("read");
    assert_eq!(read.as_deref().map(String::as_str), Some("0123abcd"));

    let user = secret::component_password_user(workspace, "db");
    assert_eq!(user, format!("component-password/{workspace}/db"));
    assert!(user.starts_with(secret::COMPONENT_PASSWORD_PREFIX));
    assert_eq!(
        testkit::fake_component_passwords()
            .get(&user)
            .map(String::as_str),
        Some("0123abcd"),
        "the fake keys the entry by its keyring user"
    );
}

#[tokio::test]
async fn two_services_and_workspaces_are_separate_entries() {
    let _keyring = testkit::mock_keyring().await;
    let first = WorkspaceId::new();
    let second = WorkspaceId::new();

    secret::set_component_password(first, "db", "first-db").expect("store");
    secret::set_component_password(first, "cache", "first-cache").expect("store");
    secret::set_component_password(second, "db", "second-db").expect("store");

    let read = |workspace, service| {
        secret::get_component_password(workspace, service)
            .expect("read")
            .map(|password| password.to_string())
    };
    assert_eq!(read(first, "db").as_deref(), Some("first-db"));
    assert_eq!(read(first, "cache").as_deref(), Some("first-cache"));
    assert_eq!(read(second, "db").as_deref(), Some("second-db"));
    assert_eq!(read(second, "cache"), None);
    assert_eq!(testkit::fake_component_passwords().len(), 3);
}

#[tokio::test]
async fn an_empty_entry_reads_none() {
    let _keyring = testkit::mock_keyring().await;
    let workspace = WorkspaceId::new();

    secret::set_component_password(workspace, "db", "  ").expect("store a blank");
    assert!(
        secret::get_component_password(workspace, "db")
            .expect("read")
            .is_none(),
        "a blank entry reads as none, as every keyring entry"
    );
}

#[tokio::test]
async fn a_broken_keyring_is_an_error_not_none() {
    let _keyring = testkit::mock_keyring_broken().await;
    let workspace = WorkspaceId::new();
    let user = secret::component_password_user(workspace, "db");

    let read = secret::get_component_password(workspace, "db")
        .expect_err("a broken keyring is not an empty one");
    let text = read.to_string();
    assert!(text.contains("cannot read"), "{text}");
    assert!(text.contains(&format!("htui/{user}")), "{text}");
    assert!(text.contains(testkit::BROKEN_KEYRING), "{text}");

    let write = secret::set_component_password(workspace, "db", "secret-value")
        .expect_err("a broken keyring refuses the write");
    let text = write.to_string();
    assert!(text.contains("cannot store"), "{text}");
    assert!(
        !text.contains("secret-value"),
        "no value in the error: {text}"
    );
}

#[tokio::test]
async fn refuse_store_fails_the_write() {
    let _keyring = testkit::mock_keyring().await;
    let workspace = WorkspaceId::new();
    let other = WorkspaceId::new();
    secret::set_component_password(workspace, "db", "kept").expect("store");

    testkit::refuse_fake_store(&secret::component_password_user(workspace, "db"));
    let err = secret::set_component_password(workspace, "db", "replacement")
        .expect_err("the refused user's store fails");
    let text = err.to_string();
    assert!(text.contains("cannot store"), "{text}");
    assert!(
        !text.contains("replacement"),
        "no value in the error: {text}"
    );
    assert_eq!(
        secret::get_component_password(workspace, "db")
            .expect("read")
            .as_deref()
            .map(String::as_str),
        Some("kept"),
        "a refused write changes nothing"
    );

    secret::set_component_password(other, "db", "other").expect("another user still stores");
    assert_eq!(testkit::fake_component_passwords().len(), 2);
}
