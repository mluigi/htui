//! The filesystem half of §4.5 and the provider deadline (ANA-5 §12 criteria 12, 13, 14).
//!
//! Two harnesses, on purpose. `FsRepoReader` is tested against a real throwaway tree, because the
//! six skip rules are claims about `std::fs` and a fake cannot fail them. Everything above the
//! reader — the tiers, the denylist, the merge, the audit — is tested against `FakeRepoReader`,
//! because hazard H-22 is precisely a rule that passes on the filesystem and is absent from every
//! double.
#![cfg(feature = "test-support")]

use std::collections::BTreeMap;
use std::sync::Arc;

use htui_agent::excerpt::{
    FsRepoReader, GITIGNORE_MAX_BYTES, PassInput, SkipRule, excerpt_pass, excerpt_roots,
    run_providers, step_pass, touched_prefixes, walk_pass,
};
use htui_core::model::{
    Activation, BindingLevel, BoundSkill, BoxId, Isolation, ProjectId, Repo, RepoBoxPath, RepoId,
    RunStepTree, SkillId, StepId,
};
use htui_core::prompt::excerpt::{
    BUILTIN_ID, BuiltinRanker, ExcerptCandidate, ExcerptCaps, ExcerptProvider, ExcerptReason,
    ExcerptRequest, OwnedExcerptRequest, PathPrefix, ProviderError, RepoPath, RepoReader, RepoRoot,
    RootRecord, RootSource, select,
};
use htui_core::prompt::settings::resolve_excerpt_caps;
use htui_core::prompt::{PromptSpec, TokenEstimator, assemble, body_of, fixtures};
use htui_core::scrub::MinimalScrubber;

// ---------------------------------------------------------------------------------------------
// Doubles
// ---------------------------------------------------------------------------------------------

/// An in-memory tree, so a `select` case names no path that exists on any box.
#[derive(Debug, Default)]
struct FakeRepoReader {
    files: BTreeMap<(String, String), String>,
}

impl FakeRepoReader {
    fn with(files: &[(&str, &str, &str)]) -> Self {
        Self {
            files: files
                .iter()
                .map(|(repo, path, body)| {
                    (((*repo).to_owned(), (*path).to_owned()), (*body).to_owned())
                })
                .collect(),
        }
    }
}

impl RepoReader for FakeRepoReader {
    fn list(&self, root: &RepoRoot, _cap: u32) -> Result<(Vec<String>, bool), ProviderError> {
        Ok((
            self.files
                .keys()
                .filter(|(repo, _)| *repo == root.repo)
                .map(|(_, path)| path.clone())
                .collect(),
            false,
        ))
    }

    fn read(&self, root: &RepoRoot, path: &str) -> Result<String, ProviderError> {
        self.files
            .get(&(root.repo.clone(), path.to_owned()))
            .cloned()
            .ok_or_else(|| ProviderError::new("fake", format!("no such path `{path}`")))
    }
}

/// The four behaviours ANA-5 §12 criterion 13 names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Behaviour {
    Candidates,
    Error,
    Panic,
    PastDeadline,
}

/// A provider that does exactly one of the four, so each is a case rather than a mock expectation.
#[derive(Debug)]
struct FakeExcerptProvider {
    name: String,
    behaviour: Behaviour,
}

impl FakeExcerptProvider {
    fn new(name: &str, behaviour: Behaviour) -> Self {
        Self {
            name: name.to_owned(),
            behaviour,
        }
    }
}

impl ExcerptProvider for FakeExcerptProvider {
    fn name(&self) -> &str {
        &self.name
    }

    fn version(&self) -> &str {
        "0.1"
    }

    fn propose(&self, req: &ExcerptRequest<'_>) -> Result<Vec<ExcerptCandidate>, ProviderError> {
        match self.behaviour {
            Behaviour::Candidates => Ok(vec![ExcerptCandidate {
                repo: "htui".to_owned(),
                path: "docs/proposed.rs".to_owned(),
                lines: None,
                weight: 95,
                // A provider that spells a tier name still renders as itself: `run_providers`
                // rewrites every reason to the provider that returned it.
                reason: "touched_path".to_owned(),
            }]),
            Behaviour::Error => Err(ProviderError::new(&self.name, "the index is cold")),
            Behaviour::Panic => panic!("a provider that panics must not take the prompt with it"),
            Behaviour::PastDeadline => {
                std::thread::sleep(req.deadline * 8);
                Ok(vec![ExcerptCandidate {
                    repo: "htui".to_owned(),
                    path: "docs/too_late.rs".to_owned(),
                    lines: None,
                    weight: 100,
                    reason: "late".to_owned(),
                }])
            }
        }
    }
}

fn base_request(touched: &[&str], roots: Vec<RepoRoot>) -> OwnedExcerptRequest {
    OwnedExcerptRequest {
        item_key: "htui:MOD-2".to_owned(),
        item_body: "Rework the prompt assembler.\n".to_owned(),
        phase: "implement".to_owned(),
        document_bodies: Vec::new(),
        touched_prefixes: touched
            .iter()
            .map(|glob| PathPrefix::parse(glob, "htui"))
            .collect(),
        changed_paths: Vec::new(),
        roots,
        budget_tokens: 100_000,
        caps: ExcerptCaps {
            max_files: 12,
            file_line_cap: 400,
            head_lines: 200,
            max_file_bytes: 524_288,
        },
        scan_cap: 20_000,
        deadline: core::time::Duration::from_millis(40),
    }
}

fn fake_root() -> RepoRoot {
    RepoRoot {
        repo: "htui".to_owned(),
        root: std::path::PathBuf::from("/does/not/exist"),
        source: RootSource::RunStepTree,
    }
}

// ---------------------------------------------------------------------------------------------
// Criterion 13 — the four provider behaviours
// ---------------------------------------------------------------------------------------------

#[test]
fn every_provider_failure_leaves_a_valid_prompt() {
    // ANA-5 §12 criterion 13, and §4.5 rule 2: absent, erroring, panicking or slow means drop the
    // provider, record it with its status, and continue. The panicking case prints one unwind line
    // to stderr, which is the runtime's and not a failure.
    let owned = base_request(&["src/"], vec![fake_root()]);
    // The two provider paths sit **outside** the touched prefix, so a tier-1 built-in candidate
    // cannot be mistaken for the provider's contribution.
    let reader = FakeRepoReader::with(&[
        ("htui", "src/a.rs", "fn a() {}\n"),
        ("htui", "docs/proposed.rs", "fn proposed() {}\n"),
        ("htui", "docs/too_late.rs", "fn late() {}\n"),
    ]);

    for (behaviour, status) in [
        (Behaviour::Candidates, "serena@0.1"),
        (Behaviour::Error, "serena@0.1:error"),
        (Behaviour::Panic, "serena@0.1:panic"),
        (Behaviour::PastDeadline, "serena@0.1:timeout"),
    ] {
        let providers: Vec<Arc<dyn ExcerptProvider>> = vec![
            Arc::new(BuiltinRanker),
            Arc::new(FakeExcerptProvider::new("serena", behaviour)),
        ];
        let (merged, provider_set) = run_providers(&providers, &owned.as_request());
        assert_eq!(
            provider_set,
            vec![BUILTIN_ID.to_owned(), status.to_owned()],
            "`builtin` is always first and never dropped; {behaviour:?} is recorded as `{status}`"
        );

        let set = select(
            &reader,
            &owned.as_request(),
            merged,
            provider_set.clone(),
            TokenEstimator::DEFAULT,
        );
        // The prompt is valid in every case: the built-in's own output is unaffected.
        assert!(
            set.files.iter().any(|file| file.path == "src/a.rs"),
            "{behaviour:?} cost the built-in ranker a file: {:?}",
            set.files
        );
        assert_eq!(set.audit.provider_set, provider_set);
        assert!(
            set.audit.provider_set[0] == BUILTIN_ID,
            "the built-in leads the record"
        );
        let attributed: Vec<&_> = set
            .files
            .iter()
            .filter(|file| file.reason == ExcerptReason::Provider)
            .collect();
        if behaviour == Behaviour::Candidates {
            assert_eq!(
                attributed.len(),
                1,
                "one candidate, attributed once: {:?} / {:?}",
                set.files,
                set.notes
            );
            let proposed = attributed[0];
            assert_eq!(proposed.path, "docs/proposed.rs");
            assert_eq!(proposed.provider.as_deref(), Some("serena"));
            assert_eq!(
                proposed.weight, 95,
                "a provider may not claim a tier by spelling one"
            );
            assert_eq!(
                proposed.rank, 2,
                "95 sits under tier 1's 100 and over the whole lexical tier"
            );
        } else {
            assert!(
                attributed.is_empty(),
                "{behaviour:?} contributed a candidate anyway: {attributed:?}"
            );
        }
        assert!(
            set.files
                .iter()
                .all(|file| file.provider.as_deref() != Some("serena")
                    || behaviour == Behaviour::Candidates),
            "a candidate that arrived past the deadline is dropped, not raced in"
        );
        // And nothing here is an error: the set is usable whatever the provider did.
        assert!(set.audit.selected > 0);
    }
}

