//! Tests of `git`.
#![cfg(test)]

use std::ffi::OsStr;
use std::path::PathBuf;
use std::time::Duration;

use super::testkit::{commit_file, commit_removal, empty_repo, has_object, repo_with_one_commit};
use super::{
    CAPTURE_TAIL, Cli, DIFF_CAP, Exited, HeadBuffer, MIN_GIT, MergeAttempt, NameOnly, SCRUBBED_ENV,
    TailBuffer, ancestor_walk, cut_patch, is_lock_error, merge_walk, parse_name_only,
};
use crate::isolate::IsolateError;

/// MOD-132 P10: the transfer budget replaces the verb budget and nothing else.
/// MOD-132 R1b M4: an alternate holding the list separator, or starting with `"`, is
/// C-quoted as `git` reads it; any other is passed as it is.
#[test]
fn an_alternate_entry_is_quoted_only_when_it_must_be() {
    let sep = if cfg!(windows) { ';' } else { ':' };
    assert_eq!(
        super::alternate_entry(std::path::Path::new("/repo/.git/objects")),
        std::ffi::OsString::from("/repo/.git/objects")
    );
    assert_eq!(
        super::alternate_entry(std::path::Path::new(&format!("/a{sep}b/\\x\"y/objects"))),
        std::ffi::OsString::from(format!("\"/a{sep}b/\\\\x\\\"y/objects\""))
    );
    assert_eq!(
        super::alternate_entry(std::path::Path::new("\"q/objects")),
        std::ffi::OsString::from("\"\\\"q/objects\"")
    );
}

#[test]
fn the_transfer_budget_is_fifteen_minutes() {
    let cli = Cli {
        binary: PathBuf::from("git"),
        version: MIN_GIT,
        budget: super::VERB_TIMEOUT,
        quarantine: None,
    };
    let long = cli.with_transfer_budget();
    assert_eq!(long.budget, super::TRANSFER_TIMEOUT);
    assert_eq!(super::TRANSFER_TIMEOUT, Duration::from_secs(900));
    assert_eq!(
        (long.binary(), long.version()),
        (cli.binary(), cli.version())
    );
}

/// An empty-tree commit on `parents` at `1600000000 + minute * 60`, written without moving any
/// reference: history shaped by hand, with commit times that grow the way real ones do.
fn commit_at(dir: &std::path::Path, parents: &[&str], minute: i64) -> String {
    let repo = gix::open(dir).expect("the repository opens");
    let time = format!("{} +0000", 1_600_000_000 + minute * 60);
    let who = gix::actor::SignatureRef {
        name: gix::bstr::BStr::new(b"htui test"),
        email: gix::bstr::BStr::new(b"test@localhost"),
        time: &time,
    };
    let parents: Vec<gix::ObjectId> = parents
        .iter()
        .map(|hex| gix::ObjectId::from_hex(hex.as_bytes()).expect("a hex object id"))
        .collect();
    let tree = gix::ObjectId::empty_tree(gix::hash::Kind::Sha1);
    repo.new_commit_as(who, who, format!("minute {minute}"), tree, parents)
        .expect("the commit is written")
        .id
        .to_hex()
        .to_string()
}

/// An empty-tree commit on `parents` with `message`, written through `HEAD`: gix's
/// `commit_as` expects `HEAD`'s branch to sit on the first parent (`MustExistAndMatch`,
/// `gix-0.87.1/src/repository/object.rs:423-431`) and moves it to the new commit.
fn commit_on_head(dir: &std::path::Path, parents: &[&str], message: &str) -> String {
    let repo = gix::open(dir).expect("the repository opens");
    let who = gix::actor::SignatureRef {
        name: gix::bstr::BStr::new(b"htui test"),
        email: gix::bstr::BStr::new(b"test@localhost"),
        time: "1600009000 +0000",
    };
    let parents: Vec<gix::ObjectId> = parents
        .iter()
        .map(|hex| gix::ObjectId::from_hex(hex.as_bytes()).expect("a hex object id"))
        .collect();
    let tree = gix::ObjectId::empty_tree(gix::hash::Kind::Sha1);
    repo.commit_as(who, who, "HEAD", message, tree, parents)
        .expect("the commit is written and HEAD moves")
        .detach()
        .to_hex()
        .to_string()
}

/// MOD-9 D119 test support: one `git` verb in `repo`, with the child environment scrubbed as
/// [`Cli`]'s own is and a fixed identity, for the renames and removals `testkit::commit_file`
/// cannot make.
fn git_in(git: &Cli, repo: &std::path::Path, args: &[&OsStr]) {
    let mut command = std::process::Command::new(git.binary());
    command.current_dir(repo);
    for key in SCRUBBED_ENV {
        command.env_remove(key);
    }
    let status = command
        .args([
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "core.hooksPath=/dev/null",
        ])
        .args(args)
        .status()
        .expect("git runs");
    assert!(
        status.success(),
        "git {args:?} failed in {}",
        repo.display()
    );
}

/// A `sh` script that answers `--version` like `git` does, marked executable.
#[cfg(unix)]
fn fake_git(dir: &std::path::Path, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;

    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("the script is written");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755))
        .expect("the script is executable");
    path
}

/// The real `git` when this box has one, and a script that claims to be 2.43.0 when it does
/// not: this test reads the child environment, which does not depend on the binary.
#[cfg(unix)]
fn usable_or_fake(dir: &tempfile::TempDir) -> Cli {
    Cli::locate().unwrap_or_else(|_| {
        let binary = fake_git(dir.path(), "any-git", "echo 'git version 2.43.0'; exit 0");
        Cli::probe(binary).expect("the script answers --version")
    })
}

mod diff;
mod history;
mod network;
mod process;
mod refs;
mod status;
mod worktrees;
