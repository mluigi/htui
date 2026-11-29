//! Agent A/B trial runner over real [`htui_mcp::McpHost`] sessions (MOD-162 M3).

use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::process::Stdio;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, Instant};

use anyhow::Context as _;
use chrono::Utc;
use htui_agent::driver::McpServerSpec;
use htui_core::model::{ProjectId, RunId, StepId, Transport, UserId, WorkspaceId};
use htui_core::prompt::render::HostnameLine;
use htui_core::store::{StepFence, WorkerHost};
use htui_mcp::{CallObserver, ENV_TOKEN, McpHost, ToolCallEvent};
use htui_orch::tools::{ToolHost as _, ToolScope};
use serde_json::{Value, json};

use crate::corpus::Corpus;
use crate::run::doc_counts;
use crate::trial::grader::{TaskGrade, TrialArm, grade_task};
use crate::trial::report::{
    TRIAL_RESULTS_SCHEMA, TaskRunRecord, ToolCallSummary, TrialMeta, TrialResults,
};
use crate::trial::tasks::{FrozenTrialTasks, TrialTask};

/// Default number of independent runs per arm (`MOD-162 M3` decision: addresses ANA-37 §5.9).
pub const DEFAULT_RUNS_PER_ARM: usize = 3;

/// Default per-task timeout in seconds.
pub const DEFAULT_TASK_TIMEOUT_SECS: u64 = 180;

/// Host-side [`CallObserver`] accumulator collected per sequential task attempt.
#[derive(Debug, Default)]
pub struct CallAccumulator {
    events: StdMutex<Vec<ToolCallEvent>>,
}

impl CallAccumulator {
    /// Creates an empty accumulator.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Drains all recorded events since the last drain and summarizes them.
    #[must_use]
    pub fn take_summary(&self) -> ToolCallSummary {
        let events = {
            let mut guard = self
                .events
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *guard)
        };
        let mut summary = ToolCallSummary {
            total: events.len(),
            ..ToolCallSummary::default()
        };
        for ev in events {
            if ev.refused {
                summary.refused += 1;
            } else if ev.is_error {
                summary.errors += 1;
            } else {
                summary.non_error += 1;
            }
            summary.total_response_bytes += ev.response_bytes;
            *summary.by_tool.entry(ev.tool).or_default() += 1;
        }
        summary
    }
}

impl CallObserver for CallAccumulator {
    fn on_call(&self, event: &ToolCallEvent) {
        self.events
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(event.clone());
    }
}

/// Request delivered to a [`TrialAgent`] for one isolated task execution.
#[derive(Clone)]
pub struct AgentRequest {
    /// Complete prompt including task question and JSON answer instructions.
    pub prompt: String,
    /// Single-session MCP server specification (`htui-bench mcp` with `HTUI_MCP_ADDR` & `HTUI_MCP_TOKEN`).
    pub mcp: McpServerSpec,
    /// Bare MCP tool names advertised by this session (`item_query`, ..., optionally `search_concepts`).
    pub advertised_tools: Vec<String>,
    /// Trial arm (`a` or `b`).
    pub arm: TrialArm,
    /// Task ID (`t01`, ...).
    pub task_id: String,
    /// Maximum wall-clock time allowed for this task.
    pub timeout: Duration,
}

impl std::fmt::Debug for AgentRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgentRequest")
            .field("arm", &self.arm)
            .field("task_id", &self.task_id)
            .field("advertised_tools", &self.advertised_tools)
            .field("timeout", &self.timeout)
            .finish_non_exhaustive()
    }
}

/// Raw answer and elapsed time returned by a [`TrialAgent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentOutcome {
    /// Raw stdout / final response text from the agent.
    pub raw_output: String,
    /// Wall-clock milliseconds spent running the task.
    pub wall_ms: u64,
}

/// Pluggable agent backend executing a single trial task over MCP.
pub trait TrialAgent: Send + Sync {
    /// Short human-readable identifier recorded in `trial_results.json`.
    fn label(&self) -> String;

    /// Executes one task in isolation against `req.mcp`.
    fn run_task(
        &self,
        req: AgentRequest,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<AgentOutcome>> + Send + '_>>;
}

/// External CLI agent backend for [`CliAgent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AgentBackend {
    /// `claude -p --tools= --mcp-config=<file> --strict-mcp-config --permission-mode bypassPermissions -- <prompt>`.
    Claude {
        /// Optional `--model` override.
        model: Option<String>,
    },
    /// Reserved variant; `agy` CLI does not support per-session `--mcp-config` isolation and fails fast.
    Agy {
        /// Optional `--model` override.
        model: Option<String>,
    },
    /// Custom shell command executed with `sh -c <command>` and `HTUI_TRIAL_*` env vars.
    Custom {
        /// Command string passed to `sh -c`.
        command: String,
    },
}

