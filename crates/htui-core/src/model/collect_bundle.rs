//! The branch return of an enrolled run (MOD-47 M3, D3): a run branch bundled on the worker's box,
//! carried through Postgres in 256 KiB chunks and settled on the box of the person who collects.
//!
//! Every name here says `collect_bundle`: `bundle.rs` and `pg_bundles.rs` mean prompt and skill
//! bundles.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::{AgentBox, BoxProbe, OsFamily, RepoId, RunId, is_sha256_hex};

/// The size of one chunk a worker uploads, in bytes (D3). A chunk is at most this long; the last
/// one is usually shorter.
pub const COLLECT_BUNDLE_CHUNK: usize = 256 * 1024;

/// The largest bundle a worker may stage, in bytes (D3): 512 MiB.
pub const ENROLLED_BUNDLE_CAP: u64 = 512 << 20;

/// What a worker announces before it uploads a bundle (`begin`).
///
/// `size == 0` exactly when `tip == base`: that is the "nothing to collect" marker, completed by
/// `finish` with zero chunks and the sha256 of the empty input ([`EMPTY_SHA256`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewCollectBundle {
    /// `run_collect_bundle.run_id`.
    pub run: RunId,
    /// `run_collect_bundle.repo_id`.
    pub repo: RepoId,
    /// The run branch's tip: 40 lowercase hex.
    pub tip: String,
    /// The commit the bundle is made against (the clone's seed base): 40 lowercase hex.
    pub base: String,
    /// The bundle's length in bytes, at most [`ENROLLED_BUNDLE_CAP`].
    pub size: u64,
    /// The sha256 of the whole bundle: 64 lowercase hex.
    pub sha256: String,
}

/// The sha256 of no bytes, the digest a "nothing to collect" marker carries.
pub const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";

impl NewCollectBundle {
    /// Why both stores refuse this announcement before writing, or `None`: a `tip` or `base` that
    /// is not 40 lowercase hex, a `sha256` that is not 64, a `size` over [`ENROLLED_BUNDLE_CAP`], a
    /// zero `size` with `tip != base`, or a non-zero one with `tip == base`.
    #[must_use]
    pub fn refusal(&self) -> Option<String> {
        for (column, value) in [("tip", &self.tip), ("base", &self.base)] {
            if !is_commit_hash(value) {
                return Some(collect_bundle_bad_hash(column, value));
            }
        }
        if !is_sha256_hex(&self.sha256) {
            return Some(collect_bundle_bad_hash("sha256", &self.sha256));
        }
        if self.size > ENROLLED_BUNDLE_CAP {
            return Some(collect_bundle_too_large(self.size, ENROLLED_BUNDLE_CAP));
        }
        if (self.size == 0) != (self.tip == self.base) {
            return Some(collect_bundle_marker_mismatch(
                self.size, &self.tip, &self.base,
            ));
        }
        if self.size == 0 && self.sha256 != EMPTY_SHA256 {
            return Some(collect_bundle_bad_hash("sha256", &self.sha256));
        }
        None
    }

    /// Whether this is the "nothing to collect" marker (`tip == base`, no bytes).
    #[must_use]
    pub fn is_empty_marker(&self) -> bool {
        self.size == 0
    }
}

/// What is stored of one bundle, as `meta` answers it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollectBundleMeta {
    /// `run_collect_bundle.run_id`.
    pub run: RunId,
    /// `run_collect_bundle.repo_id`.
    pub repo: RepoId,
    /// The run branch's tip.
    pub tip: String,
    /// The commit the bundle is made against.
    pub base: String,
    /// The announced length in bytes.
    pub size: u64,
    /// The announced sha256 of the whole bundle.
    pub sha256: String,
    /// How many chunks are stored so far.
    pub chunks: u32,
    /// Whether `finish` verified the count, the size and the digest.
    pub complete: bool,
    /// When the upload began.
    pub uploaded_at: DateTime<Utc>,
}

