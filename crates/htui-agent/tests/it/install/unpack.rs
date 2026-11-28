//! Unpacking an archive: zip and tar.gz, hostile entries, symlinks and modes.

use super::*;

/// The `.zip` arm: the whole tree, the modes the archive declares, and a byte counter the progress
/// poller can read while the blocking thread runs.
#[tokio::test]
async fn a_zip_unpacks_the_whole_tree_and_counts_what_it_wrote() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let entries = tree();
    let archive = archive_file(tmp.path(), "demo.zip", &zip_bytes(&entries)).await;
    let into = tmp.path().join("unpacked");
    let written = std::sync::atomic::AtomicU64::new(0);

    htui_agent::install::archive::unpack(
        &archive,
        &into,
        ArchiveFormat::Zip,
        &CancellationToken::new(),
        &written,
    )
    .expect("the archive unpacks");

    assert_eq!(
        walk_relative(&into),
        vec!["bin/demo-server".to_owned(), "share/notice.txt".to_owned()],
        "an install is the whole tree: an adapter that ships a data file beside its binary needs \
         the data file"
    );
    assert_eq!(
        written.load(std::sync::atomic::Ordering::Relaxed),
        entries
            .iter()
            .map(|entry| entry.body.len() as u64)
            .sum::<u64>(),
        "the counter is what the progress poller reads while the blocking thread is running"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |name: &str| {
            std::fs::metadata(into.join(name))
                .expect("the entry")
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode("share/notice.txt"), 0o755, "the archive said 0755");
        assert_eq!(mode("bin/demo-server"), 0o644, "and it said 0644 here");
    }
}

/// The `.tar.gz` arm over the identical tree: same files, same modes, same counter. Nothing above
/// this module was told which of the two shapes it was handling.
#[tokio::test]
async fn the_tar_gz_twin_of_the_same_tree_unpacks_identically() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let entries = tree();
    let zipped = tmp.path().join("from-zip");
    let tarred = tmp.path().join("from-tar");
    let written = std::sync::atomic::AtomicU64::new(0);
    let cancel = CancellationToken::new();

    let zip = archive_file(tmp.path(), "demo.zip", &zip_bytes(&entries)).await;
    let tar = archive_file(tmp.path(), "demo.tar.gz", &tar_gz_bytes(&entries)).await;
    htui_agent::install::archive::unpack(&zip, &zipped, ArchiveFormat::Zip, &cancel, &written)
        .expect("the zip unpacks");
    htui_agent::install::archive::unpack(&tar, &tarred, ArchiveFormat::TarGz, &cancel, &written)
        .expect("the tarball unpacks");

    assert_eq!(walk_relative(&zipped), walk_relative(&tarred));
    for name in walk_relative(&tarred) {
        assert_eq!(
            std::fs::read(tarred.join(&name)).expect("the entry"),
            std::fs::read(zipped.join(&name)).expect("the entry"),
            "{name} differs between the two shapes"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |root: &Path| {
                std::fs::metadata(root.join(&name))
                    .expect("the entry")
                    .permissions()
                    .mode()
                    & 0o777
            };
            assert_eq!(mode(&tarred), mode(&zipped), "{name}'s mode differs");
        }
    }
}

/// Hazard H-16: an entry that climbs out of the staging tree is refused, in **both** shapes, by
/// this crate's own check.
///
/// The check is ours and not the archive crate's on purpose. `zip`'s `enclosed_name` and `tar`'s
/// `unpack_in` each have a rule, but the two rules are not the same rule, and one of them not
/// covering a case would be a write outside the tree — the one failure an installer must not have.
/// So the entry path is split on **both** separators and refused for an absolute prefix, a drive
/// letter or a `..`, exactly as `cmd_relative` does it.
#[tokio::test]
async fn an_entry_that_climbs_out_of_the_tree_is_refused_in_both_shapes() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let cancel = CancellationToken::new();
    let written = std::sync::atomic::AtomicU64::new(0);

    for (index, name) in ["../escape", "/etc/escape"].iter().enumerate() {
        let entries = vec![Entry {
            name,
            body: b"no\n",
            mode: 0o644,
        }];
        for (shape, format, bytes) in [
            ("zip", ArchiveFormat::Zip, zip_bytes(&entries)),
            ("tar", ArchiveFormat::TarGz, hostile_tar_gz_bytes(&entries)),
        ] {
            let archive = archive_file(tmp.path(), &format!("{shape}-{index}.bin"), &bytes).await;
            let into = tmp.path().join(format!("into-{shape}-{index}"));
            let error =
                htui_agent::install::archive::unpack(&archive, &into, format, &cancel, &written)
                    .expect_err("an entry that leaves the tree is not unpacked");

            assert!(
                matches!(&error, InstallError::Archive { message } if message.contains(name)),
                "the refusal has to name the entry it refused: {error:?}"
            );
            assert!(
                !tmp.path().join("escape").exists() && !into.join("escape").exists(),
                "nothing outside the staging tree may exist afterwards"
            );
        }
    }
}