/// [`TrialAgent`] that invokes an external CLI subprocess with an isolated per-task MCP config file
/// and an empty temporary working directory.
#[derive(Debug, Clone)]
pub struct CliAgent {
    backend: AgentBackend,
}

impl CliAgent {
    /// Creates a [`CliAgent`] that runs each task inside a fresh empty temporary working directory.
    #[must_use]
    pub fn new(backend: AgentBackend) -> Self {
        Self { backend }
    }
}

impl TrialAgent for CliAgent {
    fn label(&self) -> String {
        match &self.backend {
            AgentBackend::Claude { model: Some(m) } => format!("claude:{m}"),
            AgentBackend::Claude { model: None } => "claude".to_owned(),
            AgentBackend::Agy { model: Some(m) } => format!("agy:{m}"),
            AgentBackend::Agy { model: None } => "agy".to_owned(),
            AgentBackend::Custom { .. } => "custom".to_owned(),
        }
    }

    fn run_task(
        &self,
        req: AgentRequest,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<AgentOutcome>> + Send + '_>> {
        Box::pin(async move {
            if matches!(self.backend, AgentBackend::Agy { .. }) {
                anyhow::bail!(
                    "agy CLI does not support per-session --mcp-config isolation; use --agent claude or --agent custom"
                );
            }
            let prompt_clone = req.prompt.clone();
            let mcp_clone = req.mcp.clone();
            let (temp_dir, config_path, prompt_path, work_dir) =
                tokio::task::spawn_blocking(move || -> anyhow::Result<_> {
                    let temp_dir =
                        tempfile::tempdir().context("creating temp dir for MCP config")?;
                    let work_dir = temp_dir.path().join("work");
                    std::fs::create_dir(&work_dir).context("creating isolated work dir")?;
                    let config_path = temp_dir.path().join("mcp-config.json");
                    let mcp_json = json!({
                        "mcpServers": {
                            mcp_clone.name.clone(): {
                                "command": mcp_clone.command.clone(),
                                "args": mcp_clone.args.clone(),
                                "env": mcp_clone.env.clone(),
                            }
                        }
                    });
                    write_private_file(
                        &config_path,
                        serde_json::to_string_pretty(&mcp_json)?.as_bytes(),
                    )?;
                    let prompt_path = temp_dir.path().join("prompt.txt");
                    write_private_file(&prompt_path, prompt_clone.as_bytes())?;
                    Ok((temp_dir, config_path, prompt_path, work_dir))
                })
                .await
                .context("joining temp dir task")??;

            let is_custom = matches!(self.backend, AgentBackend::Custom { .. });
            let mut cmd = match &self.backend {
                AgentBackend::Claude { model } => {
                    let mut c = tokio::process::Command::new("claude");
                    let allowed: Vec<String> = req
                        .advertised_tools
                        .iter()
                        .map(|t| format!("mcp__{}__{t}", req.mcp.name))
                        .collect();
                    c.arg("-p")
                        .arg("--output-format")
                        .arg("text")
                        .arg("--tools=")
                        .arg("--disable-slash-commands")
                        .arg(format!("--mcp-config={}", config_path.display()))
                        .arg("--strict-mcp-config")
                        .arg("--permission-mode")
                        .arg("bypassPermissions");
                    if !allowed.is_empty() {
                        c.arg(format!("--allowedTools={}", allowed.join(",")));
                    }
                    if let Some(m) = model {
                        c.arg("--model").arg(m);
                    }
                    c.arg("--").arg(&req.prompt);
                    c
                }
                AgentBackend::Agy { .. } => unreachable!("checked above"),
                AgentBackend::Custom { command } => {
                    let mut c = tokio::process::Command::new("sh");
                    c.arg("-c").arg(command);
                    c
                }
            };

            cmd.current_dir(&work_dir)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .kill_on_drop(true)
                .env("HTUI_TRIAL_ARM", req.arm.as_str())
                .env("HTUI_TRIAL_TASK_ID", &req.task_id)
                .env("HTUI_TRIAL_MCP_CONFIG", &config_path)
                .env("HTUI_TRIAL_PROMPT_FILE", &prompt_path)
                .env(
                    "HTUI_TRIAL_ALLOWED_TOOLS",
                    req.advertised_tools
                        .iter()
                        .map(|t| format!("mcp__{}__{t}", req.mcp.name))
                        .collect::<Vec<_>>()
                        .join(","),
                );
            // Keep HTUI_MCP_TOKEN out of Claude's own environment; Claude's MCP relay child gets
            // it from mcp-config.json, whereas Custom scripts may inspect env directly.
            if is_custom {
                for (k, v) in &req.mcp.env {
                    cmd.env(k, v);
                }
            }

            let started = Instant::now();
            let child = cmd.spawn().with_context(|| {
                format!("spawning trial agent {} for {}", self.label(), req.task_id)
            })?;
            let output = tokio::time::timeout(req.timeout, child.wait_with_output())
                .await
                .map_err(|_| {
                    anyhow::anyhow!(
                        "trial task {} ({}) timed out after {} s",
                        req.task_id,
                        req.arm.as_str(),
                        req.timeout.as_secs()
                    )
                })??;
            drop(temp_dir);
            let wall_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                anyhow::bail!(
                    "agent {} exited {}: {}",
                    self.label(),
                    output.status,
                    stderr.trim()
                );
            }
            let raw_output = String::from_utf8_lossy(&output.stdout).into_owned();
            Ok(AgentOutcome {
                raw_output,
                wall_ms,
            })
        })
    }
}