#[test]
fn no_deadline_however_short_can_drop_the_first_provider() {
    // Review finding M2. `run_providers` documents "the built-in is never dropped because its
    // `propose` is infallible and returns at once" — and then ran it on a spawned thread under the
    // same `recv_timeout` as everything else. `excerpt_provider_deadline_ms` accepts any positive
    // integer, so `1` is legal, and a thread spawn plus a scheduling slice on a loaded box exceeds
    // it. That yields `builtin@1:timeout`, `select` then prepends the `builtin@1` its record must
    // carry, and the **same inputs produce a different record on two runs** — a determinism break,
    // which is the invariant this milestone rests on.
    //
    // `Duration::ZERO` is the deterministic form of the same defect: a 1 ms deadline is a race on
    // the old code and would have made this test flaky in the wrong direction. Both are asserted,
    // because 1 ms is the case that was reported and zero is the case that proves the rule has no
    // floor. The fix is that `providers[0]` runs on the caller's thread, so the deadline governs
    // only the providers that overlap with it.
    let reader = FakeRepoReader::with(&[
        ("htui", "src/a.rs", "fn a() {}\n"),
        ("htui", "docs/too_late.rs", "fn late() {}\n"),
    ]);
    let providers: Vec<Arc<dyn ExcerptProvider>> = vec![
        Arc::new(BuiltinRanker),
        // Sleeps `deadline * 8`, so it misses every deadline here including the 40 ms baseline.
        Arc::new(FakeExcerptProvider::new("serena", Behaviour::PastDeadline)),
    ];

    let baseline = base_request(&["src/"], vec![fake_root()]);
    let (merged, baseline_set) = run_providers(&providers, &baseline.as_request());
    let baseline_out = select(
        &reader,
        &baseline.as_request(),
        merged,
        baseline_set.clone(),
        TokenEstimator::DEFAULT,
    );

    for millis in [1u64, 0] {
        let mut owned = base_request(&["src/"], vec![fake_root()]);
        owned.deadline = core::time::Duration::from_millis(millis);
        let (merged, provider_set) = run_providers(&providers, &owned.as_request());
        assert_eq!(
            provider_set,
            vec![BUILTIN_ID.to_owned(), "serena@0.1:timeout".to_owned()],
            "a {millis} ms deadline dropped the provider that never runs under one"
        );
        let set = select(
            &reader,
            &owned.as_request(),
            merged,
            provider_set,
            TokenEstimator::DEFAULT,
        );
        assert!(
            set.files.iter().any(|file| file.path == "src/a.rs"),
            "a {millis} ms deadline cost the built-in its tier-1 file: {:?}",
            set.files
        );
        // The whole point: same inputs, same record, whatever the deadline the operator set.
        assert_eq!(
            set.audit.provider_set, baseline_out.audit.provider_set,
            "a {millis} ms deadline changed the record the 40 ms one produced"
        );
        assert_eq!(
            set.files, baseline_out.files,
            "a {millis} ms deadline changed the prompt the 40 ms one produced"
        );
    }
}

#[test]
fn a_provider_set_of_one_is_the_same_path_as_every_provider_failing() {
    // §4.5 `:1201-1203`: the "no providers configured" path and the "every provider failed" path
    // are the same code path, which is what the built-in being a provider buys.
    let owned = base_request(&["src/"], vec![fake_root()]);
    let reader = FakeRepoReader::with(&[("htui", "src/a.rs", "fn a() {}\n")]);
    let alone: Vec<Arc<dyn ExcerptProvider>> = vec![Arc::new(BuiltinRanker)];
    let (merged, set_alone) = run_providers(&alone, &owned.as_request());
    assert!(merged.is_empty());
    assert_eq!(set_alone, vec![BUILTIN_ID.to_owned()]);
    let only_builtin = select(
        &reader,
        &owned.as_request(),
        Vec::new(),
        set_alone,
        TokenEstimator::DEFAULT,
    );

    let broken: Vec<Arc<dyn ExcerptProvider>> = vec![
        Arc::new(BuiltinRanker),
        Arc::new(FakeExcerptProvider::new("serena", Behaviour::Error)),
    ];
    let (merged, set_broken) = run_providers(&broken, &owned.as_request());
    let all_failed = select(
        &reader,
        &owned.as_request(),
        merged,
        set_broken,
        TokenEstimator::DEFAULT,
    );

    assert_eq!(
        only_builtin.files, all_failed.files,
        "the same files by the same ranker"
    );
    assert_ne!(
        only_builtin.audit.provider_set, all_failed.audit.provider_set,
        "and the record still says a provider was asked and declined"
    );
}

// ---------------------------------------------------------------------------------------------
// Criterion 14 — the denylist is a selection rule
// ---------------------------------------------------------------------------------------------

#[test]
fn a_denied_file_under_a_touched_prefix_is_never_selected_and_is_noted() {
    // ANA-5 §12 criterion 14: "never selected even when it is the only path under a
    // `touched_paths` prefix, and its absence is recorded rather than silent."
    let mut owned = base_request(&["config/"], vec![fake_root()]);
    owned.changed_paths = vec![RepoPath {
        repo: "htui".to_owned(),
        path: "config/.env".to_owned(),
    }];
    let reader = FakeRepoReader::with(&[
        ("htui", "config/.env", "DATABASE_URL=postgres://u:p@h/db\n"),
        (
            "htui",
            "config/id_rsa",
            "-----BEGIN OPENSSH PRIVATE KEY-----\n",
        ),
        ("htui", "config/server.pem", "-----BEGIN CERTIFICATE-----\n"),
    ]);
    let set = select(
        &reader,
        &owned.as_request(),
        Vec::new(),
        vec![BUILTIN_ID.to_owned()],
        TokenEstimator::DEFAULT,
    );

    assert!(
        set.files.is_empty(),
        "the only paths under the prefix are denied: {:?}",
        set.files
    );
    assert_eq!(set.audit.considered, 0, "a denied path is not a candidate");
    assert_eq!(set.audit.selected, 0);
    assert!(set.audit.files.is_empty());
    // The whole point of the rule: no byte of the secret reaches the prompt or the record.
    let record = serde_json::to_string(&set.audit).expect("plain data");
    assert!(!record.contains("DATABASE_URL"));
    assert!(!record.contains("BEGIN OPENSSH"));

    // And its absence is recorded rather than silent.
    assert!(
        set.notes.iter().any(|note| note.contains("config/.env")
            && note.contains("secret_denylist")
            && note.contains("declared")),
        "the declared-and-denied file is named: {:?}",
        set.notes
    );
    assert!(
        set.notes
            .iter()
            .any(|note| note.contains("3 path(s) skipped by rule `secret_denylist`")),
        "and the aggregate count is there too: {:?}",
        set.notes
    );

    // A provider cannot smuggle one in either (§4.5 rule 1: `htui` ranks, windows and renders).
    let smuggled = vec![ExcerptCandidate {
        repo: "htui".to_owned(),
        path: "config/.env".to_owned(),
        lines: None,
        weight: 100,
        reason: "serena".to_owned(),
    }];
    let set = select(
        &reader,
        &owned.as_request(),
        smuggled,
        vec![BUILTIN_ID.to_owned(), "serena@0.1".to_owned()],
        TokenEstimator::DEFAULT,
    );
    assert!(
        set.files.is_empty(),
        "a provider may propose; it may not win"
    );
    assert!(
        set.notes
            .iter()
            .any(|note| note.contains("candidate") && note.contains("config/.env")),
        "and that refusal is recorded: {:?}",
        set.notes
    );
}

