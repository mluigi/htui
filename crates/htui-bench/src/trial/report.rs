//! Trial persistence, statistical aggregation, regrading, and Markdown reporting for M3.

use std::collections::{BTreeMap, HashMap};
use std::fmt::Write as _;
use std::path::Path;

use anyhow::Context as _;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::corpus::PointCounts;
use crate::metrics::{mcnemar_exact, percentile, wilson_interval};
use crate::trial::grader::{
    AgentAnswer, GradeOverride, TaskGrade, TrialArm, grade_task, score_answer,
};
use crate::trial::tasks::{TrialTask, TrialTaskClass};

/// Schema version for `trial_results.json`.
pub const TRIAL_RESULTS_SCHEMA: u32 = 1;

/// Host-counted MCP tool call summary for one `(arm, run_index, task_id)` execution.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallSummary {
    /// Total `tools/call` requests handled by the host (including errors and refusals).
    pub total: usize,
    /// Non-error, non-refused tool calls.
    pub non_error: usize,
    /// Dispatched tool calls returning `is_error: true`.
    pub errors: usize,
    /// Calls refused before dispatch (`CallRefused`, e.g. unadvertised tool).
    pub refused: usize,
    /// Total response payload bytes emitted by the host.
    pub total_response_bytes: usize,
    /// Per-tool call counts (`tool_name -> count`).
    pub by_tool: BTreeMap<String, usize>,
}

/// One executed trial task attempt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TaskRunRecord {
    /// Trial arm (`a` or `b`).
    pub arm: TrialArm,
    /// 0-based run index (`0..runs_per_arm`).
    pub run_index: usize,
    /// Task ID (`t01`, ...).
    pub task_id: String,
    /// Task class.
    pub class: TrialTaskClass,
    /// Raw stdout / response text from the agent.
    pub raw_output: String,
    /// Parsed [`AgentAnswer`] if valid JSON was extracted.
    pub parsed_answer: Option<AgentAnswer>,
    /// Automated or overridden grade.
    pub grade: TaskGrade,
    /// Host-counted MCP tool calls.
    pub calls: ToolCallSummary,
    /// Wall-clock milliseconds spent running the task.
    pub wall_ms: u64,
    /// Runner/agent failure message if the invocation itself errored or timed out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Metadata recorded in `trial_results.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrialMeta {
    /// Trial start timestamp (UTC).
    pub started_at: DateTime<Utc>,
    /// Trial finish timestamp (UTC).
    pub finished_at: DateTime<Utc>,
    /// Workspace slug or `fixture:platform`.
    pub workspace: String,
    /// Task set identifier (`TrialTaskSet::set`).
    pub task_set: String,
    /// Task file path.
    pub task_file: String,
    /// Verified sha256 of the task file.
    pub task_sha256: String,
    /// Number of independent runs executed per arm.
    pub runs_per_arm: usize,
    /// Human-readable agent label (e.g. `claude`, `agy`, `stub`).
    pub agent_label: String,
    /// Corpus document counts by kind.
    pub corpus_docs: BTreeMap<String, usize>,
    /// Corpus Qdrant point counts by type.
    pub corpus_points: PointCounts,
    /// Git commit of the `htui` checkout (`unknown` when unavailable).
    pub htui_commit: String,
    /// Whether the checkout had local changes (`None` when git could not tell).
    pub htui_dirty: Option<bool>,
}

/// Complete serialized output of a trial run (`trial_results.json`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TrialResults {
    /// Schema version ([`TRIAL_RESULTS_SCHEMA`]).
    pub schema: u32,
    /// Run metadata.
    pub meta: TrialMeta,
    /// Frozen tasks executed in the trial.
    pub tasks: Vec<TrialTask>,
    /// One record per `(arm, run_index, task_id)`.
    pub records: Vec<TaskRunRecord>,
}

/// Pooled pass counts and 95% Wilson intervals for one `(arm, class_or_overall)` cell.
#[derive(Debug, Clone, PartialEq)]
pub struct PassStats {
    /// Total task attempts in this cell (`tasks * runs_per_arm`).
    pub n: usize,
    /// Lenient pass count.
    pub lenient: usize,
    /// Wilson 95% interval for lenient rate.
    pub lenient_ci: (f64, f64),
    /// Strict pass count.
    pub strict: usize,
    /// Wilson 95% interval for strict rate.
    pub strict_ci: (f64, f64),
    /// Planted-trap hit count.
    pub trap_hits: usize,
    /// JSON parse failures.
    pub parse_errors: usize,
    /// Agent execution errors / timeouts.
    pub exec_errors: usize,
}