fn write_private_file(path: &std::path::Path, bytes: &[u8]) -> anyhow::Result<()> {
    #[cfg(unix)]
    {
        use std::io::Write as _;
        use std::os::unix::fs::OpenOptionsExt as _;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(path)
            .with_context(|| format!("creating {}", path.display()))?;
        f.write_all(bytes)
            .with_context(|| format!("writing {}", path.display()))?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::write(path, bytes).with_context(|| format!("writing {}", path.display()))
    }
}

/// Deterministic in-process [`TrialAgent`] that talks real JSON-RPC over [`McpHost::client`] for tests.
pub struct StubAgent<H: WorkerHost> {
    host_a: Arc<McpHost<H>>,
    host_b: Arc<McpHost<H>>,
    tasks_by_id: BTreeMap<String, TrialTask>,
}

impl<H: WorkerHost> std::fmt::Debug for StubAgent<H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StubAgent")
            .field("tasks", &self.tasks_by_id.len())
            .finish()
    }
}

impl<H: WorkerHost> StubAgent<H> {
    /// Builds a stub agent driving `host_a` (Arm A) and `host_b` (Arm B).
    #[must_use]
    pub fn new(host_a: Arc<McpHost<H>>, host_b: Arc<McpHost<H>>, tasks: &[TrialTask]) -> Self {
        let tasks_by_id = tasks.iter().map(|t| (t.id.clone(), t.clone())).collect();
        Self {
            host_a,
            host_b,
            tasks_by_id,
        }
    }
}

impl<H: WorkerHost> TrialAgent for StubAgent<H> {
    fn label(&self) -> String {
        "stub".to_owned()
    }

    fn run_task(
        &self,
        req: AgentRequest,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<AgentOutcome>> + Send + '_>> {
        Box::pin(async move {
            let started = Instant::now();
            let host = match req.arm {
                TrialArm::ArmA => &self.host_a,
                TrialArm::ArmB => &self.host_b,
            };
            let token = req
                .mcp
                .env
                .get(ENV_TOKEN)
                .context("missing HTUI_MCP_TOKEN in McpServerSpec")?;
            let mut client = host
                .client(token)
                .map_err(|err| anyhow::anyhow!("opening in-process MCP client: {err}"))?;
            client.initialize().await?;
            let advertised = client.tool_names().await?;
            let task = self
                .tasks_by_id
                .get(&req.task_id)
                .with_context(|| format!("unknown task_id {}", req.task_id))?;

            match req.arm {
                TrialArm::ArmA => {
                    anyhow::ensure!(
                        advertised
                            == [
                                "box_profile",
                                "item_query",
                                "item_read",
                                "document_read",
                                "requirement_query",
                                "requirement_read",
                            ],
                        "unexpected Arm A advertised tools: {advertised:?}"
                    );
                    let page = client.call("item_query", json!({ "limit": 50 })).await?;
                    anyhow::ensure!(!page.is_error, "item_query error: {}", page.text);
                    if let Some(primary) = &task.primary_target
                        && !primary.as_str().contains(":DOC:")
                        && !primary.as_str().starts_with("alpha:R-")
                        && !primary.as_str().starts_with("gamma:R-")
                    {
                        let key_part = primary
                            .as_str()
                            .split('#')
                            .next()
                            .unwrap_or(primary.as_str());
                        let key_part = key_part.replace(":DEC:", ":");
                        let read_res = client.call("item_read", json!({ "key": key_part })).await?;
                        anyhow::ensure!(!read_res.is_error, "item_read error: {}", read_res.text);
                    }
                }
                TrialArm::ArmB => {
                    anyhow::ensure!(
                        advertised
                            == [
                                "box_profile",
                                "search_concepts",
                                "item_query",
                                "item_read",
                                "document_read",
                                "requirement_query",
                                "requirement_read",
                            ],
                        "unexpected Arm B advertised tools: {advertised:?}"
                    );
                    let res = client
                        .call(
                            "search_concepts",
                            json!({ "query": task.prompt, "limit": 5 }),
                        )
                        .await?;
                    anyhow::ensure!(!res.is_error, "search_concepts error: {}", res.text);
                }
            }

            let found_ids: Vec<String> = match req.arm {
                TrialArm::ArmA => task
                    .primary_target
                    .iter()
                    .take(1)
                    .map(|id| id.as_str().to_owned())
                    .collect(),
                TrialArm::ArmB => task
                    .expected_targets
                    .iter()
                    .map(|id| id.as_str().to_owned())
                    .collect(),
            };
            let confidence = if found_ids.is_empty() { 0.1 } else { 0.9 };
            let payload: Value = json!({
                "found_ids": found_ids,
                "confidence": confidence,
                "reasoning": format!("stub {} on {}", req.arm.as_str(), req.task_id),
            });
            let wall_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
            Ok(AgentOutcome {
                raw_output: payload.to_string(),
                wall_ms,
            })
        })
    }
}