// ---------------------------------------------------------------------------------------------
// `FsRepoReader` — the one place this milestone touches a real filesystem
// ---------------------------------------------------------------------------------------------

/// Writes a file and every directory above it, under a throwaway root.
fn write(root: &std::path::Path, path: &str, body: &[u8]) {
    let full = root.join(path);
    std::fs::create_dir_all(full.parent().expect("a parent")).expect("mkdir");
    std::fs::write(full, body).expect("write");
}

/// A reader whose `max_file_bytes` is `limit`, the rest of its caps the default ones.
///
/// An `ExcerptCaps` rather than a bare number because that is the whole of finding F-101: the
/// reader's limit and `req.caps.max_file_bytes` are one `resolve_excerpt_caps` result or they are a
/// mismatch the audit cannot describe.
fn capped(limit: u64) -> FsRepoReader {
    FsRepoReader::new(ExcerptCaps {
        max_file_bytes: limit,
        ..base_request(&[], Vec::new()).caps
    })
}

fn fs_root(dir: &std::path::Path) -> RepoRoot {
    RepoRoot {
        repo: "htui".to_owned(),
        root: dir.to_path_buf(),
        source: RootSource::RunStepTree,
    }
}

#[test]
fn fs_reader_lists_in_byte_order_at_every_level() {
    // §4.5 step 2: "depth-first, entries sorted by file name byte order at every level so the
    // traversal is deterministic."
    let dir = tempfile::tempdir().expect("a throwaway root");
    for path in [
        "z/z.rs", "z/a.rs", "a/z.rs", "a/a.rs", "m.rs", "B.rs", "a/b/c.rs",
    ] {
        write(dir.path(), path, b"fn x() {}\n");
    }
    let reader = FsRepoReader::default();
    let (paths, truncated) = reader
        .list(&fs_root(dir.path()), 20_000)
        .expect("the root is readable");
    assert!(!truncated);
    assert_eq!(
        paths,
        vec![
            "B.rs".to_owned(),
            "a/a.rs".to_owned(),
            "a/b/c.rs".to_owned(),
            "a/z.rs".to_owned(),
            "m.rs".to_owned(),
            "z/a.rs".to_owned(),
            "z/z.rs".to_owned(),
        ],
        "byte order, so `B.rs` precedes `a/` and the walk is depth-first inside it"
    );
    assert_eq!(
        reader.read(&fs_root(dir.path()), "m.rs").expect("readable"),
        "fn x() {}\n"
    );
}

#[test]
fn fs_reader_normalises_line_endings() {
    // The reader's contract (blueprint B.7) and hazard H-10: CRLF is normalised before anything
    // counts a byte, or `elided_bytes` and therefore the digest would depend on the checkout.
    let dir = tempfile::tempdir().expect("a throwaway root");
    write(dir.path(), "crlf.rs", b"\xEF\xBB\xBFone\r\ntwo\r\n");
    let text = reader_read(dir.path(), "crlf.rs");
    assert_eq!(text, "one\ntwo\n", "CRLF folded, BOM dropped");
}

fn reader_read(dir: &std::path::Path, path: &str) -> String {
    FsRepoReader::default()
        .read(&fs_root(dir), path)
        .expect("readable")
}

#[test]
fn fs_reader_skips_git_gitignored_binary_large_and_lockfiles_in_order() {
    // §4.5 `:1066-1075`, all six rules, in the order the ANA evaluates them.
    assert_eq!(
        SkipRule::ORDER.map(SkipRule::as_str),
        [
            "git",
            "secret_denylist",
            "gitignored",
            "binary",
            "too_large",
            "lockfile_or_minified",
        ],
        "the order is the ANA's and is a fact, not an implementation detail"
    );

    let dir = tempfile::tempdir().expect("a throwaway root");
    write(dir.path(), "src/keep.rs", b"fn keep() {}\n");
    write(dir.path(), "src/big.rs", &vec![b'x'; 4_096]);
    // 1 — `.git/` is pruned at the directory, so nothing under it is even stat-ed.
    write(dir.path(), ".git/config", b"[core]\n");
    write(dir.path(), ".git/objects/ab/cdef", b"whatever\n");
    // 2 — the secret denylist.
    write(dir.path(), ".env", b"TOKEN=hunter2\n");
    write(dir.path(), "certs/server.pem", b"-----BEGIN-----\n");
    // 3 — the gitignore subset: a literal directory, an anchored path and a `*.ext` suffix.
    write(
        dir.path(),
        ".gitignore",
        b"# a comment\n\ntarget/\n/build\n*.tmp\n!target/keep.rs\n",
    );
    write(dir.path(), "target/debug/thing.rs", b"fn thing() {}\n");
    write(dir.path(), "target/keep.rs", b"fn keep() {}\n");
    write(dir.path(), "build/out.rs", b"fn out() {}\n");
    write(dir.path(), "src/scratch.tmp", b"scratch\n");
    // A nested `.gitignore` applies to its own subtree only.
    write(dir.path(), "web/.gitignore", b"dist/\n");
    write(dir.path(), "web/dist/bundle.js", b"var a=1;\n");
    write(dir.path(), "dist/not-ignored.rs", b"fn d() {}\n");
    // 4 — a NUL in the first 8 KB.
    write(dir.path(), "src/image.dat", b"PNG\x00\x01\x02binary\n");
    // 6 — lockfiles and minified assets.
    write(dir.path(), "Cargo.lock", b"[[package]]\n");
    write(dir.path(), "web/app.min.js", b"var a=1;\n");
    write(dir.path(), "web/app.js.map", b"{}\n");

    // 5 — `max_file_bytes` bites at 1 KB, so `src/big.rs` goes and `src/keep.rs` stays.
    let reader = capped(1_024);
    let (paths, truncated) = reader
        .list(&fs_root(dir.path()), 20_000)
        .expect("the root is readable");
    assert!(!truncated);
    assert_eq!(
        paths,
        vec![
            ".gitignore".to_owned(),
            "dist/not-ignored.rs".to_owned(),
            "src/keep.rs".to_owned(),
            "web/.gitignore".to_owned(),
        ],
        "everything else fell to one of the six rules"
    );
    // `!` is ignored rather than honoured (blueprint B.7), so a negation does not resurrect a file.
    assert!(!paths.iter().any(|path| path == "target/keep.rs"));
}

#[cfg(unix)]
#[test]
fn fs_reader_ignores_symlinked_gitignore_files() {
    use std::os::unix::fs::symlink;

    let outside = tempfile::tempdir().expect("an outside directory");
    write(outside.path(), "rules", b"keep.rs\n");
    let dir = tempfile::tempdir().expect("a throwaway root");
    for prefix in ["", "nested/"] {
        write(dir.path(), &format!("{prefix}keep.rs"), b"fn keep() {}\n");
        symlink(
            outside.path().join("rules"),
            dir.path().join(format!("{prefix}.gitignore")),
        )
        .expect("symlink");
    }

    let (paths, truncated) = FsRepoReader::default()
        .list(&fs_root(dir.path()), 20_000)
        .expect("the root is readable");
    assert!(!truncated);
    assert_eq!(paths, vec!["keep.rs", "nested/keep.rs"]);
}