/// Per-run pass count distribution across `runs_per_arm` runs.
#[derive(Debug, Clone, PartialEq)]
pub struct RunVariance {
    /// Minimum passes in any single run.
    pub min: usize,
    /// Mean passes per run.
    pub mean: f64,
    /// Maximum passes in any single run.
    pub max: usize,
    /// Sample standard deviation across runs (`0.0` when `< 2` runs).
    pub stddev: f64,
}

/// Exact paired McNemar comparison between Arm A and Arm B over `(run_index, task_id)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PairedMcNemar {
    /// Pairs where Arm A passed and Arm B failed.
    pub only_a: usize,
    /// Pairs where Arm B passed and Arm A failed.
    pub only_b: usize,
    /// Exact two-sided p-value (`metrics::mcnemar_exact`).
    pub p_value: f64,
}

/// Aggregated statistics for one arm.
#[derive(Debug, Clone, PartialEq)]
pub struct ArmSummary {
    /// Overall pooled pass stats.
    pub overall: PassStats,
    /// Per-class pooled pass stats.
    pub by_class: BTreeMap<TrialTaskClass, PassStats>,
    /// Per-run lenient pass count distribution.
    pub lenient_per_run: RunVariance,
    /// Per-run strict pass count distribution.
    pub strict_per_run: RunVariance,
    /// Total host-counted MCP calls.
    pub total_calls: usize,
    /// Mean host-counted MCP calls per task attempt.
    pub mean_calls_per_task: f64,
    /// Total host-counted error calls (`is_error`).
    pub error_calls: usize,
    /// Total host-counted refused calls.
    pub refused_calls: usize,
    /// Total host-counted response bytes.
    pub total_response_bytes: usize,
    /// Breakdown of calls by MCP tool name.
    pub calls_by_tool: BTreeMap<String, usize>,
    /// Wall-clock latency p50 in milliseconds.
    pub wall_p50_ms: Option<f64>,
    /// Wall-clock latency p95 in milliseconds.
    pub wall_p95_ms: Option<f64>,
}

/// Summary across both arms and paired comparisons.
#[derive(Debug, Clone, PartialEq)]
pub struct TrialSummary {
    /// Summary for Arm A.
    pub arm_a: ArmSummary,
    /// Summary for Arm B.
    pub arm_b: ArmSummary,
    /// Paired McNemar on lenient grading.
    pub mcnemar_lenient: PairedMcNemar,
    /// Paired McNemar on strict grading.
    pub mcnemar_strict: PairedMcNemar,
}