/// Builds the prompt sent to an agent for `task` in `workspace_slug`.
#[must_use]
pub fn build_task_prompt(task: &TrialTask, workspace_slug: &str, arm: TrialArm) -> String {
    let search_hint = match arm {
        TrialArm::ArmA => {
            "Use the htui MCP read tools (`item_query`, `item_read`, `document_read`, `requirement_query`, `requirement_read`)."
        }
        TrialArm::ArmB => {
            "Use the htui MCP tools (`search_concepts` and the read tools `item_query`, `item_read`, `document_read`, `requirement_query`, `requirement_read`)."
        }
    };
    format!(
        "You are answering a workspace-scale retrieval task over htui workspace `{workspace_slug}`.\n\
         {search_hint}\n\
         Do NOT read files from disk or use shell/external tools — answer strictly from the htui MCP tools.\n\
         Qualify every item, decision, requirement, note, or owner document ID with its project slug:\n\
         - Open item: `<slug>:<KEY>` (e.g. `alpha:MOD-1` or `@{workspace_slug}:WS-1`)\n\
         - Closed item / decision: `<slug>:DEC:<KEY>`\n\
         - Requirement: `<slug>:<R-KEY>`\n\
         - Owner document: `<slug>:DOC:<kind>`\n\
         - Item note: `<slug>:<KEY>#note:<n>`\n\n\
         Task ({id}): {prompt}\n\n\
         End your response with a single JSON object (optionally inside ```json ... ```) matching this exact schema:\n\
         {{\"found_ids\": [\"<slug>:<KEY>\"], \"confidence\": 0.0, \"reasoning\": \"<concise explanation>\"}}",
        id = task.id,
        prompt = task.prompt
    )
}

/// Configuration for [`run_trial`].
#[derive(Debug, Clone)]
pub struct TrialRunConfig {
    /// Workspace label recorded in `trial_results.json`.
    pub workspace_label: String,
    /// Number of independent runs per arm (`>= 1`).
    pub runs_per_arm: usize,
    /// Per-task wall-clock timeout.
    pub timeout: Duration,
    /// Read-only `ToolScope` `user` field.
    pub user: UserId,
    /// Workspace ID for `ToolScope::workspace_id`.
    pub workspace_id: WorkspaceId,
    /// Anchor project ID for `ToolScope::project_id`.
    pub anchor_project_id: ProjectId,
    /// Workspace slug used in task prompts.
    pub workspace_slug: String,
}

/// An arm's MCP host paired with its host-side call accumulator.
pub struct ArmHost<'a, H: WorkerHost> {
    /// Host serving MCP sessions for this arm.
    pub host: &'a Arc<McpHost<H>>,
    /// Accumulator attached via [`McpHost::with_observer`].
    pub observer: &'a CallAccumulator,
}

impl<H: WorkerHost> std::fmt::Debug for ArmHost<'_, H> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ArmHost").finish_non_exhaustive()
    }
}

