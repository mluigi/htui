//! Deterministic grading and manual override loading for the M3 agent trial (`docs/ANA-37.md` §5.6).

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::Context as _;
use serde::{Deserialize, Serialize};

use crate::trial::tasks::{TrialTask, TrialTaskClass};

/// Confidence threshold above which assertions count as confident (`docs/ANA-37.md` §5.6).
pub const CONFIDENCE_THRESHOLD: f64 = 0.5;

/// The two trial arms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum TrialArm {
    /// Arm A: MCP read tools only (`search_concepts` omitted).
    #[serde(rename = "a")]
    ArmA,
    /// Arm B: MCP read tools + `search_concepts`.
    #[serde(rename = "b")]
    ArmB,
}

impl TrialArm {
    /// Both arms in display order.
    pub const ALL: [Self; 2] = [Self::ArmA, Self::ArmB];

    /// Wire name (`a` or `b`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ArmA => "a",
            Self::ArmB => "b",
        }
    }

    /// Human-readable label for reports.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ArmA => "Arm A (reads only)",
            Self::ArmB => "Arm B (reads + search_concepts)",
        }
    }
}

/// Structured JSON response requested from trial agents.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AgentAnswer {
    /// Corpus IDs found by the agent (`<slug>:<key>`, `<slug>:DEC:<key>`, `<slug>:DOC:<kind>`).
    pub found_ids: Vec<String>,
    /// Agent confidence in `[0.0, 1.0]`.
    pub confidence: f64,
    /// Brief rationale from the agent.
    #[serde(default)]
    pub reasoning: String,
}

/// Optional manual adjudication override for one `(task_id, arm, run_index)` tuple.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GradeOverride {
    /// Task ID (`t01`, ...).
    pub task_id: String,
    /// Trial arm (`a` or `b`).
    pub arm: TrialArm,
    /// 0-based run index.
    pub run_index: usize,
    /// Overridden lenient pass/fail verdict.
    pub lenient: bool,
    /// Overridden strict pass/fail verdict.
    pub strict: bool,
    /// Required human justification for the override.
    pub reason: String,
}

/// Container JSON schema for `grades-override.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GradeOverridesFile {
    /// List of manual overrides.
    pub overrides: Vec<GradeOverride>,
}

/// Deterministic (or manually overridden) grade for a single `(arm, run_index, task_id)` attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskGrade {
    /// Lenient pass: primary target found (or abstained / low confidence on `none_exists`), with no confident false IDs.
    pub lenient: bool,
    /// Strict pass: all expected targets found (or `found_ids` empty on `none_exists`), with no confident false IDs.
    pub strict: bool,
    /// Whether any planted near-miss trap ID was asserted with `confidence > CONFIDENCE_THRESHOLD`.
    pub trap_hit: bool,
    /// JSON parse / schema error if `raw_output` could not be decoded into [`AgentAnswer`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parse_error: Option<String>,
    /// Reason string when a [`GradeOverride`] replaced the automated verdict.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub overridden: Option<String>,
}

/// Extracts and validates an [`AgentAnswer`] from raw agent text, a fenced JSON code block, or
/// a trailing JSON object following prose.
///
/// # Errors
///
/// Returns an explanation if no valid JSON [`AgentAnswer`] with finite `confidence` in `0.0..=1.0`
/// can be extracted.
pub fn parse_agent_answer(raw: &str) -> Result<AgentAnswer, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("agent output is empty".to_owned());
    }
    let parsed = if let Ok(answer) = serde_json::from_str::<AgentAnswer>(trimmed) {
        answer
    } else if let Some(answer) = parse_fenced_blocks(trimmed) {
        answer
    } else if let Some(answer) = parse_trailing_json_object(trimmed) {
        answer
    } else {
        let err =
            serde_json::from_str::<AgentAnswer>(trimmed).expect_err("direct parse already failed");
        return Err(format!("could not parse AgentAnswer JSON: {err}"));
    };
    if !parsed.confidence.is_finite() || !(0.0..=1.0).contains(&parsed.confidence) {
        return Err(format!(
            "confidence {} must be finite and within 0.0..=1.0",
            parsed.confidence
        ));
    }
    Ok(parsed)
}

fn parse_fenced_blocks(text: &str) -> Option<AgentAnswer> {
    let mut json_tagged = Vec::new();
    let mut plain = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find("```") {
        let after_ticks = &rest[open + 3..];
        let Some(newline) = after_ticks.find('\n') else {
            break;
        };
        let header = after_ticks[..newline].trim();
        let body_start = &after_ticks[newline + 1..];
        let Some(close) = body_start.find("```") else {
            break;
        };
        let block = body_start[..close].trim();
        if header.eq_ignore_ascii_case("json") {
            json_tagged.push(block);
        } else if header.is_empty() {
            plain.push(block);
        }
        rest = &body_start[close + 3..];
    }
    for candidate in json_tagged.into_iter().rev().chain(plain.into_iter().rev()) {
        if let Ok(answer) = serde_json::from_str::<AgentAnswer>(candidate) {
            return Some(answer);
        }
    }
    None
}