#[test]
fn fs_reader_bounds_gitignore_files_before_parsing() {
    let dir = tempfile::tempdir().expect("a throwaway root");
    // The ignore cap is its own, so a small excerpt cap does not stop a `.gitignore` excluding.
    let reader = capped(32);
    write(dir.path(), "keep.rs", b"fn keep() {}\n");
    write(dir.path(), "nested/keep.rs", b"fn keep() {}\n");
    write(dir.path(), "nested/other.rs", b"fn other() {}\n");
    let max = usize::try_from(GITIGNORE_MAX_BYTES).expect("fits");

    // At the cap the rules apply (and the ignore file itself is over the excerpt cap, so it is
    // not listed). One byte over it the file is refused whole, never parsed from a prefix, and
    // its subtree contributes nothing rather than everything; the sibling at the root still
    // lists.
    for size in [max, max + 1] {
        let mut rules = b"keep.rs\n#".to_vec();
        rules.resize(size, b'x');
        write(dir.path(), "nested/.gitignore", &rules);
        let (paths, truncated) = reader
            .list(&fs_root(dir.path()), 20_000)
            .expect("the root is readable");
        assert!(!truncated);
        if size == max {
            assert_eq!(paths, vec!["keep.rs", "nested/other.rs"]);
        } else {
            assert_eq!(
                paths,
                vec!["keep.rs"],
                "an unreadable ignore file fails closed"
            );
        }
    }
}

#[test]
fn fs_reader_keeps_the_rules_of_a_gitignore_that_is_not_utf8() {
    let dir = tempfile::tempdir().expect("a throwaway root");
    write(dir.path(), "keep.rs", b"fn keep() {}\n");
    write(dir.path(), "drop.rs", b"fn drop() {}\n");
    write(dir.path(), ".gitignore", b"# caf\xe9\ndrop.rs\n");
    let (paths, _) = FsRepoReader::default()
        .list(&fs_root(dir.path()), 20_000)
        .expect("the root is readable");
    assert_eq!(paths, vec![".gitignore", "keep.rs"]);
}

#[cfg(unix)]
#[test]
fn fs_reader_never_lists_or_reads_through_a_symlink() {
    // Hazard H-1 in its filesystem form, and review finding HIGH H1. A symlink is the one way a
    // *repo-relative* path can name bytes outside the root, and `read` is reached by `select` with
    // **provider** candidates, which never went through the walk. So the listing refusing one is
    // not the gate it looks like: `read` refuses a symlink at every component of its own.
    use std::os::unix::fs::symlink;

    let outside = tempfile::tempdir().expect("somewhere that is not the repository");
    std::fs::write(
        outside.path().join("id_rsa"),
        "-----BEGIN OPENSSH PRIVATE KEY-----\n",
    )
    .expect("write");
    std::fs::create_dir_all(outside.path().join("etc")).expect("mkdir");
    std::fs::write(outside.path().join("etc/shadow"), "root:$6$leak\n").expect("write");

    let dir = tempfile::tempdir().expect("a throwaway root");
    write(dir.path(), "src/keep.rs", b"fn keep() {}\n");
    // A symlinked **file**, under a name a provider would plausibly propose.
    std::fs::create_dir_all(dir.path().join("docs")).expect("mkdir");
    symlink(
        outside.path().join("id_rsa"),
        dir.path().join("docs/notes.md"),
    )
    .expect("symlink");
    // A symlinked **directory**: every path under it leaves the root at its first component.
    symlink(outside.path(), dir.path().join("vendor")).expect("symlink");
    // And a symlink that stays inside the root is refused too: the reader does not litigate where
    // a link points, because the answer can change between the check and the open.
    symlink(dir.path().join("src/keep.rs"), dir.path().join("alias.rs")).expect("symlink");

    let reader = FsRepoReader::default();
    let (paths, truncated) = reader
        .list(&fs_root(dir.path()), 20_000)
        .expect("the root is readable");
    assert!(!truncated);
    assert_eq!(
        paths,
        vec!["src/keep.rs".to_owned()],
        "no symlink is listed, and nothing under a symlinked directory is either: {paths:?}"
    );

    for path in [
        "docs/notes.md",
        "vendor/id_rsa",
        "vendor/etc/shadow",
        "alias.rs",
    ] {
        let error = reader
            .read(&fs_root(dir.path()), path)
            .expect_err("a symlink is never followed");
        assert!(
            error.message.contains("symlink"),
            "`{path}` was refused for the wrong reason: {}",
            error.message
        );
        assert!(
            !error.message.contains("PRIVATE KEY") && !error.message.contains("root:"),
            "and the refusal carries none of the bytes it refused: {}",
            error.message
        );
    }

    // The real file under the real directory still reads, so this is a gate and not a wall.
    assert_eq!(
        reader
            .read(&fs_root(dir.path()), "src/keep.rs")
            .expect("readable"),
        "fn keep() {}\n"
    );
}

#[test]
fn fs_reader_read_refuses_an_oversized_a_binary_and_a_non_file() {
    // HIGH H1's other half: skip rules 4 and 5 lived on the *listing* only, so `select` calling
    // `read` on a candidate the walk never offered read a multi-gigabyte file into memory before
    // anything measured it, and refused only non-UTF-8 rather than a NUL.
    let dir = tempfile::tempdir().expect("a throwaway root");
    write(dir.path(), "big.rs", &vec![b'x'; 4_096]);
    write(dir.path(), "image.dat", b"PNG\x00\x01\x02binary\n");
    write(dir.path(), "src/keep.rs", b"fn keep() {}\n");

    let reader = capped(1_024);
    let too_large = reader
        .read(&fs_root(dir.path()), "big.rs")
        .expect_err("over the cap");
    assert!(
        too_large.message.contains("max_file_bytes"),
        "{}",
        too_large.message
    );
    let binary = reader
        .read(&fs_root(dir.path()), "image.dat")
        .expect_err("a NUL in the first 8 KB");
    assert!(binary.message.contains("NUL"), "{}", binary.message);
    let directory = reader
        .read(&fs_root(dir.path()), "src")
        .expect_err("a directory is not a file");
    assert!(
        directory.message.contains("regular file"),
        "{}",
        directory.message
    );
    let absent = reader
        .read(&fs_root(dir.path()), "src/nothing.rs")
        .expect_err("not there");
    assert!(absent.message.contains("nothing.rs"), "{}", absent.message);

    assert_eq!(
        reader
            .read(&fs_root(dir.path()), "src/keep.rs")
            .expect("readable"),
        "fn keep() {}\n"
    );
}

#[test]
fn the_binary_probe_covers_the_whole_first_8_kb() {
    // L1: the probe used to accept one short `read` as the whole 8 KB. It reads to the cap or to
    // EOF now, which this pins from the outside the only way a regular file can be asked to: a NUL
    // at the last byte of the window is binary, and the first byte past it is not.
    let dir = tempfile::tempdir().expect("a throwaway root");
    let mut inside = vec![b'x'; htui_agent::excerpt::BINARY_PROBE_BYTES];
    let last = inside.len() - 1;
    inside[last] = 0;
    write(dir.path(), "inside.dat", &inside);
    let mut outside = vec![b'x'; htui_agent::excerpt::BINARY_PROBE_BYTES + 1];
    let last = outside.len() - 1;
    outside[last] = 0;
    write(dir.path(), "outside.dat", &outside);

    let reader = FsRepoReader::default();
    let (paths, _) = reader.list(&fs_root(dir.path()), 20_000).expect("readable");
    assert_eq!(
        paths,
        vec!["outside.dat".to_owned()],
        "the NUL inside the window is binary; the one past it is not the probe's business"
    );
    assert!(
        reader
            .read(&fs_root(dir.path()), "inside.dat")
            .expect_err("binary")
            .message
            .contains("NUL")
    );
}

#[test]
fn a_submodule_dot_git_file_is_never_listed() {
    // L3: rule 1 is "inside `.git`", not "inside a `.git` *directory*". A submodule's `sub/.git` is
    // a **file** holding `gitdir: /abs/path` — an absolute path, which is hazard H-1 — and the
    // prune used to run only on the `is_dir` branch.
    let dir = tempfile::tempdir().expect("a throwaway root");
    write(
        dir.path(),
        "sub/.git",
        b"gitdir: /home/someone/repo/.git/modules/sub\n",
    );
    write(dir.path(), "sub/src/a.rs", b"fn a() {}\n");
    let reader = FsRepoReader::default();
    let (paths, _) = reader.list(&fs_root(dir.path()), 20_000).expect("readable");
    assert_eq!(
        paths,
        vec!["sub/src/a.rs".to_owned()],
        "a `.git` at any depth, of any kind, is rule 1: {paths:?}"
    );
    // And `htui-core` agrees, so the ranker and the reader cannot disagree about it (H-22).
    assert_eq!(
        htui_core::prompt::excerpt::skip_by_path("sub/.git"),
        Some("git")
    );
}