/// Re-applies deterministic grading (and optional manual overrides) across all records in `results`.
///
/// # Errors
///
/// Fails if an override has an empty `reason`, duplicates `(task_id, arm, run_index)`, references
/// an unknown `task_id`, has `run_index >= results.meta.runs_per_arm`, or matches no record.
pub fn regrade(results: &mut TrialResults, overrides: &[GradeOverride]) -> anyhow::Result<()> {
    let tasks_by_id: HashMap<&str, &TrialTask> =
        results.tasks.iter().map(|t| (t.id.as_str(), t)).collect();
    let mut ov_map: HashMap<(&str, TrialArm, usize), &GradeOverride> = HashMap::new();
    for ov in overrides {
        if ov.reason.trim().is_empty() {
            anyhow::bail!(
                "override for ({}, {}, {}) has an empty reason",
                ov.task_id,
                ov.arm.as_str(),
                ov.run_index
            );
        }
        if !tasks_by_id.contains_key(ov.task_id.as_str()) {
            anyhow::bail!("override names unknown task_id {:?}", ov.task_id);
        }
        if ov.run_index >= results.meta.runs_per_arm {
            anyhow::bail!(
                "override run_index {} out of range (runs_per_arm = {})",
                ov.run_index,
                results.meta.runs_per_arm
            );
        }
        if ov_map
            .insert((ov.task_id.as_str(), ov.arm, ov.run_index), ov)
            .is_some()
        {
            anyhow::bail!(
                "duplicate override for ({}, {}, {})",
                ov.task_id,
                ov.arm.as_str(),
                ov.run_index
            );
        }
    }

    let mut matched = 0_usize;
    for rec in &mut results.records {
        let Some(task) = tasks_by_id.get(rec.task_id.as_str()) else {
            anyhow::bail!("record names unknown task_id {:?}", rec.task_id);
        };
        let ov = ov_map
            .get(&(rec.task_id.as_str(), rec.arm, rec.run_index))
            .copied();
        if ov.is_some() {
            matched += 1;
        }
        let (parsed, grade) = if rec.error.is_some() {
            let mut g = TaskGrade {
                lenient: false,
                strict: false,
                trap_hit: false,
                parse_error: None,
                overridden: None,
            };
            if let Some(ov) = ov {
                g.lenient = ov.lenient;
                g.strict = ov.strict;
                g.overridden = Some(ov.reason.clone());
            }
            (None, g)
        } else if !rec.raw_output.trim().is_empty() {
            grade_task(task, &rec.raw_output, ov)
        } else if let Some(ans) = &rec.parsed_answer {
            let mut g = if !ans.confidence.is_finite() || !(0.0..=1.0).contains(&ans.confidence) {
                TaskGrade {
                    lenient: false,
                    strict: false,
                    trap_hit: false,
                    parse_error: Some(format!(
                        "confidence {} must be finite and within 0.0..=1.0",
                        ans.confidence
                    )),
                    overridden: None,
                }
            } else {
                score_answer(task, ans)
            };
            if let Some(ov) = ov {
                g.lenient = ov.lenient;
                g.strict = ov.strict;
                g.overridden = Some(ov.reason.clone());
            }
            (Some(ans.clone()), g)
        } else {
            grade_task(task, &rec.raw_output, ov)
        };
        rec.parsed_answer = parsed;
        rec.grade = grade;
    }
    if matched != ov_map.len() {
        anyhow::bail!(
            "{} override(s) did not match any record in trial_results",
            ov_map.len() - matched
        );
    }
    Ok(())
}

fn summarize_slice(records: &[&TaskRunRecord]) -> PassStats {
    let n = records.len();
    let lenient = records.iter().filter(|r| r.grade.lenient).count();
    let strict = records.iter().filter(|r| r.grade.strict).count();
    let trap_hits = records.iter().filter(|r| r.grade.trap_hit).count();
    let parse_errors = records
        .iter()
        .filter(|r| r.grade.parse_error.is_some())
        .count();
    let exec_errors = records.iter().filter(|r| r.error.is_some()).count();
    PassStats {
        n,
        lenient,
        lenient_ci: wilson_interval(lenient, n),
        strict,
        strict_ci: wilson_interval(strict, n),
        trap_hits,
        parse_errors,
        exec_errors,
    }
}

fn variance_across_runs(counts: &[usize]) -> RunVariance {
    if counts.is_empty() {
        return RunVariance {
            min: 0,
            mean: 0.0,
            max: 0,
            stddev: 0.0,
        };
    }
    let min = *counts.iter().min().unwrap_or(&0);
    let max = *counts.iter().max().unwrap_or(&0);
    let sum: usize = counts.iter().sum();
    let mean = sum as f64 / counts.len() as f64;
    let stddev = if counts.len() < 2 {
        0.0
    } else {
        let var: f64 = counts
            .iter()
            .map(|&c| {
                let d = c as f64 - mean;
                d * d
            })
            .sum::<f64>()
            / (counts.len() - 1) as f64;
        var.sqrt()
    };
    RunVariance {
        min,
        mean,
        max,
        stddev,
    }
}