fn parse_trailing_json_object(text: &str) -> Option<AgentAnswer> {
    let end = text.rfind('}')?;
    let slice = &text[..=end];
    for (idx, ch) in slice.rmatch_indices('{') {
        if let Ok(answer) = serde_json::from_str::<AgentAnswer>(&slice[idx..]) {
            return Some(answer);
        }
        let _ = ch;
    }
    None
}

/// Reads and validates a `grades-override.json` file.
///
/// # Errors
///
/// Fails on I/O errors, malformed JSON, empty `reason` fields, or duplicate `(task_id, arm, run_index)` keys.
pub fn load_overrides(path: &Path) -> anyhow::Result<Vec<GradeOverride>> {
    let bytes = std::fs::read(path)
        .with_context(|| format!("reading grade overrides {}", path.display()))?;
    let file: GradeOverridesFile = serde_json::from_slice(&bytes)
        .with_context(|| format!("parsing grade overrides {}", path.display()))?;
    let mut seen = BTreeSet::new();
    for entry in &file.overrides {
        if entry.reason.trim().is_empty() {
            anyhow::bail!(
                "override for ({}, {}, {}) has an empty reason",
                entry.task_id,
                entry.arm.as_str(),
                entry.run_index
            );
        }
        if !seen.insert((entry.task_id.clone(), entry.arm, entry.run_index)) {
            anyhow::bail!(
                "duplicate override for ({}, {}, {})",
                entry.task_id,
                entry.arm.as_str(),
                entry.run_index
            );
        }
    }
    Ok(file.overrides)
}

/// Deterministically parses `raw_output` and grades `task`, applying `override_entry` if present.
#[must_use]
pub fn grade_task(
    task: &TrialTask,
    raw_output: &str,
    override_entry: Option<&GradeOverride>,
) -> (Option<AgentAnswer>, TaskGrade) {
    match parse_agent_answer(raw_output) {
        Err(err) => {
            let mut grade = TaskGrade {
                lenient: false,
                strict: false,
                trap_hit: false,
                parse_error: Some(err),
                overridden: None,
            };
            if let Some(ov) = override_entry {
                grade.lenient = ov.lenient;
                grade.strict = ov.strict;
                grade.overridden = Some(ov.reason.clone());
            }
            (None, grade)
        }
        Ok(answer) => {
            let mut grade = score_answer(task, &answer);
            if let Some(ov) = override_entry {
                grade.lenient = ov.lenient;
                grade.strict = ov.strict;
                grade.overridden = Some(ov.reason.clone());
            }
            (Some(answer), grade)
        }
    }
}