#[test]
fn the_scan_cap_counts_directories_too() {
    // L2: the cap exists to bound the walk's *cost*, and a `read_dir` plus a `.gitignore` open per
    // level is what a tree of nested directories costs without ever presenting a regular file. A
    // cap that counted only files walked such a tree unbounded.
    let dir = tempfile::tempdir().expect("a throwaway root");
    let mut deep = std::path::PathBuf::new();
    for _ in 0..40 {
        deep.push("d");
    }
    write(
        dir.path(),
        &format!("{}/leaf.rs", deep.to_string_lossy()),
        b"fn x() {}\n",
    );
    let reader = FsRepoReader::default();
    let (paths, truncated) = reader.list(&fs_root(dir.path()), 5).expect("readable");
    assert!(truncated, "forty directories is well past a cap of five");
    assert!(
        paths.is_empty(),
        "and the walk stopped long before the leaf: {paths:?}"
    );
}

#[test]
fn scan_cap_sets_truncated() {
    // §4.5 step 2: "Cap the walk at `app_setting.excerpt_max_scan_files` … and record
    // `scan_truncated` when the cap bites."
    let dir = tempfile::tempdir().expect("a throwaway root");
    for n in 0..20 {
        write(dir.path(), &format!("src/f{n:02}.rs"), b"fn x() {}\n");
    }
    let reader = FsRepoReader::default();
    let (all, truncated) = reader.list(&fs_root(dir.path()), 20_000).expect("readable");
    assert_eq!(all.len(), 20);
    assert!(!truncated, "a cap that does not bite is not a truncation");

    let (capped, truncated) = reader.list(&fs_root(dir.path()), 5).expect("readable");
    assert!(truncated, "the cap bit");
    assert_eq!(
        capped.len(),
        4,
        "five entries: the `src/` directory, then four of its files (see \
         `the_scan_cap_counts_directories_too`)"
    );
    assert_eq!(
        capped,
        all[..4].to_vec(),
        "a truncated listing is a prefix of the full one, never a different set"
    );

    // And the audit carries it, which is what makes a thin excerpt section explicable.
    let owned = base_request(&["src/"], vec![fs_root(dir.path())]);
    let set = select(
        &reader,
        &owned.as_request(),
        Vec::new(),
        vec![BUILTIN_ID.to_owned()],
        TokenEstimator::DEFAULT,
    );
    assert_eq!(set.audit.roots.len(), 1);
    assert!(!set.audit.roots[0].scan_truncated, "20 000 does not bite");

    let mut capped_request = base_request(&["src/"], vec![fs_root(dir.path())]);
    capped_request.scan_cap = 5;
    let set = select(
        &reader,
        &capped_request.as_request(),
        Vec::new(),
        vec![BUILTIN_ID.to_owned()],
        TokenEstimator::DEFAULT,
    );
    assert!(set.audit.roots[0].scan_truncated);
    assert!(
        set.notes.iter().any(|note| note.contains("scan cap")),
        "and it is a note as well as a flag: {:?}",
        set.notes
    );
}

#[test]
fn an_unreadable_root_is_a_note_and_not_an_error() {
    // §4.5 step 1's fail-open, from the `std::fs` side: MOD-7 writes `repo_box_path` rows and has
    // not landed, so a root that is not there is a normal condition.
    let owned = base_request(&["src/"], vec![fake_root()]);
    let reader = FsRepoReader::default();
    assert!(reader.list(&fake_root(), 20_000).is_err());
    let set = select(
        &reader,
        &owned.as_request(),
        Vec::new(),
        vec![BUILTIN_ID.to_owned()],
        TokenEstimator::DEFAULT,
    );
    assert!(set.files.is_empty());
    assert_eq!(set.audit.roots.len(), 1, "the repo is still recorded");
    assert!(
        set.notes
            .iter()
            .any(|note| note.contains("could not be listed")),
        "{:?}",
        set.notes
    );
}

#[test]
fn the_reader_and_the_pass_run_under_one_max_file_bytes() {
    // Review finding F-101. There were two unrelated enforcements of `max_file_bytes`: this reader
    // applied its own in the walk (skip rule 5) and again in `read` — it has to, because a file has
    // to be refused before it is allocated — and `select` applied `req.caps.max_file_bytes` to the
    // bytes it got back. Nothing tied them.
    //
    // A reader limit *below* the configured cap therefore bound first and invisibly: the walk never
    // listed the file, so it was never considered, and `audit.caps` went on recording the
    // configured number — a cap that had stopped nothing. The record claimed a pass that did not
    // happen.
    //
    // The reader is now built from an `ExcerptCaps`, so the one `resolve_excerpt_caps` call that
    // mints `req.caps` mints the reader's limit too, and `select` records the minimum of the two so
    // that no other `RepoReader` can reintroduce the gap either.
    let dir = tempfile::tempdir().expect("a throwaway root");
    write(dir.path(), "src/keep.rs", b"fn keep() {}\n");
    write(dir.path(), "src/big.rs", &vec![b'x'; 4_096]);

    let app = BTreeMap::from([(
        "excerpt_max_file_bytes".to_owned(),
        serde_json::json!(1_024),
    )]);
    let (caps, scan_cap, _deadline) = resolve_excerpt_caps(&app);
    assert_eq!(caps.max_file_bytes, 1_024, "the row this case turns on");

    let reader = FsRepoReader::new(caps);
    assert_eq!(
        RepoReader::max_file_bytes(&reader),
        caps.max_file_bytes,
        "the reader reports the caps' number, so `select` can reconcile against it"
    );

    let mut owned = base_request(&["src/"], vec![fs_root(dir.path())]);
    owned.caps = caps;
    owned.scan_cap = scan_cap;
    let set = select(
        &reader,
        &owned.as_request(),
        Vec::new(),
        vec![BUILTIN_ID.to_owned()],
        TokenEstimator::DEFAULT,
    );

    assert_eq!(
        set.audit.caps.max_file_bytes, 1_024,
        "the audit records the cap that bound"
    );
    assert!(
        set.files.iter().any(|file| file.path == "src/keep.rs"),
        "the file under the cap is in the prompt"
    );
    assert!(
        set.files.iter().all(|file| file.path != "src/big.rs"),
        "the 4 KB file is over it and is not"
    );
    assert!(
        !set.notes
            .iter()
            .any(|note| note.contains("the reader's max_file_bytes")),
        "one number, so nothing to reconcile and nothing to say: {:?}",
        set.notes
    );
}

#[test]
fn a_reader_limit_below_the_configured_cap_is_the_one_the_audit_names() {
    // The same finding from the other side: a caller that hands `select` caps the reader was not
    // built from can no longer make `audit.caps` name a number that never bound. The reader's lower
    // limit is what the record carries, and a note gives both numbers so the difference is legible
    // rather than silent.
    let dir = tempfile::tempdir().expect("a throwaway root");
    write(dir.path(), "src/keep.rs", b"fn keep() {}\n");
    write(dir.path(), "src/big.rs", &vec![b'x'; 4_096]);

    let reader = capped(1_024);
    let mut owned = base_request(&["src/"], vec![fs_root(dir.path())]);
    owned.caps.max_file_bytes = 1_000_000;
    let set = select(
        &reader,
        &owned.as_request(),
        Vec::new(),
        vec![BUILTIN_ID.to_owned()],
        TokenEstimator::DEFAULT,
    );

    assert_eq!(
        set.audit.caps.max_file_bytes, 1_024,
        "the reader's limit bound in the walk, so it is the one recorded — not the 1000000 the \
         caller asked for"
    );
    assert!(
        set.notes.iter().any(|note| {
            note.contains("max_file_bytes") && note.contains("1024") && note.contains("1000000")
        }),
        "and the mismatch is named rather than hidden: {:?}",
        set.notes
    );
}