fn summarize_arm(results: &TrialResults, arm: TrialArm) -> ArmSummary {
    let arm_records: Vec<&TaskRunRecord> =
        results.records.iter().filter(|r| r.arm == arm).collect();
    let overall = summarize_slice(&arm_records);
    let mut by_class = BTreeMap::new();
    for class in TrialTaskClass::ALL {
        let class_recs: Vec<&TaskRunRecord> = arm_records
            .iter()
            .copied()
            .filter(|r| r.class == class)
            .collect();
        by_class.insert(class, summarize_slice(&class_recs));
    }

    let runs = results.meta.runs_per_arm;
    let mut lenient_counts = Vec::with_capacity(runs);
    let mut strict_counts = Vec::with_capacity(runs);
    for run_idx in 0..runs {
        let run_recs: Vec<&TaskRunRecord> = arm_records
            .iter()
            .copied()
            .filter(|r| r.run_index == run_idx)
            .collect();
        lenient_counts.push(run_recs.iter().filter(|r| r.grade.lenient).count());
        strict_counts.push(run_recs.iter().filter(|r| r.grade.strict).count());
    }

    let mut total_calls = 0_usize;
    let mut error_calls = 0_usize;
    let mut refused_calls = 0_usize;
    let mut total_response_bytes = 0_usize;
    let mut calls_by_tool: BTreeMap<String, usize> = BTreeMap::new();
    let mut walls = Vec::with_capacity(arm_records.len());

    for rec in &arm_records {
        total_calls += rec.calls.total;
        error_calls += rec.calls.errors;
        refused_calls += rec.calls.refused;
        total_response_bytes += rec.calls.total_response_bytes;
        for (tool, count) in &rec.calls.by_tool {
            *calls_by_tool.entry(tool.clone()).or_default() += *count;
        }
        walls.push(rec.wall_ms as f64);
    }

    let mean_calls_per_task = if arm_records.is_empty() {
        0.0
    } else {
        total_calls as f64 / arm_records.len() as f64
    };

    ArmSummary {
        overall,
        by_class,
        lenient_per_run: variance_across_runs(&lenient_counts),
        strict_per_run: variance_across_runs(&strict_counts),
        total_calls,
        mean_calls_per_task,
        error_calls,
        refused_calls,
        total_response_bytes,
        calls_by_tool,
        wall_p50_ms: percentile(&walls, 50.0),
        wall_p95_ms: percentile(&walls, 95.0),
    }
}

fn paired_mcnemar(results: &TrialResults, strict: bool) -> PairedMcNemar {
    let mut by_key_a: HashMap<(usize, &str), bool> = HashMap::new();
    let mut by_key_b: HashMap<(usize, &str), bool> = HashMap::new();
    for rec in &results.records {
        let passed = if strict {
            rec.grade.strict
        } else {
            rec.grade.lenient
        };
        match rec.arm {
            TrialArm::ArmA => {
                by_key_a.insert((rec.run_index, rec.task_id.as_str()), passed);
            }
            TrialArm::ArmB => {
                by_key_b.insert((rec.run_index, rec.task_id.as_str()), passed);
            }
        }
    }
    let mut only_a = 0_usize;
    let mut only_b = 0_usize;
    for (key, a_pass) in by_key_a {
        if let Some(&b_pass) = by_key_b.get(&key) {
            match (a_pass, b_pass) {
                (true, false) => only_a += 1,
                (false, true) => only_b += 1,
                _ => {}
            }
        }
    }
    PairedMcNemar {
        only_a,
        only_b,
        p_value: mcnemar_exact(only_a, only_b),
    }
}

/// Computes aggregated pass rates, run variance, McNemar tests, and tool-call totals for `results`.
#[must_use]
pub fn summarize(results: &TrialResults) -> TrialSummary {
    TrialSummary {
        arm_a: summarize_arm(results, TrialArm::ArmA),
        arm_b: summarize_arm(results, TrialArm::ArmB),
        mcnemar_lenient: paired_mcnemar(results, false),
        mcnemar_strict: paired_mcnemar(results, true),
    }
}

fn fmt_rate(passes: usize, n: usize, ci: (f64, f64)) -> String {
    if n == 0 {
        return "0/0 (-)".to_owned();
    }
    let pct = 100.0 * passes as f64 / n as f64;
    let lo = 100.0 * ci.0;
    let hi = 100.0 * ci.1;
    format!("{passes}/{n} ({pct:.1}%, 95% [{lo:.1}%, {hi:.1}%])")
}