/// Blueprint P-3 / hazard H-8: `JoinHandle::abort` does not stop a `spawn_blocking` thread, so the
/// unpack stops itself — it reads the token before every entry.
///
/// Without this, shutting the app down during a 2 GB unpack would leave a thread writing into
/// `.staging/` after the runtime that owned it is gone.
#[tokio::test]
async fn an_unpack_whose_token_is_tripped_writes_nothing_more() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let archive = archive_file(tmp.path(), "demo.zip", &zip_bytes(&tree())).await;
    let into = tmp.path().join("unpacked");
    let cancel = CancellationToken::new();
    cancel.cancel();

    let error = htui_agent::install::archive::unpack(
        &archive,
        &into,
        ArchiveFormat::Zip,
        &cancel,
        &std::sync::atomic::AtomicU64::new(0),
    )
    .expect_err("a tripped token stops the unpack");

    assert!(matches!(error, InstallError::Cancelled), "{error:?}");
    assert!(
        walk_relative(&into).is_empty(),
        "the entry after the cancellation is the one that is not written"
    );
}

/// Hazard H-5: the `cmd` is made executable whatever the archive said.
///
/// `launch::spawn` resolves through `which` even for an absolute path, and `which` refuses a file
/// nobody may execute. An adapter whose tarball carries plain `0644` would otherwise probe
/// `failed` with "is not executable" — the README's `chmod +x`, made structural.
#[tokio::test]
#[cfg(unix)]
async fn the_cmd_is_made_executable_although_the_archive_said_0644() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().expect("a temporary directory");
    let archive = archive_file(tmp.path(), "demo.zip", &zip_bytes(&tree())).await;
    let into = tmp.path().join("unpacked");
    htui_agent::install::archive::unpack(
        &archive,
        &into,
        ArchiveFormat::Zip,
        &CancellationToken::new(),
        &std::sync::atomic::AtomicU64::new(0),
    )
    .expect("the archive unpacks");

    let cmd = into.join("bin/demo-server");
    assert_eq!(
        std::fs::metadata(&cmd).unwrap().permissions().mode() & 0o111,
        0,
        "the archive really does withhold the bit"
    );

    htui_agent::install::archive::make_executable(&cmd).expect("the bit is set");

    assert_eq!(
        std::fs::metadata(&cmd).unwrap().permissions().mode() & 0o777,
        0o755,
        "read where it was readable, execute where it was readable, and nothing widened"
    );
}

