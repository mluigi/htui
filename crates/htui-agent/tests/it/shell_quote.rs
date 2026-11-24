//! MOD-131 M1 T2 (plan P3): `htui_agent::shell::quote`, the one POSIX quoting every remote
//! command string and docker's login command go through.
#![cfg(unix)]

use std::process::Command;

use htui_agent::shell::quote;

/// What `sh` makes of `word` once quoted: `printf %s <quoted>` run by `sh -c`.
fn through_sh(word: &str) -> String {
    let out = Command::new("sh")
        .arg("-c")
        .arg(format!("printf %s {}", quote(word)))
        .output()
        .expect("run sh");
    assert!(out.status.success(), "{word:?}: {out:?}");
    String::from_utf8(out.stdout).expect("utf-8")
}

#[test]
fn every_awkward_word_round_trips_through_sh() {
    for word in [
        "",
        "plain",
        "/usr/bin/git",
        "a b",
        "it's",
        "''",
        "\"double\"",
        "$HOME",
        "${x:-y}",
        "`id`",
        "$(id)",
        "back\\slash",
        "\\",
        "line\nbreak\n",
        "\n",
        "tab\there",
        "semi;colon && | > < * ? [ ] ~ # !",
        "-n",
        "%s",
        "ünïcødé",
    ] {
        assert_eq!(through_sh(word), word, "{word:?} as {}", quote(word));
    }
}

#[test]
fn a_plain_word_stays_bare_and_anything_else_is_single_quoted() {
    assert_eq!(quote("/usr/bin/docker"), "/usr/bin/docker");
    assert_eq!(quote("htui-runs/r/repo"), "htui-runs/r/repo");
    assert_eq!(quote("user@host:1=2+3,4%5"), "user@host:1=2+3,4%5");
    assert_eq!(quote("a b"), "'a b'");
    assert_eq!(quote("it's"), r"'it'\''s'");
    assert_eq!(quote(""), "''");
    assert_eq!(quote("$x"), "'$x'");
}