// ---------------------------------------------------------------------------------------------
// MOD-7 milestone 4: the shared pass (D107, D109, D118, D119, D126-D128)
// ---------------------------------------------------------------------------------------------

/// A `repo` row in the shape `excerpt_roots` and `touched_prefixes` read: an id and a name.
fn repo_row(name: &str, is_primary: bool) -> Repo {
    Repo {
        id: RepoId::new(),
        project_id: ProjectId::new(),
        name: name.to_owned(),
        remote_url: None,
        default_branch: Some("main".to_owned()),
        is_primary,
        created_at: chrono::Utc::now(),
        updated_at: chrono::Utc::now(),
        integrate: None,
        archived_at: None,
        vcs: htui_core::model::Vcs::Git,
    }
}

/// A `run_step_tree` row for `repo` at `path`.
fn tree_row(repo: RepoId, path: &str) -> RunStepTree {
    RunStepTree {
        run_step_id: StepId::new(),
        repo_id: repo,
        mode: Isolation::Worktree,
        path: path.to_owned(),
        base_ref: "main".to_owned(),
        dirty: false,
        files_changed: None,
    }
}

/// A `repo_box_path` row for `repo` on `box_id` at `path`.
fn box_path_row(repo: RepoId, box_id: BoxId, path: &str) -> RepoBoxPath {
    RepoBoxPath {
        repo_id: repo,
        box_id,
        local_path: path.to_owned(),
        updated_at: chrono::Utc::now(),
    }
}

/// A phase spec whose `prd` body places `{{excerpts}}`, and no stand-in notes of its own.
fn phase_spec() -> PromptSpec {
    let mut spec = fixtures::phase_all_empty();
    spec.notes = Vec::new();
    spec
}

/// A readable `htui` root at `dir`, rung `run_step_tree`, touching `src/lib.rs`.
fn readable_input(dir: &std::path::Path) -> PassInput {
    PassInput {
        roots: vec![fs_root(dir)],
        touched_prefixes: vec![PathPrefix::parse("src/lib.rs", "htui")],
        notes: vec!["excerpt: a caller's own note".to_owned()],
        changed_paths: Vec::new(),
    }
}

#[test]
fn excerpt_pass_selects_a_touched_file_from_a_real_tree() {
    let dir = tempfile::tempdir().expect("a throwaway root");
    write(dir.path(), "src/lib.rs", b"pub fn marker() {}\n");

    let req = base_request(&["src/lib.rs"], vec![fs_root(dir.path())]);
    let set = excerpt_pass(&req, &walk_pass(&req), TokenEstimator::DEFAULT);

    assert!(
        set.files
            .iter()
            .any(|file| file.path == "src/lib.rs" && file.reason == ExcerptReason::TouchedPath),
        "{:?}",
        set.files
    );
    assert_eq!(set.audit.provider_set[0], BUILTIN_ID);
    assert_eq!(
        set.audit.roots,
        vec![RootRecord {
            repo: "htui".to_owned(),
            source: RootSource::RunStepTree,
            scan_truncated: false,
        }]
    );
}

#[test]
fn excerpt_pass_records_a_no_path_root_and_scans_nothing() {
    let root = RepoRoot {
        repo: "htui".to_owned(),
        root: std::path::PathBuf::new(),
        source: RootSource::NoPath,
    };
    let req = base_request(&["src/lib.rs"], vec![root]);
    let set = excerpt_pass(&req, &walk_pass(&req), TokenEstimator::DEFAULT);

    assert!(set.files.is_empty());
    assert_eq!(set.audit.considered, 0);
    assert_eq!(set.audit.roots[0].source, RootSource::NoPath);
    assert!(
        set.notes
            .iter()
            .any(|note| note.contains("no readable root for repo `htui`")),
        "{:?}",
        set.notes
    );
}

#[test]
fn excerpt_roots_takes_the_tree_then_the_box_path_then_no_path() {
    let (a, b, c) = (RepoId::new(), RepoId::new(), RepoId::new());
    let this_box = BoxId::new();
    let scope = vec![
        (a, "a".to_owned()),
        (b, "b".to_owned()),
        (c, "c".to_owned()),
    ];
    let trees = vec![tree_row(a, "/trees/run/step/a")];
    let paths = vec![
        box_path_row(a, this_box, "/checkouts/a"),
        box_path_row(b, this_box, "/checkouts/b"),
    ];

    let roots = excerpt_roots(&scope, &trees, &paths, this_box);

    assert_eq!(
        roots,
        vec![
            RepoRoot {
                repo: "a".to_owned(),
                root: std::path::PathBuf::from("/trees/run/step/a"),
                source: RootSource::RunStepTree,
            },
            RepoRoot {
                repo: "b".to_owned(),
                root: std::path::PathBuf::from("/checkouts/b"),
                source: RootSource::RepoBoxPath,
            },
            RepoRoot {
                repo: "c".to_owned(),
                root: std::path::PathBuf::new(),
                source: RootSource::NoPath,
            },
        ]
    );
}

#[test]
fn excerpt_roots_ignores_another_boxs_path() {
    let b = RepoId::new();
    let paths = vec![box_path_row(b, BoxId::new(), "/elsewhere/b")];

    let roots = excerpt_roots(&[(b, "b".to_owned())], &[], &paths, BoxId::new());

    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].source, RootSource::NoPath);
    assert_eq!(roots[0].root, std::path::PathBuf::new());
}

#[test]
fn touched_prefixes_follow_the_overlap_primary_rule() {
    let repos = vec![repo_row("htui", true), repo_row("docs", false)];
    let touched = vec!["src/**".to_owned(), "docs:guide/**".to_owned()];
    assert_eq!(
        touched_prefixes(&touched, &repos),
        vec![
            PathPrefix {
                repo: "htui".to_owned(),
                prefix: "src/".to_owned(),
            },
            PathPrefix {
                repo: "docs".to_owned(),
                prefix: "guide/".to_owned(),
            },
        ]
    );

    let no_primary = vec![repo_row("htui", false)];
    assert_eq!(
        touched_prefixes(&["src/lib.rs".to_owned()], &no_primary),
        vec![PathPrefix {
            repo: String::new(),
            prefix: "src/lib.rs".to_owned(),
        }],
        "a bare glob with no primary belongs to the empty slug, which no repo carries"
    );
}

#[tokio::test]
async fn step_pass_reads_a_tree_it_can_render() {
    let dir = tempfile::tempdir().expect("a throwaway root");
    write(dir.path(), "src/lib.rs", b"pub fn marker() {}\n");
    let input = readable_input(dir.path());
    let caller_notes = input.notes.clone();

    let set = step_pass(
        &phase_spec(),
        input,
        &BTreeMap::new(),
        &MinimalScrubber::new([]),
    )
    .await
    .excerpts;

    assert!(
        set.files
            .iter()
            .any(|file| file.path == "src/lib.rs" && file.reason == ExcerptReason::TouchedPath),
        "{:?}",
        set.files
    );
    assert!(
        set.notes.starts_with(&caller_notes),
        "the caller's notes go first: {:?}",
        set.notes
    );
}

#[tokio::test]
async fn step_pass_skips_a_template_without_the_placeholder() {
    let dir = tempfile::tempdir().expect("a throwaway root");
    write(dir.path(), "src/lib.rs", b"pub fn marker() {}\n");
    let mut spec = phase_spec();
    spec.template.name = "verdict".to_owned();
    spec.body = body_of("verdict")
        .expect("`verdict` is a default body")
        .to_owned();

    let set = step_pass(
        &spec,
        readable_input(dir.path()),
        &BTreeMap::new(),
        &MinimalScrubber::new([]),
    )
    .await
    .excerpts;

    assert!(set.files.is_empty());
    assert_eq!(set.audit.considered, 0);
    assert_eq!(
        set.audit.roots,
        vec![RootRecord {
            repo: "htui".to_owned(),
            source: RootSource::RunStepTree,
            scan_truncated: false,
        }]
    );
    assert!(
        set.notes.contains(
            &"excerpt: template `verdict` places no {{excerpts}}; nothing was read".to_owned()
        ),
        "{:?}",
        set.notes
    );
}