/// Renders a human-readable Markdown trial report (`trial_report.md`).
#[must_use]
pub fn render_markdown(results: &TrialResults, summary: &TrialSummary) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "# MOD-162 M3 Agent Trial Report\n");
    let _ = writeln!(out, "- **Workspace**: `{}`", results.meta.workspace);
    let _ = writeln!(
        out,
        "- **Task set**: `{}` (`{}`)",
        results.meta.task_set, results.meta.task_sha256
    );
    let _ = writeln!(out, "- **Tasks**: {}", results.tasks.len());
    let _ = writeln!(out, "- **Runs per arm**: {}", results.meta.runs_per_arm);
    let _ = writeln!(out, "- **Agent**: `{}`", results.meta.agent_label);
    let pts = &results.meta.corpus_points;
    let total_points = pts.item + pts.requirement + pts.document + pts.note + pts.transcript;
    let _ = writeln!(
        out,
        "- **Corpus**: {} docs, {} points",
        results.meta.corpus_docs.values().sum::<usize>(),
        total_points
    );
    let _ = writeln!(out, "- **Commit**: `{}`\n", results.meta.htui_commit);

    let _ = writeln!(
        out,
        "## Accuracy (Pooled across {} run(s) per arm)\n",
        results.meta.runs_per_arm
    );
    let _ = writeln!(
        out,
        "| Class | Arm A Lenient | Arm B Lenient | Arm A Strict | Arm B Strict |"
    );
    let _ = writeln!(out, "|---|---|---|---|---|");
    for class in TrialTaskClass::ALL {
        let a = &summary.arm_a.by_class[&class];
        let b = &summary.arm_b.by_class[&class];
        let _ = writeln!(
            out,
            "| {} | {} | {} | {} | {} |",
            class.label(),
            fmt_rate(a.lenient, a.n, a.lenient_ci),
            fmt_rate(b.lenient, b.n, b.lenient_ci),
            fmt_rate(a.strict, a.n, a.strict_ci),
            fmt_rate(b.strict, b.n, b.strict_ci),
        );
    }
    let a = &summary.arm_a.overall;
    let b = &summary.arm_b.overall;
    let _ = writeln!(
        out,
        "| **All** | **{}** | **{}** | **{}** | **{}** |\n",
        fmt_rate(a.lenient, a.n, a.lenient_ci),
        fmt_rate(b.lenient, b.n, b.lenient_ci),
        fmt_rate(a.strict, a.n, a.strict_ci),
        fmt_rate(b.strict, b.n, b.strict_ci),
    );

    let _ = writeln!(out, "## Run-to-Run Variance & Exact Paired McNemar\n");
    let _ = writeln!(
        out,
        "- **Arm A lenient / run**: min {}, mean {:.2}, max {}, stddev {:.2}",
        summary.arm_a.lenient_per_run.min,
        summary.arm_a.lenient_per_run.mean,
        summary.arm_a.lenient_per_run.max,
        summary.arm_a.lenient_per_run.stddev
    );
    let _ = writeln!(
        out,
        "- **Arm B lenient / run**: min {}, mean {:.2}, max {}, stddev {:.2}",
        summary.arm_b.lenient_per_run.min,
        summary.arm_b.lenient_per_run.mean,
        summary.arm_b.lenient_per_run.max,
        summary.arm_b.lenient_per_run.stddev
    );
    let _ = writeln!(
        out,
        "- **Arm A strict / run**: min {}, mean {:.2}, max {}, stddev {:.2}",
        summary.arm_a.strict_per_run.min,
        summary.arm_a.strict_per_run.mean,
        summary.arm_a.strict_per_run.max,
        summary.arm_a.strict_per_run.stddev
    );
    let _ = writeln!(
        out,
        "- **Arm B strict / run**: min {}, mean {:.2}, max {}, stddev {:.2}",
        summary.arm_b.strict_per_run.min,
        summary.arm_b.strict_per_run.mean,
        summary.arm_b.strict_per_run.max,
        summary.arm_b.strict_per_run.stddev
    );
    let _ = writeln!(
        out,
        "- **McNemar (lenient)**: A-only={}, B-only={}, exact two-sided p={:.4}",
        summary.mcnemar_lenient.only_a,
        summary.mcnemar_lenient.only_b,
        summary.mcnemar_lenient.p_value
    );
    let _ = writeln!(
        out,
        "- **McNemar (strict)**: A-only={}, B-only={}, exact two-sided p={:.4}\n",
        summary.mcnemar_strict.only_a,
        summary.mcnemar_strict.only_b,
        summary.mcnemar_strict.p_value
    );

    let _ = writeln!(out, "## Host-Counted MCP Tool Calls & Latency\n");
    let _ = writeln!(out, "| Metric | Arm A | Arm B |");
    let _ = writeln!(out, "|---|---|---|");
    let _ = writeln!(
        out,
        "| Total MCP calls | {} | {} |",
        summary.arm_a.total_calls, summary.arm_b.total_calls
    );
    let _ = writeln!(
        out,
        "| Mean calls / task | {:.2} | {:.2} |",
        summary.arm_a.mean_calls_per_task, summary.arm_b.mean_calls_per_task
    );
    let _ = writeln!(
        out,
        "| Total response bytes | {} | {} |",
        summary.arm_a.total_response_bytes, summary.arm_b.total_response_bytes
    );
    let _ = writeln!(
        out,
        "| Tool errors / refusals | {} / {} | {} / {} |",
        summary.arm_a.error_calls,
        summary.arm_a.refused_calls,
        summary.arm_b.error_calls,
        summary.arm_b.refused_calls
    );
    let _ = writeln!(
        out,
        "| Trap hits | {} | {} |",
        summary.arm_a.overall.trap_hits, summary.arm_b.overall.trap_hits
    );
    let _ = writeln!(
        out,
        "| Parse / exec errors | {} / {} | {} / {} |",
        summary.arm_a.overall.parse_errors,
        summary.arm_a.overall.exec_errors,
        summary.arm_b.overall.parse_errors,
        summary.arm_b.overall.exec_errors
    );
    let _ = writeln!(
        out,
        "| Wall latency p50 / p95 (ms) | {} / {} | {} / {} |\n",
        summary
            .arm_a
            .wall_p50_ms
            .map_or_else(|| "-".to_owned(), |v| format!("{v:.0}")),
        summary
            .arm_a
            .wall_p95_ms
            .map_or_else(|| "-".to_owned(), |v| format!("{v:.0}")),
        summary
            .arm_b
            .wall_p50_ms
            .map_or_else(|| "-".to_owned(), |v| format!("{v:.0}")),
        summary
            .arm_b
            .wall_p95_ms
            .map_or_else(|| "-".to_owned(), |v| format!("{v:.0}")),
    );

    let mut all_tools = BTreeMap::new();
    for (tool, count) in &summary.arm_a.calls_by_tool {
        all_tools
            .entry(tool.clone())
            .and_modify(|(a, _)| *a = *count)
            .or_insert((*count, 0_usize));
    }
    for (tool, count) in &summary.arm_b.calls_by_tool {
        all_tools
            .entry(tool.clone())
            .and_modify(|(_, b)| *b = *count)
            .or_insert((0_usize, *count));
    }
    if !all_tools.is_empty() {
        let _ = writeln!(out, "### Tool Breakdown\n");
        let _ = writeln!(out, "| Tool | Arm A | Arm B |");
        let _ = writeln!(out, "|---|---|---|");
        for (tool, (ca, cb)) in all_tools {
            let _ = writeln!(out, "| `{tool}` | {ca} | {cb} |");
        }
        let _ = writeln!(out);
    }

    out
}