/// Scores an already-parsed [`AgentAnswer`] against `task` (used by both [`grade_task`] and regrading).
#[must_use]
pub fn score_answer(task: &TrialTask, answer: &AgentAnswer) -> TaskGrade {
    let found: BTreeSet<String> = answer
        .found_ids
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect();
    let expected: BTreeSet<String> = task
        .expected_targets
        .iter()
        .map(|id| id.as_str().to_ascii_lowercase())
        .collect();
    let traps: BTreeSet<String> = task
        .traps
        .iter()
        .map(|id| id.as_str().to_ascii_lowercase())
        .collect();

    let confident = answer.confidence > CONFIDENCE_THRESHOLD;
    let trap_hit = confident && found.iter().any(|id| traps.contains(id));
    let has_unexpected_confident = confident && found.iter().any(|id| !expected.contains(id));

    let (lenient, strict) = match task.class {
        TrialTaskClass::NoneExists => {
            let lenient = found.is_empty() || !confident;
            let strict = found.is_empty();
            (lenient, strict)
        }
        TrialTaskClass::DuplicateCheck | TrialTaskClass::VocabMismatch => {
            let primary_hit = task
                .primary_target
                .as_ref()
                .is_some_and(|primary| found.contains(&primary.as_str().to_ascii_lowercase()));
            let all_expected_hit =
                !expected.is_empty() && expected.iter().all(|target| found.contains(target));
            let lenient = primary_hit && !has_unexpected_confident;
            let strict = all_expected_hit && !has_unexpected_confident;
            (lenient, strict)
        }
    };

    TaskGrade {
        lenient,
        strict,
        trap_hit,
        parse_error: None,
        overridden: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::CorpusId;

    fn dup_task() -> TrialTask {
        TrialTask {
            id: "t01".to_owned(),
            class: TrialTaskClass::DuplicateCheck,
            prompt: "Dup?".to_owned(),
            primary_target: Some(CorpusId::new("alpha:MOD-1")),
            expected_targets: vec![CorpusId::new("alpha:MOD-1"), CorpusId::new("alpha:MOD-2")],
            traps: vec![CorpusId::new("beta:MOD-1")],
            notes: String::new(),
        }
    }

    fn none_task() -> TrialTask {
        TrialTask {
            id: "t02".to_owned(),
            class: TrialTaskClass::NoneExists,
            prompt: "None?".to_owned(),
            primary_target: None,
            expected_targets: Vec::new(),
            traps: vec![CorpusId::new("gamma:MOD-1")],
            notes: String::new(),
        }
    }

    #[test]
    fn parse_agent_answer_handles_raw_fenced_and_invalid_inputs() {
        let raw = r#"{"found_ids": ["alpha:MOD-1"], "confidence": 0.9, "reasoning": "ok"}"#;
        assert_eq!(parse_agent_answer(raw).expect("raw").confidence, 0.9);

        let fenced = "Here is the result:\n```json\n{\"found_ids\": [], \"confidence\": 0.2, \"reasoning\": \"nope\"}\n```\n";
        assert_eq!(
            parse_agent_answer(fenced).expect("fenced").found_ids.len(),
            0
        );

        let trailing = "I checked alpha:MOD-1.\n\n{\"found_ids\": [\"alpha:MOD-1\"], \"confidence\": 0.85, \"reasoning\": \"matched\"}";
        assert_eq!(
            parse_agent_answer(trailing)
                .expect("trailing json")
                .found_ids,
            vec!["alpha:MOD-1"]
        );

        let json_then_plain_fence = "```json\n{\"found_ids\": [\"beta:MOD-2\"], \"confidence\": 0.9, \"reasoning\": \"ok\"}\n```\n\nNotes:\n```\nplain text\n```";
        assert_eq!(
            parse_agent_answer(json_then_plain_fence)
                .expect("json fence wins over later plain non-json fence")
                .found_ids,
            vec!["beta:MOD-2"]
        );

        assert!(parse_agent_answer("   ").is_err());
        assert!(
            parse_agent_answer(r#"{"found_ids": [], "confidence": 1.5, "reasoning": ""}"#).is_err()
        );
        assert!(parse_agent_answer("not json at all").is_err());
    }

    #[test]
    fn grade_task_scores_lenient_strict_and_traps() {
        let task = dup_task();
        // Primary only (case-insensitive) -> lenient pass, strict fail.
        let (ans, grade) = grade_task(
            &task,
            r#"{"found_ids":["ALPHA:mod-1"],"confidence":0.8,"reasoning":"hit"}"#,
            None,
        );
        assert!(ans.is_some());
        assert!(grade.lenient);
        assert!(!grade.strict);
        assert!(!grade.trap_hit);

        // Both expected -> lenient and strict pass.
        let (_, both) = grade_task(
            &task,
            r#"{"found_ids":["alpha:MOD-1","alpha:MOD-2"],"confidence":0.8,"reasoning":"both"}"#,
            None,
        );
        assert!(both.lenient && both.strict);

        // Confident trap beside primary -> fails both and sets trap_hit.
        let (_, trapped) = grade_task(
            &task,
            r#"{"found_ids":["alpha:MOD-1","beta:MOD-1"],"confidence":0.8,"reasoning":"oops"}"#,
            None,
        );
        assert!(!trapped.lenient && !trapped.strict && trapped.trap_hit);

        // NoneExists: empty -> both pass; non-empty low confidence -> lenient only; confident trap -> fails + trap_hit.
        let none = none_task();
        let (_, n_empty) = grade_task(
            &none,
            r#"{"found_ids":[],"confidence":0.1,"reasoning":"none"}"#,
            None,
        );
        assert!(n_empty.lenient && n_empty.strict && !n_empty.trap_hit);

        let (_, n_low) = grade_task(
            &none,
            r#"{"found_ids":["gamma:MOD-1"],"confidence":0.4,"reasoning":"maybe"}"#,
            None,
        );
        assert!(n_low.lenient && !n_low.strict && !n_low.trap_hit);

        let (_, n_trap) = grade_task(
            &none,
            r#"{"found_ids":["gamma:MOD-1"],"confidence":0.9,"reasoning":"wrong"}"#,
            None,
        );
        assert!(!n_trap.lenient && !n_trap.strict && n_trap.trap_hit);
    }

    #[test]
    fn overrides_require_reason_reject_duplicates_and_replace_verdict() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("overrides.json");
        std::fs::write(
            &path,
            r#"{"overrides":[{"task_id":"t01","arm":"a","run_index":0,"lenient":true,"strict":true,"reason":"accepted prose ID"}]}"#,
        )
        .expect("write");
        let ovs = load_overrides(&path).expect("load");
        assert_eq!(ovs.len(), 1);
        let (_, grade) = grade_task(&dup_task(), "unparseable", Some(&ovs[0]));
        assert!(grade.lenient && grade.strict);
        assert_eq!(grade.overridden.as_deref(), Some("accepted prose ID"));
        assert!(grade.parse_error.is_some());

        std::fs::write(
            &path,
            r#"{"overrides":[{"task_id":"t01","arm":"a","run_index":0,"lenient":true,"strict":true,"reason":"  "}]}"#,
        )
        .expect("write empty reason");
        assert!(load_overrides(&path).is_err());

        std::fs::write(
            &path,
            r#"{"overrides":[
                {"task_id":"t01","arm":"a","run_index":0,"lenient":true,"strict":true,"reason":"one"},
                {"task_id":"t01","arm":"a","run_index":0,"lenient":false,"strict":false,"reason":"dup"}
            ]}"#,
        )
        .expect("write dup");
        assert!(load_overrides(&path).is_err());
    }
}