#[tokio::test]
async fn step_pass_with_no_roots_is_the_empty_audit() {
    let app = BTreeMap::new();
    let set = step_pass(
        &phase_spec(),
        PassInput::default(),
        &app,
        &MinimalScrubber::new([]),
    )
    .await
    .excerpts;

    assert_eq!(set.audit.provider_set, vec![BUILTIN_ID.to_owned()]);
    assert!(set.audit.roots.is_empty());
    assert_eq!((set.audit.considered, set.audit.selected), (0, 0));
    assert_eq!(set.audit.caps, resolve_excerpt_caps(&app).0);
    assert!(set.audit.files.is_empty());
    assert!(set.files.is_empty());
    assert!(set.notes.is_empty(), "{:?}", set.notes);
}

#[tokio::test]
async fn step_pass_drops_a_file_the_scrubber_refuses() {
    let dir = tempfile::tempdir().expect("a throwaway root");
    write(
        dir.path(),
        "src/lib.rs",
        b"// -----BEGIN RSA PRIVATE KEY-----\npub fn marker() {}\n",
    );
    let mut input = readable_input(dir.path());
    input.notes = Vec::new();

    let set = step_pass(
        &phase_spec(),
        input,
        &BTreeMap::new(),
        &MinimalScrubber::new([]),
    )
    .await
    .excerpts;

    assert!(set.files.is_empty(), "{:?}", set.files);
    assert_eq!(set.audit.selected, 1, "the ranker chose it and paid for it");
    assert!(
        set.notes.contains(
            &"excerpt: `htui:src/lib.rs` dropped; the scrubber refused it (rule `private_key_pem`)"
                .to_owned()
        ),
        "{:?}",
        set.notes
    );
}

#[tokio::test]
async fn step_pass_never_persists_a_note_naming_a_masked_path() {
    // Review finding M-1. `select`'s own notes name `repo:path` as the reader listed it. A file
    // under a directory named after a known secret that the reader lists but cannot read — here,
    // bytes that are not UTF-8 — would have put the secret in the stored record.
    //
    // It no longer would: the record-wide pass ([`TrimRecord::to_value`], MOD-32) masks
    // `trim_record.notes` before the write, and that is the first line of defence. This case is
    // kept as the second, and for a narrower reason than safety — it pins the note's **wording**,
    // that a withheld note reads as a withheld note rather than as "a file in repo
    // `[REDACTED]` dropped", which names a value no reader can resolve. (An oversize file cannot
    // reach this note through `FsRepoReader`: the walk's skip rule 5 never lists it, so it names
    // nothing.)
    let secret = "hunter2hunter2";
    let dir = tempfile::tempdir().expect("a throwaway root");
    write(
        dir.path(),
        &format!("{secret}/bad.rs"),
        b"fn x() {}\n// \xff\xfe\n",
    );
    let input = PassInput {
        roots: vec![fs_root(dir.path())],
        touched_prefixes: vec![PathPrefix::parse(&format!("{secret}/bad.rs"), "htui")],
        notes: Vec::new(),
        changed_paths: Vec::new(),
    };

    let set = step_pass(
        &phase_spec(),
        input,
        &BTreeMap::new(),
        &MinimalScrubber::new([secret.to_owned()]),
    )
    .await
    .excerpts;

    assert!(set.files.is_empty(), "{:?}", set.files);
    assert!(!set.notes.is_empty(), "the unreadable file is still noted");
    for note in &set.notes {
        assert!(
            !note.contains(secret),
            "a note names a masked string: {note}"
        );
    }
    assert!(
        set.notes.contains(
            &"excerpt: a note was withheld; it named a string the scrubber masks or refuses"
                .to_owned()
        ),
        "{:?}",
        set.notes
    );
}

// ---------------------------------------------------------------------------------------------
// MOD-9 D120: `step_pass` — one walk for the excerpts and the `glob` file set
// ---------------------------------------------------------------------------------------------

/// A project `glob` skill over `globs`, versioned, so `needs_files` counts it.
fn glob_skill(globs: &[&str]) -> BoundSkill {
    BoundSkill {
        skill_id: SkillId::new(),
        name: "globbed".to_owned(),
        version: Some(1),
        position: 0,
        body: "Mind the globs.\n".to_owned(),
        level: BindingLevel::Project,
        activation: Activation::Glob,
        globs: globs.iter().map(|glob| (*glob).to_owned()).collect(),
    }
}

/// `phase_spec()` under the default `verdict` body, which places `{{skills}}` and not
/// `{{excerpts}}`, carrying `skills`.
fn verdict_spec(skills: Vec<BoundSkill>) -> PromptSpec {
    let mut spec = phase_spec();
    spec.template.name = "verdict".to_owned();
    spec.body = body_of("verdict")
        .expect("`verdict` is a default body")
        .to_owned();
    spec.skills = skills;
    spec
}

/// Every `(repo, path)` of a file set, in its byte order.
fn file_rows(files: &htui_core::model::StepFiles) -> Vec<(String, String)> {
    files
        .repos()
        .flat_map(|(repo, paths)| {
            paths
                .iter()
                .map(move |path| (repo.to_owned(), path.clone()))
        })
        .collect()
}

#[tokio::test]
async fn step_pass_lists_for_a_glob_skill_when_the_body_places_no_excerpts() {
    let dir = tempfile::tempdir().expect("a throwaway root");
    write(dir.path(), "src/lib.rs", b"pub fn marker() {}\n");
    let input = readable_input(dir.path());
    let caller_notes = input.notes.clone();

    let pass = step_pass(
        &verdict_spec(vec![glob_skill(&["**/*.rs"])]),
        input,
        &BTreeMap::new(),
        &MinimalScrubber::new([]),
    )
    .await;

    assert!(pass.files.is_reached("htui"), "{:?}", pass.files);
    assert_eq!(
        file_rows(&pass.files),
        vec![("htui".to_owned(), "src/lib.rs".to_owned())]
    );
    assert!(pass.excerpts.files.is_empty(), "{:?}", pass.excerpts.files);
    assert_eq!(pass.excerpts.audit.considered, 0);
    assert_eq!(
        pass.excerpts.audit.roots,
        vec![RootRecord {
            repo: "htui".to_owned(),
            source: RootSource::RunStepTree,
            scan_truncated: false,
        }]
    );
    assert!(
        pass.excerpts.notes.starts_with(&caller_notes),
        "the caller's notes go first: {:?}",
        pass.excerpts.notes
    );
    assert!(
        pass.excerpts.notes.contains(
            &"excerpt: template `verdict` places no {{excerpts}}; the walk listed files for glob \
              skills only"
                .to_owned()
        ),
        "{:?}",
        pass.excerpts.notes
    );
}

#[tokio::test]
async fn step_pass_skips_the_walk_without_excerpts_or_a_glob_winner() {
    let dir = tempfile::tempdir().expect("a throwaway root");
    write(dir.path(), "src/lib.rs", b"pub fn marker() {}\n");
    let unversioned = BoundSkill {
        version: None,
        ..glob_skill(&["**/*.rs"])
    };

    for skills in [Vec::new(), vec![unversioned]] {
        let pass = step_pass(
            &verdict_spec(skills.clone()),
            readable_input(dir.path()),
            &BTreeMap::new(),
            &MinimalScrubber::new([]),
        )
        .await;

        assert!(
            pass.files.is_empty(),
            "no walk for {skills:?}: {:?}",
            pass.files
        );
        assert!(
            pass.excerpts.notes.contains(
                &"excerpt: template `verdict` places no {{excerpts}}; nothing was read".to_owned()
            ),
            "{:?}",
            pass.excerpts.notes
        );
    }
}

#[tokio::test]
async fn step_pass_narrows_files_to_touched_prefixes() {
    let dir = tempfile::tempdir().expect("a throwaway root");
    write(dir.path(), "src/lib.rs", b"pub fn marker() {}\n");
    write(dir.path(), "docs/a.md", b"# A\n");

    let pass = step_pass(
        &verdict_spec(vec![glob_skill(&["**/*.rs"])]),
        readable_input(dir.path()),
        &BTreeMap::new(),
        &MinimalScrubber::new([]),
    )
    .await;

    assert!(pass.files.is_reached("htui"));
    assert_eq!(
        file_rows(&pass.files),
        vec![("htui".to_owned(), "src/lib.rs".to_owned())],
        "`docs/a.md` is under no touched prefix"
    );
}

