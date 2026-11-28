export const meta = {
  name: 'handoff-task-lane',
  description: 'Run plan tasks serially on one branch: one TDD implementer per task from a task brief, then one verify pass over the lane for the tasks that ask for it',
  phases: [
    { title: 'Implement', detail: 'one implementer per task, brief-only context, crate-scoped tests' },
    { title: 'Verify', detail: 'one read-only verifier after the last task, over the lane, for the tasks marked verify' },
    { title: 'Repair', detail: 'one repair of medium/high findings' },
  ],
}

// Run with Workflow({ scriptPath: '.claude/skills/handoff-run/scripts/task-lane.js', args }).
// args: {
//   item:   'MOD-150 M1'            commit-subject tag
//   dir:    '/abs/checkout'         the checkout this lane owns (primary or a worktree)
//   branch: 'hr/MOD-150'
//   env:    'hr sandbox: ...'       one or two lines of environment facts (database, sandbox, no push)
//   notes:  '...'                   repo gotchas that apply to this item (from memory), a few lines
//   models: { implementer: 'sonnet', verifier: null }   optional; a missing or null stage inherits the session model
//   base:   '<hash>'                optional: the lane's base commit (else the first implementer's base=)
//   tasks: [{
//     key:    'T1', title: '...',
//     brief:  '.claude/plans/<name>.briefs/T1.md'   the ONLY planning text the agents read
//     files:  'crates/x/src/a.rs, ...'              files the task owns
//     test:   'cargo test -p htui-store --all-features --no-fail-fast -- --test-threads=1'
//     verify: false | 'foundation' | 'fix-round'    default false. Tasks marked share ONE verifier, run after every
//                                                   task of the lane is implemented, over the lane's whole range
//     attack: '...'                                 optional: what the verifier should try to break
//     skipImpl: 'reason'                            optional: work already committed, go to verify
//     resume: true                                  optional: a previous implementer was cut off
//   }]
// }
// The full gate is NOT run here at all: the main thread runs targeted checks once per lane, and the full gate is the
// maintainer's on the merged tree.
const A = args
const M = A.models || {}
// Spread into agent() options: no `model` key at all when the stage inherits.
const on = stage => (M[stage] && M[stage] !== 'inherit' ? { model: M[stage] } : {})

// pack: implementers and repairs start from brief-pack.py (the brief plus the source it names); a verifier reads the
// brief alone, its code is the diff.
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

const FINDINGS = {
  type: 'object',
  properties: {
    findings: {
      type: 'array',
      items: {
        type: 'object',
        properties: {
          severity: { type: 'string', enum: ['high', 'medium', 'low'] },
          file: { type: 'string' },
          line: { type: 'number' },
          claim: { type: 'string' },
          evidence: { type: 'string' },
          fix: { type: 'string' },
        },
        required: ['severity', 'file', 'claim', 'evidence'],
      },
    },
    verdict: { type: 'string' },
  },
  required: ['findings', 'verdict'],
}

const verify = (ts, range, round) => {
  const lane = { key: ts.map(t => t.key).join('+'), title: 'the verify pass over ' + ts.map(t => t.key).join(', '),
    briefs: ts.map(t => t.brief), files: ts.map(t => t.files).join(', ') }
  const attack = ts.map(t => t.attack ? t.key + ': ' + t.attack : '').filter(Boolean).join(' ')
  return agent(
    `${common(lane, false)}
You are the VERIFIER for ${lane.key}. Every task of the lane is implemented; you are its one verify pass. STRICTLY no
edits, no commits, no file writes inside the repo (scratch only under /tmp). Review exactly this range and nothing else:
\`git -C ${A.dir} diff ${range}\` (write it to a /tmp file once and read that; do not re-run the diff).
Check two things, per task. Conformance: does the change do what each brief requires, are the tests asserting the
behaviour they are named for, was anything changed that no brief asked for? Breakage: try to break it. ${attack}
${ts.some(t => t.verify === 'fix-round') ? 'This is a fix round: look hardest for behaviour the fix regressed next to the lines it touched.' : ''}
Run only the tests that cover the touched code. Report a defect only with evidence (file:line, a failing command, a
quoted brief line); default to no finding when uncertain. Style, naming and wording points are not findings.`,
    { label: `verify:${lane.key}:r${round}`, phase: 'Verify', schema: FINDINGS, ...on('verifier') },
  )
}

const baseOf = rep => (rep && rep.deviations.find(d => d.startsWith('base=')) || '').slice(5)

// Implement every task first; verification is batched into one pass after the last task (below).
const results = []
let laneBase = A.base || ''

for (const t of A.tasks) {
  phase('Implement')
  const impl = t.skipImpl
    ? { commits: [], checks_passed: true, summary: 'implement skipped: ' + t.skipImpl, deviations: [] }
    : await agent(
      `${common(t)}
You are the IMPLEMENTER for ${t.key}. Implement the brief test-first: write the tests, watch them fail, then implement.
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

// One verify pass over the lane's whole range, covering every implemented task marked verify.
const done = new Set(results.filter(r => r.impl).map(r => r.key))
const toVerify = A.tasks.filter(t => t.verify && done.has(t.key))
const verdict = { verify: 'not requested', remaining: [], low: [] }
if (toVerify.length) {
  if (!laneBase) {
    log('no lane base commit known; verifier skipped, main thread reviews the lane diff')
    verdict.verify = 'skipped: no base'
  } else {
    const v1 = await verify(toVerify, `${laneBase}..HEAD`, 1)
    if (!v1) {
      log('lane verifier died; result is UNVERIFIED')
      verdict.verify = 'UNVERIFIED: verifier died'
    } else {
      const act = v1.findings.filter(f => f.severity !== 'low')
      verdict.low = v1.findings.filter(f => f.severity === 'low')
      verdict.verify = v1.verdict
      if (act.length) {
        phase('Repair')
        const owner = { key: toVerify.map(t => t.key).join('+'), title: 'repair of the verify pass',
          brief: toVerify.map(t => t.brief).join(' '), files: toVerify.map(t => t.files).join(', ') }
        const rep = await agent(
          `${common({ ...owner, briefs: toVerify.map(t => t.brief) }, false)}
You are the REPAIR agent for ${owner.key}. For EACH finding below: first confirm it against the code (verifiers can be
wrong); fix only what you confirm, test-first where a test can pin it; list what you reject, with the reason, in
"rejected_findings". Before you start, note the current commit and return it as the first entry of "deviations" in the
form "base=<hash>".
FINDINGS:
${JSON.stringify(act, null, 2)}
${toVerify.map(t => git(t)).join('\n')}`,
          { label: `repair:${owner.key}`, phase: 'Repair', schema: REPORT, ...on('implementer') },
        )
        verdict.repair = rep
        const repBase = baseOf(rep)
        // One re-check, of the repair's own diff only, and only when a high finding was repaired.
        if (rep && rep.commits.length && repBase && act.some(f => f.severity === 'high')) {
          const v2 = await verify(toVerify.map(t => ({ ...t, verify: 'fix-round' })), `${repBase}..HEAD`, 2)
          verdict.remaining = v2 ? v2.findings.filter(f => f.severity !== 'low') : []
          if (!v2) verdict.verify = 'UNVERIFIED: re-check died'
        } else if (!rep) {
          verdict.remaining = act
        }
      }
    }
  }
  if (verdict.remaining.length) log(`${verdict.remaining.length} finding(s) remain; main thread decides`)
}

return { item: A.item, results, ...verdict }