/// Executes `runs_per_arm` runs across both Arm A and Arm B with isolated per-task [`htui_orch::tools::ToolLease`]s.
///
/// # Errors
///
/// Fails if `runs_per_arm == 0` or opening a [`htui_orch::tools::ToolLease`] from `McpHost` fails.
pub async fn run_trial<H: WorkerHost, A: TrialAgent>(
    config: &TrialRunConfig,
    arm_a: ArmHost<'_, H>,
    arm_b: ArmHost<'_, H>,
    frozen: &FrozenTrialTasks,
    corpus: &Corpus,
    agent: &A,
) -> anyhow::Result<TrialResults> {
    anyhow::ensure!(config.runs_per_arm >= 1, "--runs must be >= 1");
    let started_at = Utc::now();
    let mut records = Vec::with_capacity(2 * config.runs_per_arm * frozen.set.tasks.len());

    for arm in TrialArm::ALL {
        let (host, acc) = match arm {
            TrialArm::ArmA => (arm_a.host, arm_a.observer),
            TrialArm::ArmB => (arm_b.host, arm_b.observer),
        };
        for run_index in 0..config.runs_per_arm {
            for task in &frozen.set.tasks {
                // Drain any leftover events before opening this isolated session.
                let _ = acc.take_summary();
                let scope =
                    read_only_scope(config.user, config.workspace_id, config.anchor_project_id);
                let lease = host
                    .open(scope)
                    .map_err(|err| anyhow::anyhow!("opening MCP lease: {err}"))?;
                let req = AgentRequest {
                    prompt: build_task_prompt(task, &config.workspace_slug, arm),
                    mcp: lease.spec.clone(),
                    advertised_tools: lease.tools.clone(),
                    arm,
                    task_id: task.id.clone(),
                    timeout: config.timeout,
                };
                let started = Instant::now();
                let outcome = agent.run_task(req).await;
                drop(lease);
                let calls = acc.take_summary();

                let record = match outcome {
                    Ok(done) => {
                        let (parsed_answer, grade) = grade_task(task, &done.raw_output, None);
                        TaskRunRecord {
                            arm,
                            run_index,
                            task_id: task.id.clone(),
                            class: task.class,
                            raw_output: done.raw_output,
                            parsed_answer,
                            grade,
                            calls,
                            wall_ms: done.wall_ms,
                            error: None,
                        }
                    }
                    Err(err) => {
                        let wall_ms =
                            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                        TaskRunRecord {
                            arm,
                            run_index,
                            task_id: task.id.clone(),
                            class: task.class,
                            raw_output: String::new(),
                            parsed_answer: None,
                            grade: TaskGrade {
                                lenient: false,
                                strict: false,
                                trap_hit: false,
                                parse_error: None,
                                overridden: None,
                            },
                            calls,
                            wall_ms,
                            error: Some(format!("{err:#}")),
                        }
                    }
                };
                records.push(record);
            }
        }
    }

    let finished_at = Utc::now();
    let (htui_commit, htui_dirty) = git_head_status().await;
    Ok(TrialResults {
        schema: TRIAL_RESULTS_SCHEMA,
        meta: TrialMeta {
            started_at,
            finished_at,
            workspace: config.workspace_label.clone(),
            task_set: frozen.set.set.clone(),
            task_file: frozen.path.display().to_string(),
            task_sha256: frozen.sha256.clone(),
            runs_per_arm: config.runs_per_arm,
            agent_label: agent.label(),
            corpus_docs: doc_counts(corpus),
            corpus_points: corpus.point_counts(),
            htui_commit,
            htui_dirty,
        },
        tasks: frozen.set.tasks.clone(),
        records,
    })
}

fn read_only_scope(user: UserId, workspace_id: WorkspaceId, project_id: ProjectId) -> ToolScope {
    ToolScope {
        run_id: RunId::new(),
        step_id: StepId::new(),
        project_id,
        workspace_id: Some(workspace_id),
        item_id: None,
        box_id: htui_core::model::BoxId::new(),
        work_box_id: htui_core::model::BoxId::new(),
        user,
        fence: StepFence::Unleased,
        output_kind: None,
        hostname: HostnameLine::Omitted,
        command_queue: false,
        cwd: std::env::temp_dir(),
        extra_dirs: Vec::new(),
        transport: Transport::Acp,
        toolbox_writes: false,
        coordinator: None,
    }
}

async fn git_head_status() -> (String, Option<bool>) {
    tokio::task::spawn_blocking(|| {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let rev = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo_root)
            .args(["rev-parse", "HEAD"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .and_then(|o| String::from_utf8(o.stdout).ok())
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let Some(commit) = rev else {
            return ("unknown".to_owned(), None);
        };
        let dirty = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo_root)
            .args(["status", "--porcelain"])
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| !o.stdout.is_empty());
        (commit, dirty)
    })
    .await
    .unwrap_or_else(|_| ("unknown".to_owned(), None))
}

#[cfg(test)]
mod tests {
    use htui_core::fixtures::ids;
    use htui_store::Backend;

    use super::*;
    use crate::trial::fixture::seed_trial_fixture;
    use crate::trial::grader::GradeOverride;
    use crate::trial::report::{regrade, summarize, write};
    use crate::trial::tasks::{DEFAULT_TRIAL_FILE, read_verified};
    use crate::workspace_corpus::build_from_store;

    #[derive(Debug)]
    struct MockSearch;

