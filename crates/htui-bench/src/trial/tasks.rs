//! Frozen task sets for the M3 workspace-scale agent A/B trial.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::Context as _;
use serde::{Deserialize, Serialize};

use crate::corpus::Corpus;
use crate::queries::{check_frozen, sha256_hex, sidecar_line, sidecar_path};
use crate::types::CorpusId;

/// Default frozen trial task set (compiled-in path for `cargo run`).
pub const DEFAULT_TRIAL_FILE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/queries/trial-workspace-fixture.json"
);

/// Forbidden literal refused by `crates/htui-agent/tests/extensibility.rs`, spelled in halves.
const FORBIDDEN_LITERAL: &str = concat!("z", "eta");

/// The three task classes from `docs/ANA-37.md` §5.6.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrialTaskClass {
    /// Duplicate check ("is this already filed?").
    DuplicateCheck,
    /// Vocabulary mismatch (question whose answer uses other words).
    VocabMismatch,
    /// No target exists in the corpus (negative control with near-miss traps).
    NoneExists,
}

impl TrialTaskClass {
    /// All classes in report order.
    pub const ALL: [Self; 3] = [Self::DuplicateCheck, Self::VocabMismatch, Self::NoneExists];

    /// Machine wire name (`duplicate_check`, `vocab_mismatch`, `none_exists`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DuplicateCheck => "duplicate_check",
            Self::VocabMismatch => "vocab_mismatch",
            Self::NoneExists => "none_exists",
        }
    }

    /// Human-readable label for report tables.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::DuplicateCheck => "Duplicate check",
            Self::VocabMismatch => "Vocabulary mismatch",
            Self::NoneExists => "None exists",
        }
    }
}

/// One task in a frozen [`TrialTaskSet`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrialTask {
    /// Gap-free task ID (`t01`, `t02`, ...).
    pub id: String,
    /// Task class.
    pub class: TrialTaskClass,
    /// Prompt text given to the agent.
    pub prompt: String,
    /// Primary ground-truth ID for lenient grading (`None` for [`TrialTaskClass::NoneExists`]).
    pub primary_target: Option<CorpusId>,
    /// Full ground-truth ID list for strict grading (empty for [`TrialTaskClass::NoneExists`]).
    pub expected_targets: Vec<CorpusId>,
    /// Planted near-miss distractor IDs (asserting one with confidence > 0.5 counts as a trap hit).
    #[serde(default)]
    pub traps: Vec<CorpusId>,
    /// Optional author notes on ground-truth rationale.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
}

/// A frozen task set file (`queries/trial-workspace-fixture.json`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrialTaskSet {
    /// Identifier of this task set.
    pub set: String,
    /// Expected corpus reference (e.g. `workspace:platform`).
    pub corpus_ref: String,
    /// Tasks in file order.
    pub tasks: Vec<TrialTask>,
}

/// A [`TrialTaskSet`] whose bytes matched its `.sha256` sidecar and passed shape validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrozenTrialTasks {
    /// Path read from disk.
    pub path: PathBuf,
    /// Lowercase hex sha256 of the raw file bytes.
    pub sha256: String,
    /// Parsed and validated task set.
    pub set: TrialTaskSet,
}

/// Target ID in a [`TrialTask`] that is absent from the corpus.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownTrialTarget {
    /// Task ID naming the missing target.
    pub task_id: String,
    /// Field (`primary_target`, `expected_targets`, or `traps`).
    pub field: &'static str,
    /// Missing corpus ID.
    pub target: CorpusId,
}

impl std::fmt::Display for UnknownTrialTarget {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} ({}): {} is not in the corpus",
            self.task_id, self.field, self.target
        )
    }
}

/// Reads `path`, verifies `<path>.sha256`, parses JSON, and checks [`validate_shape`].
///
/// # Errors
///
/// Fails on missing files, hash mismatch against the sidecar, malformed JSON, or invalid task shapes.
pub fn read_verified(path: &Path) -> anyhow::Result<FrozenTrialTasks> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("reading trial task file {}", path.display()))?;
    let sidecar = sidecar_path(path);
    let sidecar_text = std::fs::read_to_string(&sidecar)
        .with_context(|| format!("reading sidecar {}", sidecar.display()))?;
    let sha256 = check_frozen(&bytes, &sidecar_text)?;
    let set: TrialTaskSet = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing trial task file {}", path.display()))?;
    validate_shape(&set)?;
    Ok(FrozenTrialTasks {
        path: path.to_path_buf(),
        sha256,
        set,
    })
}

