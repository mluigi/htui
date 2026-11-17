# MOD-179 M2 R1b brief: review fix round, worker read sharing

Fix round for the rust-reviewer findings over `97bbed40..6f76ca92`. Confirm each finding against the code before
acting; if one is wrong, say so instead of changing code. Background: M2 plan M2-D2
(`.claude/plans/mod-179-m2-boxes-tool-install.plan.md` §Shared decisions) — read that bullet only if needed.

Files owned: `crates/htui/src/agent_worker.rs`, `crates/htui/tests/it/install.rs`.

## Findings to fix

**L1. Reads already in progress are not shared.** `agent_worker.rs` `tool_versions` (~2491): each
`ToolVersions` on a cold or stale cache spawns its own `run_tool_versions`, so two quick asks (the harness activates
Settings twice at start; offline, every activation inside the client timeout) each send a full set of GETs against
GitHub's 60/h unauthenticated limit. Fix: keep the keys currently being read on the runtime (shared with the task,
like the cache, lock never held across an await). A request whose stale keys are all already in flight does not
start a read; it is answered when that read lands (e.g. a list of pending reply addresses the reading task answers
from the cache when it finishes, or a `futures::future::Shared` per read). `refresh: true` while a read is in flight
also joins it rather than starting a second one. Keep: one reply per request, panic last word per request
(`Failed { request: "tool_versions" }` to every joined address if the task panics), no install claim, the loop never
awaits. Tests (in-module, beside the existing `tool_versions_*`): two requests on a cold cache with a `chunk_delay`
release route make exactly one release GET and both get a `ToolVersions` reply at their own seq; a refresh during an
in-flight read joins it.

**L5 (worker/e2e side).** In `tests/it/install.rs`: the start-of-test assertion that accepts "1 or 2" release GETs
goes back to exactly 1 once L1 lands; and the install case asserts that the re-read after `ToolDone` makes no new
release GET (the plan seeded the cache).

## Check
`cargo test -p htui --all-features --lib -- agent_worker::tests::tool_versions_ agent_worker::tests::a_tool agent_worker::tests::install`
· `cargo nextest run -p htui --all-features -E 'binary(it) and test(/^install::/)'`
· `cargo clippy -p htui --all-features --all-targets -- -D warnings` · `cargo clippy -p htui -- -D warnings` · `cargo fmt`.
