//! MOD-131 M1 T2 (plan P1): an `ssh` target's locator, `htui_agent::ssh::SshLocator`.
#![cfg(feature = "test-support")]

use chrono::Utc;
use htui_agent::ssh::{SshDest, SshLocator, ssh_host_refused, ssh_port_refused, ssh_user_refused};
use htui_core::model::{Target, TargetId, TargetKind};
use serde_json::json;
use uuid::Uuid;

fn target(locator: serde_json::Value) -> Target {
    let now = Utc::now();
    Target {
        id: TargetId::from_uuid(Uuid::from_u128(0x5)),
        name: "build-host".to_owned(),
        kind: TargetKind::Ssh,
        locator,
        box_id: None,
        probed_at: None,
        probed_by: None,
        probe_error: None,
        image_digest: None,
        retired_at: None,
        created_at: now,
        updated_at: now,
    }
}

#[test]
fn a_locator_round_trips_through_its_stored_value() {
    let full = SshLocator::new("build.example.org", Some("dev"), Some(2222)).expect("valid");
    assert_eq!(
        full.to_value(),
        json!({"host": "build.example.org", "user": "dev", "port": 2222})
    );
    assert_eq!(SshLocator::of(&target(full.to_value())), Ok(full.clone()));

    // An alias from the person's own ssh config, nothing else: absent keys, not nulls.
    let bare = SshLocator::new("devbox", None, None).expect("valid");
    assert_eq!(bare.to_value(), json!({"host": "devbox"}));
    assert_eq!(SshLocator::of(&target(bare.to_value())), Ok(bare.clone()));

    let dest = SshDest::from(&full);
    assert_eq!(dest.host, "build.example.org");
    assert_eq!(dest.user.as_deref(), Some("dev"));
    assert_eq!(dest.port, Some(2222));
    assert!(dest.to_string().contains("dev@build.example.org"), "{dest}");
    assert!(dest.to_string().contains("2222"), "{dest}");
    assert_eq!(SshDest::from(&bare).to_string(), "devbox");
}

#[test]
fn a_host_is_what_follows_ssh() {
    for host in ["h", "10.0.0.1", "::1", "my-alias_2", &"a".repeat(255)] {
        assert!(SshLocator::new(host, None, None).is_ok(), "{host:?}");
    }
    for host in [
        String::new(),
        "a".repeat(256),
        "two words".to_owned(),
        "tab\there".to_owned(),
        "line\nbreak".to_owned(),
        "esc\u{1b}[2J".to_owned(),
        "-oProxyCommand=evil".to_owned(),
    ] {
        assert_eq!(
            SshLocator::new(&host, None, None),
            Err(ssh_host_refused(&host)),
            "{host:?}"
        );
    }
    // The sentence escapes what it quotes.
    assert!(ssh_host_refused("esc\u{1b}x").contains("\\u{1b}"));
}

#[test]
fn a_user_is_a_host_without_an_at() {
    assert!(SshLocator::new("h", Some("dev.ops-1"), None).is_ok());
    for user in ["", "a b", "-l", "dev@evil", "x\ny", &"u".repeat(256)] {
        assert_eq!(
            SshLocator::new("h", Some(user), None),
            Err(ssh_user_refused(user)),
            "{user:?}"
        );
    }
}

/// The host and the user reach the remote login shell's line through ssh's own parsing (and a
/// `ProxyCommand`'s `%h`/`%r`), so they hold no shell metacharacter at all (plan P1).
#[test]
fn a_host_and_a_user_hold_no_shell_metacharacter() {
    for host in [
        "build.example.org",
        "[::1]",
        "fe80::1%eth0",
        "[fe80::1%eth0]",
        "a.b-c_d:22",
        "UPPER9",
    ] {
        assert!(SshLocator::new(host, None, None).is_ok(), "{host:?}");
    }
    for host in [
        "h;id",
        "h$x",
        "h`id`",
        "h'x",
        "h\"x",
        "h|x",
        "h&x",
        "h(x)",
        "h<x>",
        "h*",
        "h?",
        "h\\x",
        "h~",
        "h/x",
        "h=x",
        "h,x",
        "h+x",
        "h#x",
        "h!x",
        "h{x}",
        "u@h",
        "ünïcødé",
        "-h",
    ] {
        assert_eq!(
            SshLocator::new(host, None, None),
            Err(ssh_host_refused(host)),
            "{host:?}"
        );
    }
    for user in ["dev", "dev.ops-1", "dev_2", "D"] {
        assert!(SshLocator::new("h", Some(user), None).is_ok(), "{user:?}");
    }
    for user in [
        "o'neil", "d$v", "d;v", "d`v`", "d\"v", "d:v", "d%v", "d[v]", "d/v", "d\\v", "dév", "-dev",
        "d v",
    ] {
        assert_eq!(
            SshLocator::new("h", Some(user), None),
            Err(ssh_user_refused(user)),
            "{user:?}"
        );
    }
    // A stored locator is held to the same characters.
    assert_eq!(
        SshLocator::of(&target(json!({"host": "h;id"}))),
        Err(ssh_host_refused("h;id"))
    );
    assert_eq!(
        SshLocator::of(&target(json!({"host": "h", "user": "a$b"}))),
        Err(ssh_user_refused("a$b"))
    );
}

#[test]
fn a_port_is_one_to_65535() {
    assert!(SshLocator::new("h", None, Some(1)).is_ok());
    assert!(SshLocator::new("h", None, Some(65535)).is_ok());
    assert_eq!(
        SshLocator::new("h", None, Some(0)),
        Err(ssh_port_refused("0"))
    );
}

#[test]
fn a_stored_locator_is_validated_as_it_is_read() {
    assert_eq!(
        SshLocator::of(&target(json!({}))),
        Err(ssh_host_refused(""))
    );
    assert_eq!(
        SshLocator::of(&target(json!({"host": 7}))),
        Err(ssh_host_refused("7"))
    );
    assert_eq!(
        SshLocator::of(&target(json!({"host": "-x"}))),
        Err(ssh_host_refused("-x"))
    );
    assert_eq!(
        SshLocator::of(&target(json!({"host": "h", "user": 1}))),
        Err(ssh_user_refused("1"))
    );
    assert_eq!(
        SshLocator::of(&target(json!({"host": "h", "port": 70000}))),
        Err(ssh_port_refused("70000"))
    );
    assert_eq!(
        SshLocator::of(&target(json!({"host": "h", "port": "22"}))),
        Err(ssh_port_refused("\"22\""))
    );
    assert_eq!(
        SshLocator::of(&target(json!({"host": "h", "port": 0}))),
        Err(ssh_port_refused("0"))
    );
    // Nulls read as absent.
    assert_eq!(
        SshLocator::of(&target(json!({"host": "h", "user": null, "port": null}))),
        SshLocator::new("h", None, None)
    );
}