/// What an enrolled worker reports about its own box (D5): the box probe, one `agent_box` row per
/// enabled agent, and the OS family and architecture the target probe records.
///
/// `PartialEq` only: [`AgentBox`] carries a `quota` document and derives no `Eq`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EnrolledProbeReport {
    /// The box probe; `probe.box_id` is the reporting worker's box.
    pub probe: BoxProbe,
    /// The agent rows of that box (each `box_id` is the same box).
    pub agents: Vec<AgentBox>,
    /// `box.os_family`.
    pub os_family: OsFamily,
    /// `box.arch`.
    pub arch: String,
}

/// Whether `text` is 40 lowercase hex digits (a SHA-1 commit hash as git prints it).
fn is_commit_hash(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// The longest value a refusal sentence echoes back: what a worker sent is untrusted text.
const ECHOED_CHARS: usize = 64;

/// `value` cut to [`ECHOED_CHARS`] characters, with an ellipsis when it was longer.
fn echoed(value: &str) -> String {
    let mut chars = value.chars();
    let mut head: String = chars.by_ref().take(ECHOED_CHARS).collect();
    if chars.next().is_some() {
        head.push('\u{2026}');
    }
    head
}

/// The sentence for a bundle hash column that is not lowercase hex of the right length. The
/// echoed `value` is cut to 64 characters.
#[must_use]
pub fn collect_bundle_bad_hash(column: &str, value: &str) -> String {
    let value = echoed(value);
    format!(
        "run_collect_bundle.{column} `{value}` is not the lowercase hex digest it must be \
         (40 characters for a commit, 64 for the bundle's sha256)"
    )
}

/// The sentence for a bundle over the cap.
#[must_use]
pub fn collect_bundle_too_large(size: u64, cap: u64) -> String {
    format!("the branch bundle is {size} bytes, over the {cap}-byte limit for an enrolled box")
}

/// The sentence for a size that disagrees with the tip and the base: zero bytes exactly when the
/// branch has nothing past its base.
#[must_use]
pub fn collect_bundle_marker_mismatch(size: u64, tip: &str, base: &str) -> String {
    let (tip, base) = (echoed(tip), echoed(base));
    format!(
        "a branch bundle is empty exactly when its tip equals its base, and this one has {size} \
         bytes with tip {tip} and base {base}"
    )
}

/// The sentence for a chunk that is out of order, repeated, too long, or past the announced size.
#[must_use]
pub fn collect_bundle_bad_chunk(seq: u32, expected: u32, len: usize) -> String {
    format!(
        "branch bundle chunk {seq} ({len} bytes) refused: the next chunk is {expected} and a \
         chunk is at most {COLLECT_BUNDLE_CHUNK} bytes within the announced size"
    )
}

/// The sentence for a finish over an upload that is not whole.
#[must_use]
pub fn collect_bundle_incomplete(got: u64, size: u64, chunks: u32) -> String {
    format!("the branch bundle upload is incomplete: {got} of {size} bytes in {chunks} chunks")
}

/// The sentence for a finish whose bytes do not hash to the announced digest.
#[must_use]
pub fn collect_bundle_hash_mismatch() -> String {
    "the branch bundle's sha256 does not match the one announced".to_owned()
}

/// The sentence for an upload step on a pair nobody began.
#[must_use]
pub fn collect_bundle_not_begun(run: RunId, repo: RepoId) -> String {
    format!("no branch bundle upload is open for run {run} and repo {repo}")
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;
    use crate::model::{BoxId, ProbedTool};

    const TIP: &str = "2222222222222222222222222222222222222222";
    const BASE: &str = "1111111111111111111111111111111111111111";

    fn announce(size: u64, tip: &str, base: &str, sha: &str) -> NewCollectBundle {
        NewCollectBundle {
            run: RunId::new(),
            repo: RepoId::new(),
            tip: tip.to_owned(),
            base: base.to_owned(),
            size,
            sha256: sha.to_owned(),
        }
    }

    #[test]
    fn announcement_shape_is_checked() {
        let sha = "ab".repeat(32);
        assert_eq!(announce(10, TIP, BASE, &sha).refusal(), None);
        assert_eq!(announce(0, TIP, TIP, EMPTY_SHA256).refusal(), None);
        assert!(announce(10, "abc", BASE, &sha).refusal().is_some());
        assert!(announce(10, TIP, BASE, "xyz").refusal().is_some());
        assert!(announce(0, TIP, BASE, &sha).refusal().is_some());
        assert!(announce(5, TIP, TIP, &sha).refusal().is_some());
        assert!(announce(0, TIP, TIP, &sha).refusal().is_some());
        assert!(
            announce(ENROLLED_BUNDLE_CAP + 1, TIP, BASE, &sha)
                .refusal()
                .is_some()
        );
        assert_eq!(
            announce(ENROLLED_BUNDLE_CAP, TIP, BASE, &sha).refusal(),
            None
        );
    }

    #[test]
    fn a_refusal_echoes_at_most_64_characters_of_what_was_sent() {
        let long = "x".repeat(10_000);
        let sha = "ab".repeat(32);
        for refusal in [
            announce(10, &long, BASE, &sha).refusal(),
            announce(10, TIP, &long, &sha).refusal(),
            announce(10, TIP, BASE, &long).refusal(),
        ] {
            let sentence = refusal.expect("a bad hash is refused");
            assert!(sentence.len() < 400, "{} bytes", sentence.len());
            assert!(sentence.contains(&format!("{}\u{2026}", "x".repeat(64))));
            assert!(!sentence.contains(&"x".repeat(65)));
        }
        let wide = "é".repeat(100);
        let sentence = collect_bundle_bad_hash("tip", &wide);
        assert!(sentence.contains(&format!("{}\u{2026}", "é".repeat(64))));
        // A value of exactly 64 characters is echoed whole, with no ellipsis.
        let exact = "y".repeat(64);
        let sentence = collect_bundle_marker_mismatch(5, &exact, BASE);
        assert!(sentence.contains(&format!("tip {exact} and")));
        // A well-formed hash passes through untouched.
        assert!(collect_bundle_bad_hash("tip", TIP).contains(TIP));
    }

    #[test]
    fn the_empty_digest_is_the_sha256_of_nothing() {
        use sha2::{Digest as _, Sha256};
        let digest = Sha256::digest(b"");
        let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(hex, EMPTY_SHA256);
    }

    #[test]
    fn the_new_dtos_round_trip_through_json() {
        let new = announce(10, TIP, BASE, &"cd".repeat(32));
        let json = serde_json::to_string(&new).expect("serialise");
        assert_eq!(
            serde_json::from_str::<NewCollectBundle>(&json).expect("parse"),
            new
        );

        let meta = CollectBundleMeta {
            run: new.run,
            repo: new.repo,
            tip: new.tip.clone(),
            base: new.base.clone(),
            size: new.size,
            sha256: new.sha256.clone(),
            chunks: 3,
            complete: true,
            uploaded_at: Utc::now(),
        };
        let json = serde_json::to_string(&meta).expect("serialise");
        assert_eq!(
            serde_json::from_str::<CollectBundleMeta>(&json).expect("parse"),
            meta
        );

        let box_id = BoxId::new();
        let report = EnrolledProbeReport {
            probe: BoxProbe {
                box_id,
                os_version: "24.04".to_owned(),
                cpu: "x86_64".to_owned(),
                ram_mb: Some(1024),
                gpu_present: false,
                gpu_vendor: None,
                tools: vec![ProbedTool {
                    name: "git".to_owned(),
                    version: "2.50".to_owned(),
                    path: "/usr/bin/git".to_owned(),
                }],
                probed_tags: vec!["git".to_owned()],
                htui_version: "0.2.0".to_owned(),
                spec_digest: "ef".repeat(32),
                probed_at: Utc::now(),
            },
            agents: Vec::new(),
            os_family: OsFamily::Linux,
            arch: "x86_64".to_owned(),
        };
        let json = serde_json::to_string(&report).expect("serialise");
        assert_eq!(
            serde_json::from_str::<EnrolledProbeReport>(&json).expect("parse"),
            report
        );
    }
}