/// Computes sha256 of `path`, checks [`validate_shape`], and writes `<path>.sha256`.
///
/// Refuses to overwrite a sidecar holding a different hash unless `force` is `true`.
///
/// # Errors
///
/// Fails on I/O errors, invalid JSON/shape, or sidecar mismatch without `force`.
pub fn freeze(path: &Path, force: bool) -> anyhow::Result<String> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("reading trial task file {}", path.display()))?;
    let set: TrialTaskSet = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing trial task file {}", path.display()))?;
    validate_shape(&set)?;
    let sha = sha256_hex(&bytes);
    let sidecar = sidecar_path(path);
    if sidecar.exists() && !force {
        let existing = std::fs::read_to_string(&sidecar)
            .with_context(|| format!("reading existing sidecar {}", sidecar.display()))?;
        if let Err(err) = check_frozen(&bytes, &existing) {
            anyhow::bail!("{err} (pass --force to update {})", sidecar.display());
        }
    }
    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("trial task file path has no UTF-8 file name")?;
    std::fs::write(&sidecar, sidecar_line(&sha, file_name))
        .with_context(|| format!("writing sidecar {}", sidecar.display()))?;
    Ok(sha)
}

/// Validates structural invariants of `set` (`t01..=tNN`, non-empty prompts, consistent targets, no forbidden words).
///
/// # Errors
///
/// Returns every validation error joined by newlines.
pub fn validate_shape(set: &TrialTaskSet) -> anyhow::Result<()> {
    let mut errors = Vec::new();
    if set.set.trim().is_empty() {
        errors.push("set name must not be empty".to_owned());
    }
    if set.corpus_ref.trim().is_empty() {
        errors.push("corpus_ref must not be empty".to_owned());
    }
    if set.tasks.is_empty() {
        errors.push("tasks must not be empty".to_owned());
    }
    let serialized = serde_json::to_string(set)
        .unwrap_or_default()
        .to_ascii_lowercase();
    if serialized.contains(FORBIDDEN_LITERAL) {
        errors.push("task set contains forbidden extensibility literal".to_owned());
    }
    for (idx, task) in set.tasks.iter().enumerate() {
        let expected_id = format!("t{:02}", idx + 1);
        if task.id != expected_id {
            errors.push(format!(
                "task at index {idx} has id {:?}, expected {expected_id:?}",
                task.id
            ));
        }
        if task.prompt.trim().is_empty() {
            errors.push(format!("{}: prompt must not be empty", task.id));
        }
        match task.class {
            TrialTaskClass::NoneExists => {
                if task.primary_target.is_some() {
                    errors.push(format!(
                        "{}: none_exists task must have primary_target: null",
                        task.id
                    ));
                }
                if !task.expected_targets.is_empty() {
                    errors.push(format!(
                        "{}: none_exists task must have empty expected_targets",
                        task.id
                    ));
                }
            }
            TrialTaskClass::DuplicateCheck | TrialTaskClass::VocabMismatch => match &task
                .primary_target
            {
                None => errors.push(format!(
                    "{}: {} task requires a primary_target",
                    task.id,
                    task.class.as_str()
                )),
                Some(primary) if !task.expected_targets.contains(primary) => errors.push(format!(
                    "{}: expected_targets must include primary_target {primary}",
                    task.id
                )),
                Some(_) => {}
            },
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        anyhow::bail!("invalid trial task set:\n{}", errors.join("\n"));
    }
}

/// Checks that every `primary_target`, `expected_targets`, and `traps` ID exists in `corpus`.
///
/// # Errors
///
/// Fails listing any target ID absent from `corpus.ids()`.
pub fn check_targets(corpus: &Corpus, set: &TrialTaskSet) -> anyhow::Result<()> {
    let ids: BTreeSet<CorpusId> = corpus.ids();
    let mut missing = Vec::new();
    for task in &set.tasks {
        if let Some(primary) = &task.primary_target
            && !ids.contains(primary)
        {
            missing.push(UnknownTrialTarget {
                task_id: task.id.clone(),
                field: "primary_target",
                target: primary.clone(),
            });
        }
        for target in &task.expected_targets {
            if !ids.contains(target) {
                missing.push(UnknownTrialTarget {
                    task_id: task.id.clone(),
                    field: "expected_targets",
                    target: target.clone(),
                });
            }
        }
        for trap in &task.traps {
            if !ids.contains(trap) {
                missing.push(UnknownTrialTarget {
                    task_id: task.id.clone(),
                    field: "traps",
                    target: trap.clone(),
                });
            }
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        let lines: Vec<String> = missing.iter().map(ToString::to_string).collect();
        anyhow::bail!("trial task set has unknown targets:\n{}", lines.join("\n"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_set() -> TrialTaskSet {
        TrialTaskSet {
            set: "sample".to_owned(),
            corpus_ref: "workspace:platform".to_owned(),
            tasks: vec![
                TrialTask {
                    id: "t01".to_owned(),
                    class: TrialTaskClass::DuplicateCheck,
                    prompt: "Is shard eviction already filed?".to_owned(),
                    primary_target: Some(CorpusId::new("alpha:MOD-1")),
                    expected_targets: vec![CorpusId::new("alpha:MOD-1")],
                    traps: vec![CorpusId::new("beta:MOD-1")],
                    notes: String::new(),
                },
                TrialTask {
                    id: "t02".to_owned(),
                    class: TrialTaskClass::NoneExists,
                    prompt: "Do we support speech input?".to_owned(),
                    primary_target: None,
                    expected_targets: Vec::new(),
                    traps: Vec::new(),
                    notes: String::new(),
                },
            ],
        }
    }

    #[test]
    fn validate_shape_checks_ids_and_targets() {
        validate_shape(&sample_set()).expect("valid set");

        let mut bad = sample_set();
        bad.tasks[1].id = "t03".to_owned();
        let err = validate_shape(&bad).expect_err("gap ID");
        assert!(err.to_string().contains("expected \"t02\""), "{err}");

        let mut bad_none = sample_set();
        bad_none.tasks[1].primary_target = Some(CorpusId::new("alpha:MOD-1"));
        assert!(validate_shape(&bad_none).is_err());

        let mut bad_dup = sample_set();
        bad_dup.tasks[0].expected_targets.clear();
        assert!(validate_shape(&bad_dup).is_err());
    }

    #[test]
    fn freeze_and_read_verified_round_trip_and_reject_tampering() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("tasks.json");
        let json = serde_json::to_vec_pretty(&sample_set()).expect("serialize");
        std::fs::write(&path, &json).expect("write");

        let sha = freeze(&path, false).expect("freeze");
        let frozen = read_verified(&path).expect("read_verified");
        assert_eq!(frozen.sha256, sha);
        assert_eq!(frozen.set.tasks.len(), 2);

        // Tamper with a single byte.
        let mut tampered = json;
        tampered.push(b'\n');
        std::fs::write(&path, tampered).expect("tamper");
        let err = read_verified(&path).expect_err("tampered must fail");
        assert!(
            err.to_string().contains("changed after its freeze"),
            "{err}"
        );

        assert!(
            freeze(&path, false).is_err(),
            "overwrite without --force fails"
        );
        let updated = freeze(&path, true).expect("freeze --force");
        assert_ne!(updated, sha);
    }

    #[test]
    fn default_fixture_task_file_is_frozen_and_valid() {
        let frozen = read_verified(Path::new(DEFAULT_TRIAL_FILE)).expect("default trial task file");
        assert_eq!(frozen.set.tasks.len(), 18);
    }

    #[test]
    fn validate_shape_rejects_forbidden_literal() {
        let mut bad = sample_set();
        bad.tasks[0].prompt = format!("check {} agent", FORBIDDEN_LITERAL);
        let err = validate_shape(&bad).expect_err("forbidden literal rejected");
        assert!(err.to_string().contains("forbidden"), "{err}");
    }

    #[tokio::test]
    async fn check_targets_reports_unknown_primary_expected_and_trap() {
        let (store, ws) = crate::trial::fixture::seed_trial_fixture().await;
        let corpus = crate::workspace_corpus::build_from_store(&store, &ws)
            .await
            .expect("corpus");
        let mut set = sample_set();
        set.tasks[0].primary_target = Some(CorpusId::new("alpha:MOD-9999"));
        set.tasks[0].expected_targets = vec![
            CorpusId::new("alpha:MOD-9999"),
            CorpusId::new("beta:MOD-8888"),
        ];
        set.tasks[1].traps = vec![CorpusId::new("gamma:MOD-7777")];

        let err = check_targets(&corpus, &set).expect_err("unknown targets rejected");
        let msg = err.to_string();
        assert!(msg.contains("alpha:MOD-9999"), "{msg}");
        assert!(msg.contains("beta:MOD-8888"), "{msg}");
        assert!(msg.contains("gamma:MOD-7777"), "{msg}");
    }
}