/// Hazard H-16, the case a lexical check cannot see: an archive that builds its own ladder out of
/// the tree and then writes a file through it.
///
/// `d/a -> ..` is inside the tree by every rule there is. `b -> d/a/..` is *lexically* one level
/// down — one `Normal`, one `Normal`, one `ParentDir` — and is actually the tree's parent, because
/// `a` is a link and a component count cannot know that. A plain file `b/pwned` then lands outside
/// the staging tree: `into/b/pwned` starts with `into` as a string, and `create_dir_all` and
/// `File::create` both follow links.
///
/// Nothing lexical closes this. The unpacker walks every target down from `into` one component at
/// a time instead, and refuses the moment a component that already exists is a link — which is the
/// only rule under which "nothing is written through a symlink" is a fact rather than an argument
/// about which paths spell an escape.
///
/// Unix only: an unprivileged Windows process cannot create a symlink at all, so `create_link`
/// writes a small file naming the target (plan D21) and there is nothing to be written *through*.
#[cfg(unix)]
#[tokio::test]
async fn a_chained_symlink_is_never_written_through_in_either_shape() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let items = [
        Item::Dir { name: "d" },
        Item::Link {
            name: "d/a",
            target: "..",
        },
        Item::Link {
            name: "b",
            target: "d/a/..",
        },
        Item::File {
            name: "b/pwned",
            body: b"owned\n",
            mode: 0o644,
        },
    ];

    for (shape, outside, answer) in unpack_both(tmp.path(), "chain", &items).await {
        let error = answer.expect_err(&format!(
            "{shape}: the ladder out of the tree has to be refused, not followed"
        ));
        assert!(
            matches!(&error, InstallError::Archive { message } if message.contains("symlink")),
            "{shape}: the refusal has to say which link it would have been written through: \
             {error:?}"
        );
        assert!(
            !outside.join("pwned").exists(),
            "{shape}: `b/pwned` resolves to the staging tree's own parent, and an installer that \
             writes there once writes anywhere"
        );
    }
}

/// The two symlinks a lexical check does catch, in both shapes: straight out of the tree, and
/// straight at an absolute path.
///
/// Kept beside the chained case on purpose. The component count is still the first guard — it is
/// what stops a link that *points* somewhere it should not from ever being created — and the
/// component walk is the second, for the links it cannot reason about.
#[cfg(unix)]
#[tokio::test]
async fn a_symlink_that_leaves_the_tree_is_refused_in_either_shape() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    for (case, target) in [("up", "../../escape"), ("absolute", "/etc/passwd")] {
        let items = [Item::Link {
            name: "bin/escape",
            target,
        }];
        for (shape, outside, answer) in unpack_both(tmp.path(), case, &items).await {
            let error = answer.expect_err("a link out of the tree is not written");
            assert!(
                matches!(&error, InstallError::Archive { message } if message.contains(target)),
                "{shape}/{case}: the refusal has to name the target: {error:?}"
            );
            assert!(
                !outside.join("into/bin/escape").exists(),
                "{shape}/{case}: and the link itself is not left behind either"
            );
        }
    }
}

/// The other half of the rule: a relative link that stays inside is an ordinary part of an adapter
/// and is written as a link.
///
/// Several published adapters ship one — a versioned `.so` beside its unversioned name — and a
/// guard that refused them all would trade one bug for a different one.
#[cfg(unix)]
#[tokio::test]
async fn an_in_tree_relative_symlink_is_written_in_either_shape() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let items = [
        Item::File {
            name: "bin/demo-server",
            body: b"#!/bin/sh\nexit 0\n",
            mode: 0o755,
        },
        Item::Link {
            name: "bin/demo",
            target: "demo-server",
        },
    ];

    for (shape, outside, answer) in unpack_both(tmp.path(), "inside", &items).await {
        answer.unwrap_or_else(|error| {
            panic!("{shape}: an adapter's own link is not a hazard: {error:?}")
        });
        let link = outside.join("into/bin/demo");
        assert!(
            std::fs::symlink_metadata(&link)
                .expect("the link is there")
                .is_symlink(),
            "{shape}: it has to be a link and not a copy"
        );
        assert_eq!(
            std::fs::read_link(&link).expect("the target"),
            Path::new("demo-server"),
            "{shape}: pointing where the archive said"
        );
        assert_eq!(
            std::fs::read(&link).expect("through the link"),
            b"#!/bin/sh\nexit 0\n",
            "{shape}: and resolving to the file beside it"
        );
    }
}