/// Writes `trial_results.json` and `trial_report.md` into `out_dir`.
///
/// # Errors
///
/// Fails if `out_dir` cannot be created or either file cannot be written.
pub fn write(results: &TrialResults, out_dir: &Path) -> anyhow::Result<()> {
    std::fs::create_dir_all(out_dir)
        .with_context(|| format!("creating trial output dir {}", out_dir.display()))?;
    let json_path = out_dir.join("trial_results.json");
    let json = serde_json::to_string_pretty(results).context("serializing trial_results.json")?;
    std::fs::write(&json_path, json).with_context(|| format!("writing {}", json_path.display()))?;

    let summary = summarize(results);
    let md_path = out_dir.join("trial_report.md");
    std::fs::write(&md_path, render_markdown(results, &summary))
        .with_context(|| format!("writing {}", md_path.display()))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::CorpusId;

    fn fixture_results() -> TrialResults {
        let t1 = TrialTask {
            id: "t01".to_owned(),
            class: TrialTaskClass::DuplicateCheck,
            prompt: "p1".to_owned(),
            primary_target: Some(CorpusId::new("alpha:MOD-1")),
            expected_targets: vec![CorpusId::new("alpha:MOD-1")],
            traps: Vec::new(),
            notes: String::new(),
        };
        let t2 = TrialTask {
            id: "t02".to_owned(),
            class: TrialTaskClass::NoneExists,
            prompt: "p2".to_owned(),
            primary_target: None,
            expected_targets: Vec::new(),
            traps: Vec::new(),
            notes: String::new(),
        };
        let mut by_tool_a = BTreeMap::new();
        by_tool_a.insert("item_query".to_owned(), 2);
        let mut by_tool_b = BTreeMap::new();
        by_tool_b.insert("search_concepts".to_owned(), 1);

        let rec = |arm, run_index, task: &TrialTask, pass| TaskRunRecord {
            arm,
            run_index,
            task_id: task.id.clone(),
            class: task.class,
            raw_output: String::new(),
            parsed_answer: Some(AgentAnswer {
                found_ids: if pass && task.class != TrialTaskClass::NoneExists {
                    vec!["alpha:MOD-1".to_owned()]
                } else {
                    Vec::new()
                },
                confidence: 0.9,
                reasoning: "r".to_owned(),
            }),
            grade: TaskGrade {
                lenient: pass,
                strict: pass,
                trap_hit: false,
                parse_error: None,
                overridden: None,
            },
            calls: ToolCallSummary {
                total: if arm == TrialArm::ArmA { 2 } else { 1 },
                non_error: if arm == TrialArm::ArmA { 2 } else { 1 },
                errors: 0,
                refused: 0,
                total_response_bytes: 120,
                by_tool: if arm == TrialArm::ArmA {
                    by_tool_a.clone()
                } else {
                    by_tool_b.clone()
                },
            },
            wall_ms: 50,
            error: None,
        };

        let now = Utc::now();
        TrialResults {
            schema: TRIAL_RESULTS_SCHEMA,
            meta: TrialMeta {
                started_at: now,
                finished_at: now,
                workspace: "fixture:platform".to_owned(),
                task_set: "sample".to_owned(),
                task_file: "tasks.json".to_owned(),
                task_sha256: "abc".to_owned(),
                runs_per_arm: 2,
                agent_label: "stub".to_owned(),
                corpus_docs: BTreeMap::from([("open_item".to_owned(), 10)]),
                corpus_points: PointCounts::default(),
                htui_commit: "deadbeef".to_owned(),
                htui_dirty: Some(false),
            },
            tasks: vec![t1.clone(), t2.clone()],
            records: vec![
                rec(TrialArm::ArmA, 0, &t1, false),
                rec(TrialArm::ArmA, 0, &t2, true),
                rec(TrialArm::ArmA, 1, &t1, false),
                rec(TrialArm::ArmA, 1, &t2, false),
                rec(TrialArm::ArmB, 0, &t1, true),
                rec(TrialArm::ArmB, 0, &t2, true),
                rec(TrialArm::ArmB, 1, &t1, true),
                rec(TrialArm::ArmB, 1, &t2, true),
            ],
        }
    }

    #[test]
    fn summarize_and_render_compute_variance_mcnemar_and_calls() {
        let results = fixture_results();
        let summary = summarize(&results);
        assert_eq!(summary.arm_a.overall.lenient, 1);
        assert_eq!(summary.arm_a.overall.n, 4);
        assert_eq!(summary.arm_b.overall.lenient, 4);
        assert_eq!(summary.arm_a.lenient_per_run.min, 0);
        assert_eq!(summary.arm_a.lenient_per_run.max, 1);
        assert_eq!(summary.mcnemar_lenient.only_a, 0);
        assert_eq!(summary.mcnemar_lenient.only_b, 3);
        assert!((summary.mcnemar_lenient.p_value - 0.25).abs() < 1e-9);
        assert_eq!(summary.arm_a.total_calls, 8);
        assert_eq!(summary.arm_b.total_calls, 4);

        let md = render_markdown(&results, &summary);
        assert!(md.contains("MOD-162 M3 Agent Trial Report"));
        assert!(md.contains("search_concepts"));
        assert!(md.contains("item_query"));
    }

    #[test]
    fn regrade_applies_overrides_and_writes_files() {
        let mut results = fixture_results();
        let ov = GradeOverride {
            task_id: "t01".to_owned(),
            arm: TrialArm::ArmA,
            run_index: 0,
            lenient: true,
            strict: false,
            reason: "manual credit".to_owned(),
        };
        regrade(&mut results, &[ov]).expect("regrade");
        assert!(results.records[0].grade.lenient);
        assert!(!results.records[0].grade.strict);
        assert_eq!(
            results.records[0].grade.overridden.as_deref(),
            Some("manual credit")
        );

        let dir = tempfile::tempdir().expect("tempdir");
        write(&results, dir.path()).expect("write");
        assert!(dir.path().join("trial_results.json").exists());
        assert!(dir.path().join("trial_report.md").exists());
    }
}
