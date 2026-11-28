export const meta = {
  name: 'handoff-task-lane',
  description: 'Run plan tasks serially on one branch: one TDD implementer per task from a task brief; no verifier (the item reviewer is the one verify pass)',
  phases: [
    { title: 'Implement', detail: 'one implementer per task, brief-only context, crate-scoped tests' },
  ],
}

// Run with Workflow({ scriptPath: '.claude/skills/handoff-run/scripts/task-lane.js', args }).
// args: {
//   item:   'MOD-150 M1'            commit-subject tag
//   dir:    '/abs/checkout'         the checkout this lane owns (primary or a worktree)
//   branch: 'hr/MOD-150'
//   env:    'hr sandbox: ...'       one or two lines of environment facts (database, sandbox, no push)
//   notes:  '...'                   repo gotchas that apply to this item (from memory), a few lines
//   models: { implementer: 'sonnet' }   optional; a missing or null stage inherits the session model
//   base:   '<hash>'                optional: the lane's base commit (else the first implementer's base=)
//   tasks: [{
//     key:    'T1', title: '...',
//     brief:  '.claude/plans/<name>.briefs/T1.md'   the ONLY planning text the agents read
//     files:  'crates/x/src/a.rs, ...'              files the task owns
//     test:   'cargo test -p htui-store --all-features --no-fail-fast -- --test-threads=1'
//     fixRound: true                                optional: the brief lists reviewer findings to confirm, then fix
//     skipImpl: 'reason'                            optional: work already committed, skip the task
//     resume: true                                  optional: a previous implementer was cut off
//   }]
// }
// No verifier runs here: the item's configured reviewer is the one verify pass, after every lane has merged.
// The full gate is NOT run here at all: the main thread runs targeted checks once per lane, and the full gate is the
// maintainer's on the merged tree.
const A = args
const M = A.models || {}
// Spread into agent() options: no `model` key at all when the stage inherits.
const on = stage => (M[stage] && M[stage] !== 'inherit' ? { model: M[stage] } : {})

// Implementers start from brief-pack.py: the brief plus the source it names.
const common = (t, pack = true) => `
Repo: htui (Rust workspace). ${A.env || ''} Work ONLY in \`${A.dir}\` (cd there first; branch \`${A.branch}\`).
Your task is **${t.key}: ${t.title}**. ${pack
  ? 'Start with ONE command, \`python3 .claude/skills/handoff-run/scripts/brief-pack.py ' + t.brief + '\`: it prints the brief and, under it, the current source of the symbols the brief names. Do not read again anything that output printed.'
  : t.briefs ? 'Its briefs are ' + t.briefs.map(b => '\`' + b + '\`').join(', ') + ': read each once, in full.' : 'Its brief is \`' + t.brief + '\`: read it once, in full.'}
The brief is the complete specification for this task; do not open the plan, the PRD or any blueprint unless the brief
names a section to read.
Files this task owns (touch nothing else; if you must, say so in the report): ${t.files}.
Reading more code: ask for a symbol, never a file. Gortex MCP first (ToolSearch
"select:mcp__gortex__read,mcp__gortex__search,mcp__gortex__relations"): search(operation:"symbols", query:"<name>"),
then read(operation:"source", target:{symbol:"<id>"}), or read(operation:"symbols", target:{symbols:[...]}) for
several bodies in one call; relations(operation:"usages") for callers. Fall back ONLY when a Gortex call fails or
answers that the checkout is not tracked (a worktree; a sandbox whose daemon tracks no repo): \`git grep -n\` for the
line, then one window of at most ~150 lines (\`sed -n 'A,Bp' <path>\`); never a whole large file, and not
\`git show HEAD:<path>\` for a file that is on disk. Where a Gortex hook blocks native Edit, edit with an anchored
scripted replace that asserts one match; in a worktree use native Read/Grep/Edit and never a Gortex edit tool.
After an edit, do not read the file again: the edit's result and \`git diff\` are the record.
${A.notes || ''}`