    impl htui_mcp::search::ConceptSearch for MockSearch {
        fn search(
            &self,
            _query: htui_mcp::search::ConceptQuery,
        ) -> Pin<
            Box<dyn Future<Output = Result<htui_mcp::search::ConceptAnswer, String>> + Send + '_>,
        > {
            Box::pin(async {
                Ok(htui_mcp::search::ConceptAnswer {
                    hits: Vec::new(),
                    unavailable: Vec::new(),
                })
            })
        }
    }

    #[tokio::test]
    async fn end_to_end_trial_with_stub_agent_counts_calls_and_writes_report() {
        let (store, ws) = seed_trial_fixture().await;
        let corpus = build_from_store(&store, &ws)
            .await
            .expect("build workspace corpus");
        let frozen = read_verified(std::path::Path::new(DEFAULT_TRIAL_FILE)).expect("tasks");

        let acc_a = Arc::new(CallAccumulator::new());
        let host_a = Arc::new(
            McpHost::new(Backend::memory(store.clone()))
                .expect("host_a")
                .with_observer(Arc::clone(&acc_a) as Arc<dyn CallObserver>),
        );

        let acc_b = Arc::new(CallAccumulator::new());
        let host_b = Arc::new(
            McpHost::new(Backend::memory(store))
                .expect("host_b")
                .with_search(Arc::new(MockSearch))
                .with_observer(Arc::clone(&acc_b) as Arc<dyn CallObserver>),
        );

        let agent = StubAgent::new(Arc::clone(&host_a), Arc::clone(&host_b), &frozen.set.tasks);
        let config = TrialRunConfig {
            workspace_label: "fixture:platform".to_owned(),
            runs_per_arm: 2,
            timeout: Duration::from_secs(30),
            user: ids::USER,
            workspace_id: ws.workspace_id,
            anchor_project_id: ws.projects[0].project_id,
            workspace_slug: ws.slug.clone(),
        };

        let mut results = run_trial(
            &config,
            ArmHost {
                host: &host_a,
                observer: &acc_a,
            },
            ArmHost {
                host: &host_b,
                observer: &acc_b,
            },
            &frozen,
            &corpus,
            &agent,
        )
        .await
        .expect("run_trial");

        // 2 arms * 2 runs * 18 tasks = 72 records.
        assert_eq!(results.records.len(), 72);

        let summary = summarize(&results);
        assert_eq!(summary.arm_a.overall.n, 36);
        assert_eq!(summary.arm_b.overall.n, 36);
        assert_eq!(summary.arm_b.overall.strict, 36);
        // Host-counted calls match exact expected counts per tool.
        assert_eq!(summary.arm_a.total_calls, 56);
        assert_eq!(summary.arm_a.calls_by_tool.get("item_query"), Some(&36));
        assert_eq!(summary.arm_a.calls_by_tool.get("item_read"), Some(&20));
        assert!(!summary.arm_a.calls_by_tool.contains_key("search_concepts"));
        assert_eq!(summary.arm_b.total_calls, 36);
        assert_eq!(
            summary.arm_b.calls_by_tool.get("search_concepts"),
            Some(&36)
        );
        assert_eq!(summary.arm_a.error_calls, 0);
        assert_eq!(summary.arm_b.error_calls, 0);

        let dir = tempfile::tempdir().expect("tempdir");
        regrade(
            &mut results,
            &[GradeOverride {
                task_id: "t01".to_owned(),
                arm: TrialArm::ArmA,
                run_index: 0,
                lenient: false,
                strict: false,
                reason: "test override".to_owned(),
            }],
        )
        .expect("regrade");
        write(&results, dir.path()).expect("write");
        assert!(dir.path().join("trial_results.json").is_file());
        assert!(dir.path().join("trial_report.md").is_file());
    }