/// `tar -C dir -czf x.tgz .` — the most common way a tarball is made — writes `./`, `./bin/` and
/// `./bin/demo` as its entries, and every one of them has to unpack.
///
/// `./` names the staging tree itself, which as a *directory* is already there and is nothing to
/// do. Refusing it as "names nothing" rejected a real adapter on its first entry.
#[tokio::test]
async fn a_dot_prefixed_archive_unpacks_in_either_shape() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let items = [
        Item::Dir { name: "./" },
        Item::Dir { name: "./bin" },
        Item::File {
            name: "./bin/demo-server",
            body: b"#!/bin/sh\nexit 0\n",
            mode: 0o755,
        },
        Item::File {
            name: "./share/notice.txt",
            body: b"the rest of the tree\n",
            mode: 0o644,
        },
    ];

    for (shape, outside, answer) in unpack_both(tmp.path(), "dot", &items).await {
        answer
            .unwrap_or_else(|error| panic!("{shape}: a `./`-prefixed archive unpacks: {error:?}"));
        assert_eq!(
            walk_relative(&outside.join("into")),
            vec!["bin/demo-server".to_owned(), "share/notice.txt".to_owned()],
            "{shape}: the `./` is a prefix and not a directory of its own"
        );
    }
}

/// The other side of that: `./` as a **file** names the tree itself and is refused.
///
/// Tar only, because a zip says "directory" with a trailing slash and there is no way to spell a
/// regular file called `./` in one. This is what keeps the leniency above from letting an archive
/// have the unpacker create — or chmod — its own staging root as though it were a file.
#[tokio::test]
async fn a_file_entry_that_names_the_tree_itself_is_refused() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let bytes = tar_gz_items(&[Item::File {
        name: "./",
        body: b"not a tree\n",
        mode: 0o644,
    }]);
    let archive = archive_file(tmp.path(), "self.tar.gz", &bytes).await;
    let into = tmp.path().join("into-self");

    let error = htui_agent::install::archive::unpack(
        &archive,
        &into,
        ArchiveFormat::TarGz,
        &CancellationToken::new(),
        &std::sync::atomic::AtomicU64::new(0),
    )
    .expect_err("a file that is the tree is not a file");

    assert!(
        matches!(&error, InstallError::Archive { message } if message.contains("the tree itself")),
        "{error:?}"
    );
}

/// A `git archive` tarball opens with a `pax_global_header`. It carries repository metadata and no
/// file; `tar`'s own `unpack` skips it, and so does this one.
///
/// Refusing it as "an entry of a kind this installer does not write" rejected every tarball built
/// that way — which is how a good part of the registry publishes.
#[tokio::test]
async fn a_pax_global_header_is_skipped_and_the_rest_of_the_tarball_unpacks() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let bytes = tar_gz_items(&[
        Item::PaxGlobal {
            body: b"52 comment=0000000000000000000000000000000000000000\n",
        },
        Item::File {
            name: "bin/demo-server",
            body: b"#!/bin/sh\nexit 0\n",
            mode: 0o755,
        },
    ]);
    let archive = archive_file(tmp.path(), "git.tar.gz", &bytes).await;
    let into = tmp.path().join("into-git");

    htui_agent::install::archive::unpack(
        &archive,
        &into,
        ArchiveFormat::TarGz,
        &CancellationToken::new(),
        &std::sync::atomic::AtomicU64::new(0),
    )
    .expect("a `git archive` tarball is an ordinary tarball");

    assert_eq!(walk_relative(&into), vec!["bin/demo-server".to_owned()]);
}

/// A zip stores a symlink's target as the entry's **body**, so reading it is reading a length the
/// archive chose. It is capped, and an entry that exceeds the cap is refused as an archive rather
/// than surfacing as whatever `symlink(2)` happens to say about it.
#[tokio::test]
async fn a_zip_symlink_whose_target_is_enormous_is_refused_as_an_archive() {
    let tmp = tempfile::tempdir().expect("a temporary directory");
    let mut writer = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    writer
        .add_symlink(
            "bin/demo",
            "x".repeat(8192),
            zip::write::SimpleFileOptions::default(),
        )
        .expect("the symlink entry");
    let bytes = writer.finish().expect("the archive closes").into_inner();
    let archive = archive_file(tmp.path(), "long.zip", &bytes).await;
    let into = tmp.path().join("into-long");

    let error = htui_agent::install::archive::unpack(
        &archive,
        &into,
        ArchiveFormat::Zip,
        &CancellationToken::new(),
        &std::sync::atomic::AtomicU64::new(0),
    )
    .expect_err("a target no filesystem would store is refused");

    assert!(
        matches!(&error, InstallError::Archive { message } if message.contains("longer than")),
        "an unbounded read is the bug; the refusal is the fix: {error:?}"
    );
}