const git = t => `
Git: commit incrementally, staging explicit paths only. Subjects use the conventional prefix and contain
\`${A.item} ${t.key}\`; the body ends with the line "Co-Authored-By: <the model you are running as> <noreply@anthropic.com>" (e.g. Claude Opus 5.5).
FORBIDDEN: git add -A / git add . (repo-wide), git stash, commit --amend, rebase, reset --hard, other branches,
WORKFLOW_SKIP_HOOK, --no-verify, pushing. Never kill cargo processes you did not start; never wait with a
\`until ! pgrep ...\` loop.
Checks: ONE command runs this task's tests, clippy (with and without --all-features) and rustfmt on its crates, and
prints only what failed:
  python3 .claude/skills/handoff-run/scripts/task-check.py --brief ${t.brief}
(add \`-p <crate>\` for a crate you touched that the checks do not name; should it report no check command, give
it this one with --test: ${t.test}). While you work on one failing test, run that test alone; run task-check before
the commit you report, and never the workspace gate (the main thread runs targeted checks once for the lane).
\`--no-fail-fast\` goes BEFORE the \`--\`.
Live Qdrant tests (qdrant_live, qdrant_worker, live_qdrant_*) run in an hr sandbox too. Only if one fails with
"create collection: ... Timeout expired" (a run whose Qdrant predates its tmpfs): stop running them, prefix every
cargo command with \`env -u HTUI_TEST_QDRANT_URL\`, and report the live cases as owed on the host.
Keep every single command under 4 minutes of wall time: a longer one must run in the background and be checked at
intervals under 4 minutes, because an agent idle for 5 minutes pays to reload its whole context.
Report every commit hash. Keep the report short: what changed, what is owed, nothing the diff already says.`

const REPORT = {
  type: 'object',
  properties: {
    commits: { type: 'array', items: { type: 'string' } },
    checks_passed: { type: 'boolean' },
    summary: { type: 'string' },
    deviations: { type: 'array', items: { type: 'string' } },
    owed_on_host: { type: 'array', items: { type: 'string' } },
    rejected_findings: { type: 'array', items: { type: 'string' } },
  },
  required: ['commits', 'checks_passed', 'summary', 'deviations'],
}

const baseOf = rep => (rep && rep.deviations.find(d => d.startsWith('base=')) || '').slice(5)

// Implement only. No verifier runs here: the configured reviewer, once over the item's merged range, is the one
// verify pass (conformance to the briefs, breakage and quality), and its findings go to one fix round.
const results = []
let laneBase = A.base || ''

for (const t of A.tasks) {
  phase('Implement')
  const impl = t.skipImpl
    ? { commits: [], checks_passed: true, summary: 'implement skipped: ' + t.skipImpl, deviations: [] }
    : await agent(
      `${common(t)}
You are the IMPLEMENTER for ${t.key}. ${t.fixRound
  ? 'This is a review fix round: the brief lists the reviewer\'s findings. For EACH one, first confirm it against the code (reviewers can be wrong); fix only what you confirm, test-first where a test can pin it, and list what you reject, with the reason, in "rejected_findings". Look hardest for behaviour your fix could regress next to the lines it touches.'
  : 'Implement the brief test-first: write the tests, watch them fail, then implement.'}
${t.resume ? 'RESUME: a previous implementer was cut off. Read `git -C ' + A.dir + ' log --oneline -15` and `git -C ' + A.dir + ' status`, then continue; do not restart.' : ''}
Before you start, note the current commit (\`git -C ${A.dir} rev-parse HEAD\`) and return it as the first entry of
"deviations" in the form "base=<hash>".
${git(t)}`,
      { label: `implement:${t.key}`, phase: 'Implement', schema: REPORT, ...on('implementer') },
    )
  if (!impl) {
    log(`${t.key}: implementer died; lane stopped here, resume with tasks from ${t.key} and resume:true`)
    results.push({ key: t.key, impl: null, stopped: true })
    break
  }
  log(`${t.key} implement: checks_passed=${impl.checks_passed} commits=${impl.commits.length}`)
  if (!laneBase) laneBase = t.base || baseOf(impl)
  results.push({ key: t.key, impl })
  if (!impl.checks_passed) {
    log(`${t.key}: checks did not pass; lane stopped so later tasks do not build on it`)
    break
  }
}

return { item: A.item, base: laneBase, results }