    #[tokio::test]
    async fn live_qdrant_and_pg_trial_wiring_executes_real_mcp_search_and_reads() {
        use htui_core::qdrant::QdrantUrl;
        use htui_store::embed::{DENSE_DIM, HashEmbedder};
        use htui_store::qdrant_settings::QdrantSettings;

        let _qdrant_turn = htui_store::testkit::qdrant_turn().await;
        let qdrant = std::env::var("HTUI_TEST_QDRANT_URL")
            .ok()
            .filter(|v| !v.trim().is_empty());
        let Some(qdrant) = qdrant else {
            eprintln!("skipping live trial wiring test: HTUI_TEST_QDRANT_URL unset");
            return;
        };
        let Some(db) = htui_store::testkit::fresh_db().await else {
            eprintln!("skipping live trial wiring test: HTUI_TEST_DATABASE_URL unset");
            return;
        };

        // Seed the 136-item 3-project trial fixture into real Postgres and connect read-only.
        let ws = crate::trial::fixture::seed_trial_into(
            &db.store,
            db.store.this_user(),
            db.store.this_box(),
        )
        .await;
        let pg_ro = htui_store::PgStore::connect_read_only(&db.url, None, Duration::from_secs(10))
            .await
            .expect("PgStore connect_read_only");
        let corpus = build_from_store(&pg_ro, &ws)
            .await
            .expect("build workspace corpus from Postgres");
        let frozen = read_verified(std::path::Path::new(DEFAULT_TRIAL_FILE)).expect("tasks");
        // Subset to 3 tasks (one per class) to keep the live wiring check fast.
        let mut sub_frozen = frozen;
        sub_frozen.set.tasks = vec![
            sub_frozen.set.tasks[0].clone(),
            sub_frozen.set.tasks[7].clone(),
            sub_frozen.set.tasks[13].clone(),
        ];

        let collection = format!("htui_bench_trial_{}", uuid::Uuid::now_v7().simple());
        let qdrant_settings =
            QdrantSettings::new(QdrantUrl::parse(&qdrant).expect("valid Qdrant URL"), None);
        let qdrant_store = crate::trial::search::index_trial_collection(
            &qdrant_settings,
            &collection,
            HashEmbedder::new(DENSE_DIM),
            &corpus,
        )
        .await;

        let cleanup_client = qdrant_client::Qdrant::from_url(&qdrant)
            .skip_compatibility_check()
            .build()
            .expect("raw qdrant");

        let qdrant_store = match qdrant_store {
            Ok(s) => s,
            Err(err) => {
                let _ = cleanup_client.delete_collection(collection.as_str()).await;
                panic!("index_trial_collection failed: {err:#}");
            }
        };

        let acc_a = Arc::new(CallAccumulator::new());
        let host_a = Arc::new(
            McpHost::new(pg_ro.clone())
                .expect("host_a")
                .with_observer(Arc::clone(&acc_a) as Arc<dyn CallObserver>),
        );
        let acc_b = Arc::new(CallAccumulator::new());
        let host_b = Arc::new(
            McpHost::new(pg_ro)
                .expect("host_b")
                .with_search(Arc::new(crate::trial::search::BenchConceptSearch::new(
                    qdrant_store,
                )))
                .with_observer(Arc::clone(&acc_b) as Arc<dyn CallObserver>),
        );

        let agent = StubAgent::new(
            Arc::clone(&host_a),
            Arc::clone(&host_b),
            &sub_frozen.set.tasks,
        );
        let config = TrialRunConfig {
            workspace_label: "live:platform".to_owned(),
            runs_per_arm: 1,
            timeout: Duration::from_secs(30),
            user: db.store.this_user(),
            workspace_id: ws.workspace_id,
            anchor_project_id: ws.projects[0].project_id,
            workspace_slug: ws.slug.clone(),
        };
        let res = run_trial(
            &config,
            ArmHost {
                host: &host_a,
                observer: &acc_a,
            },
            ArmHost {
                host: &host_b,
                observer: &acc_b,
            },
            &sub_frozen,
            &corpus,
            &agent,
        )
        .await;

        // Also assert real Qdrant search_concepts returns at least one hit for seeded text.
        let hit_check = if res.is_ok() {
            let scope = read_only_scope(
                db.store.this_user(),
                ws.workspace_id,
                ws.projects[0].project_id,
            );
            let lease = host_b.open(scope).expect("open lease");
            let mut client = host_b.client(&lease.spec.env[ENV_TOKEN]).expect("client");
            client.initialize().await.expect("init");
            let reply = client
                .call(
                    "search_concepts",
                    json!({ "query": "Qdrant shards workspace detach", "limit": 5 }),
                )
                .await
                .expect("search_concepts");
            let _ = acc_b.take_summary();
            Some(reply)
        } else {
            None
        };

        let _ = cleanup_client.delete_collection(collection.as_str()).await;

        let res = res.expect("live run_trial succeeds");
        assert_eq!(res.records.len(), 6);
        let summary = summarize(&res);
        assert_eq!(summary.arm_b.calls_by_tool.get("search_concepts"), Some(&3));
        assert_eq!(summary.arm_b.error_calls, 0);

        let reply = hit_check.expect("hit check ran");
        assert!(!reply.is_error, "{reply:?}");
        let parsed: Value = serde_json::from_str(&reply.text).expect("search JSON");
        let hits = parsed["hits"].as_array().expect("hits array");
        assert!(!hits.is_empty(), "expected Qdrant hits, got {parsed}");
    }