#[tokio::test]
async fn step_pass_feeds_changed_paths_to_tier_2() {
    let dir = tempfile::tempdir().expect("a throwaway root");
    write(dir.path(), "src/lib.rs", b"pub fn marker() {}\n");
    write(dir.path(), "src/other.rs", b"pub fn other() {}\n");
    let mut input = readable_input(dir.path());
    input.changed_paths = vec![RepoPath {
        repo: "htui".to_owned(),
        path: "src/other.rs".to_owned(),
    }];
    // A placed `glob` winner, so the file set is built from the listing (MOD-9 D120).
    let mut spec = phase_spec();
    spec.skills = vec![glob_skill(&["**/*.rs"])];

    let pass = step_pass(&spec, input, &BTreeMap::new(), &MinimalScrubber::new([])).await;

    assert!(
        pass.excerpts
            .files
            .iter()
            .any(|file| file.path == "src/other.rs" && file.reason == ExcerptReason::PrevDiff),
        "{:?}",
        pass.excerpts.files
    );
    assert_eq!(
        file_rows(&pass.files),
        vec![
            ("htui".to_owned(), "src/lib.rs".to_owned()),
            ("htui".to_owned(), "src/other.rs".to_owned()),
        ],
        "the touched file, and the changed one"
    );
}

#[tokio::test]
async fn step_pass_withholds_an_unmaskable_path_from_files() {
    let dir = tempfile::tempdir().expect("a throwaway root");
    write(dir.path(), "src/lib.rs", b"pub fn marker() {}\n");
    write(
        dir.path(),
        "src/sk-live0123456789abcdefghij.rs",
        b"pub fn live() {}\n",
    );
    let mut input = readable_input(dir.path());
    input.touched_prefixes = Vec::new();

    let pass = step_pass(
        &verdict_spec(vec![glob_skill(&["**/*.rs"])]),
        input,
        &BTreeMap::new(),
        &MinimalScrubber::new([]),
    )
    .await;

    assert_eq!(
        file_rows(&pass.files),
        vec![("htui".to_owned(), "src/lib.rs".to_owned())]
    );
    assert!(
        pass.excerpts.notes.contains(
            &"skills: 1 path(s) withheld from glob matching; the scrubber refused them".to_owned()
        ),
        "{:?}",
        pass.excerpts.notes
    );
    for note in &pass.excerpts.notes {
        assert!(!note.contains("sk-live"), "a note names the path: {note}");
    }
}

/// MOD-9 D120 (review finding 1): with no placed, versioned `glob` winner, `select` never reads the
/// file set, so none is built from the listing: it holds the changed paths alone, scrub-filtered,
/// and no `skills:` withheld note is left — whether the body places `{{excerpts}}` or not.
#[tokio::test]
async fn step_pass_builds_no_listing_file_set_without_a_glob_winner() {
    let dir = tempfile::tempdir().expect("a throwaway root");
    write(dir.path(), "src/lib.rs", b"pub fn marker() {}\n");
    write(dir.path(), "src/other.rs", b"pub fn other() {}\n");
    write(
        dir.path(),
        "src/sk-live0123456789abcdefghij.rs",
        b"pub fn live() {}\n",
    );
    let changed = vec![
        RepoPath {
            repo: "htui".to_owned(),
            path: "src/other.rs".to_owned(),
        },
        RepoPath {
            repo: "htui".to_owned(),
            path: "src/sk-live0123456789abcdefghij.rs".to_owned(),
        },
    ];

    for spec in [phase_spec(), verdict_spec(Vec::new())] {
        let mut input = readable_input(dir.path());
        input.touched_prefixes = Vec::new();
        input.changed_paths = changed.clone();

        let pass = step_pass(&spec, input, &BTreeMap::new(), &MinimalScrubber::new([])).await;

        assert_eq!(
            file_rows(&pass.files),
            vec![("htui".to_owned(), "src/other.rs".to_owned())],
            "`{}`: the changed paths alone, the refused one withheld",
            spec.template.name
        );
        assert!(
            !pass
                .excerpts
                .notes
                .iter()
                .any(|note| note.starts_with("skills:")),
            "`{}`: no glob winner, so no withheld note: {:?}",
            spec.template.name,
            pass.excerpts.notes
        );
    }
}

/// MOD-9 D132 (review finding 3): on the glob-only branch — `{{skills}}` placed with a `glob`
/// winner, `{{excerpts}}` not — the listing's own notes are withheld when the scrubber would
/// change them. `FsRepoReader` prunes a denied file inside its walk, so the listing's notes that
/// name a string are the per-repo ones; here a repo whose slug is a session secret has no readable
/// root, and the walk's "no readable root for repo `…`" note would carry the secret.
#[tokio::test]
async fn step_pass_withholds_a_listing_note_on_the_glob_only_branch() {
    let secret = "hunter2hunter2";
    let dir = tempfile::tempdir().expect("a throwaway root");
    write(dir.path(), "src/lib.rs", b"pub fn marker() {}\n");
    let input = PassInput {
        roots: vec![
            fs_root(dir.path()),
            RepoRoot {
                repo: secret.to_owned(),
                root: std::path::PathBuf::new(),
                source: RootSource::NoPath,
            },
        ],
        touched_prefixes: vec![PathPrefix::parse("src/lib.rs", "htui")],
        notes: Vec::new(),
        changed_paths: Vec::new(),
    };
    let scrubber = MinimalScrubber::new([secret.to_owned()]);
    let mut spec = verdict_spec(vec![glob_skill(&["**/*.rs"])]);

    let pass = step_pass(&spec, input, &BTreeMap::new(), &scrubber).await;

    assert!(
        pass.excerpts.notes.contains(
            &"excerpt: a note was withheld; it named a string the scrubber masks or refuses"
                .to_owned()
        ),
        "{:?}",
        pass.excerpts.notes
    );
    for note in &pass.excerpts.notes {
        assert!(!note.contains(secret), "a note names the secret: {note}");
    }
    spec.excerpts = pass.excerpts;
    spec.step_files = pass.files;
    let assembled = assemble(&spec, &scrubber).expect("the spec assembles");
    assert!(
        assembled.trim.to_value(&scrubber).is_ok(),
        "the record scrubs clean"
    );
}

/// MOD-9 D132 (review finding 4): the caller's notes are withheld as the pass's are. An engine
/// note carries an isolator's stderr, which can name a credential-shaped checkout path; kept, it
/// would make the record refuse (`TrimRecord::to_value`) and fail the step.
#[tokio::test]
async fn step_pass_withholds_an_unmaskable_caller_note() {
    let dir = tempfile::tempdir().expect("a throwaway root");
    write(dir.path(), "src/lib.rs", b"pub fn marker() {}\n");
    let withheld =
        "excerpt: a note was withheld; it named a string the scrubber masks or refuses".to_owned();
    let scrubber = MinimalScrubber::new([]);

    for mut spec in [phase_spec(), verdict_spec(Vec::new())] {
        let mut input = readable_input(dir.path());
        input.notes = vec![
            "changed paths unavailable: cannot lock /srv/sk-live0123456789abcdefghij-checkout/.git/index.lock"
                .to_owned(),
            "excerpt: a caller's own note".to_owned(),
        ];

        let pass = step_pass(&spec, input, &BTreeMap::new(), &scrubber).await;

        assert_eq!(
            pass.excerpts.notes[..2],
            [withheld.clone(), "excerpt: a caller's own note".to_owned()],
            "`{}`: withheld in place, first: {:?}",
            spec.template.name,
            pass.excerpts.notes
        );
        spec.excerpts = pass.excerpts;
        spec.step_files = pass.files;
        let assembled = assemble(&spec, &scrubber).expect("the spec assembles");
        assert!(
            assembled.trim.to_value(&scrubber).is_ok(),
            "`{}`: the record scrubs clean",
            spec.template.name
        );
    }
}
