# Reading rules for the agents /handoff-run spawns

Paste the block below, as it is, into the prompt of every agent the main thread starts by hand: the planner, the
fact-check agents, the architect and the reviewer. (`task-lane.js` and `task_lane.py` carry their own copy for
implementers, verifiers and repairs.) Without it an agent learns the rule by being refused: in the 2026-11-26
transcripts planner and fact-check agents were refused 10 to 30 times each, one wasted turn at full context per
refusal.

What the Gortex hook refuses in the primary checkout, and what to do instead:

| Refused | Because | Do |
|---|---|---|
| `grep`/`rg` whose pattern matches indexed symbol names, in a shell command | symbol lookups belong to the graph | `search(operation:"symbols", query:"<name>")`; for a literal string or regex, `search(operation:"text", query:"…")` |
| `Read` (or a scripted file read) of an indexed source file | whole-file reads | `read(operation:"source", target:{symbol:"<id>"})` for one symbol, `read(operation:"symbols", target:{symbols:[…]})` for several, `read(operation:"file", target:{file:"<path>"})` for a file that has to be read whole |
| the same call again after a refusal | the refusal is replayed | change the call; never retry it |

Not refused: reading or grepping files that are not indexed source (`.claude/plans/**`, `docs/**`, `HANDOFF.md`,
`*.sql` migrations, snapshots, logs under `/tmp`), `git` commands, `psql`, `cargo`.

## The block

```
Reading code in this checkout (a Gortex hook enforces it; a refused call is a wasted turn, so do not learn it by trial):
- A symbol: search(operation:"symbols", query:"<name>"), then read(operation:"source", target:{symbol:"<id>"});
  several bodies in one call with read(operation:"symbols", target:{symbols:[...]}).
- A string or regex in source: search(operation:"text", query:"..."). Never grep/rg for it in a shell command: a
  pattern that matches symbol names is refused.
- Callers and uses: relations(operation:"usages", target:{symbol:"<id>"}).
- Never Read an indexed source file whole and never read it from a script; a file that must be read whole goes
  through read(operation:"file", target:{file:"<path>"}).
- After a refusal, change the call. Do not send it again.
- Plans, briefs, docs, HANDOFF.md, migrations, snapshots and /tmp files are not indexed source: read and grep them
  with the native tools. git, psql and cargo are never refused.
- Batch: put the lookups one step needs into a single turn.
```

In a worktree, and in a sandbox whose `gortex daemon status` lists no tracked repo, the checkout is not indexed:
drop the block and say "this checkout is not indexed: use native Read/Grep, one window of at most ~150 lines at a
time".