    #[tokio::test]
    async fn cli_agent_custom_executes_in_isolated_dir_and_enforces_timeout() {
        let (store, ws) = seed_trial_fixture().await;
        let host = McpHost::new(Backend::memory(store)).expect("host");
        let lease = host
            .open(read_only_scope(
                ids::USER,
                ws.workspace_id,
                ws.projects[0].project_id,
            ))
            .expect("lease");

        // 1. Custom backend reads HTUI_TRIAL_MCP_CONFIG, sees empty isolated work dir, returns JSON.
        let agent = CliAgent::new(AgentBackend::Custom {
            command: r#"test -f "$HTUI_TRIAL_MCP_CONFIG" && test -f "$HTUI_TRIAL_PROMPT_FILE" && test -z "$(ls -A .)" && printf '{"found_ids":["alpha:MOD-1"],"confidence":0.9,"reasoning":"ok"}'"#.to_owned(),
        });
        assert_eq!(agent.label(), "custom");
        let req = AgentRequest {
            prompt: "find alpha:MOD-1".to_owned(),
            mcp: lease.spec.clone(),
            advertised_tools: lease.tools.clone(),
            arm: TrialArm::ArmA,
            task_id: "t01".to_owned(),
            timeout: Duration::from_secs(10),
        };
        let out = agent.run_task(req).await.expect("custom runs");
        assert!(out.raw_output.contains("alpha:MOD-1"), "{out:?}");

        // 2. Timeout enforcement.
        let sleeper = CliAgent::new(AgentBackend::Custom {
            command: "sleep 5".to_owned(),
        });
        let err = sleeper
            .run_task(AgentRequest {
                prompt: "slow".to_owned(),
                mcp: lease.spec.clone(),
                advertised_tools: lease.tools.clone(),
                arm: TrialArm::ArmA,
                task_id: "t01".to_owned(),
                timeout: Duration::from_millis(50),
            })
            .await
            .expect_err("must time out");
        assert!(err.to_string().contains("timed out"), "{err}");

        // 3. Agy backend fails fast with explicit unsupported message.
        let agy = CliAgent::new(AgentBackend::Agy { model: None });
        let err = agy
            .run_task(AgentRequest {
                prompt: "x".to_owned(),
                mcp: lease.spec.clone(),
                advertised_tools: lease.tools.clone(),
                arm: TrialArm::ArmA,
                task_id: "t01".to_owned(),
                timeout: Duration::from_secs(5),
            })
            .await
            .expect_err("agy unsupported");
        assert!(err.to_string().contains("does not support"), "{err}");
    }

    #[tokio::test]
    async fn run_trial_records_exec_error_without_double_counting_parse_error() {
        struct FailingAgent;
        impl TrialAgent for FailingAgent {
            fn label(&self) -> String {
                "failing".to_owned()
            }
            fn run_task(
                &self,
                _req: AgentRequest,
            ) -> Pin<Box<dyn Future<Output = anyhow::Result<AgentOutcome>> + Send + '_>>
            {
                Box::pin(async { anyhow::bail!("agent crashed") })
            }
        }

        let (store, ws) = seed_trial_fixture().await;
        let corpus = build_from_store(&store, &ws).await.expect("corpus");
        let mut frozen = read_verified(std::path::Path::new(DEFAULT_TRIAL_FILE)).expect("tasks");
        frozen.set.tasks.truncate(1);

        let acc_a = Arc::new(CallAccumulator::new());
        let host_a = Arc::new(
            McpHost::new(Backend::memory(store.clone()))
                .expect("host_a")
                .with_observer(Arc::clone(&acc_a) as Arc<dyn CallObserver>),
        );
        let acc_b = Arc::new(CallAccumulator::new());
        let host_b = Arc::new(
            McpHost::new(Backend::memory(store))
                .expect("host_b")
                .with_observer(Arc::clone(&acc_b) as Arc<dyn CallObserver>),
        );
        let config = TrialRunConfig {
            workspace_label: "fixture:platform".to_owned(),
            runs_per_arm: 1,
            timeout: Duration::from_secs(5),
            user: ids::USER,
            workspace_id: ws.workspace_id,
            anchor_project_id: ws.projects[0].project_id,
            workspace_slug: ws.slug.clone(),
        };
        let res = run_trial(
            &config,
            ArmHost {
                host: &host_a,
                observer: &acc_a,
            },
            ArmHost {
                host: &host_b,
                observer: &acc_b,
            },
            &frozen,
            &corpus,
            &FailingAgent,
        )
        .await
        .expect("run_trial completes with recorded errors");
        let summary = summarize(&res);
        assert_eq!(summary.arm_a.overall.exec_errors, 1);
        assert_eq!(summary.arm_a.overall.parse_errors, 0);
        assert_eq!(summary.arm_b.overall.exec_errors, 1);
        assert_eq!(summary.arm_b.overall.parse_errors, 0);
    }
}
