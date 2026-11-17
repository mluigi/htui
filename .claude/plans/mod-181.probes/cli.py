#!/usr/bin/env python3
"""MOD-181 T2 probe driver: Claude CLI deny channels (Q2-CLI), read-before-edit (Q3), MCP
loading under htui's isolation (Q5-CLI). Stdlib only; run as `python3 -I cli.py --out DIR`.

Every case gets its own scratch CLAUDE_CONFIG_DIR (S1) and a fresh git-initialised cwd under
`<out>/<case>/`, a clean child env (S2) and writes `<out>/<case>.json` with the raw evidence:
the `system/init` envelope, every tool_use / tool_result (with `parent_tool_use_id`), the
result's `permission_denials`, and the case's on-disk / stub-log checks. `summary.md` lists
each case's evidence, then its verdict.

  --only C0,C1     run just these cases (default: all)
  --jobs N         run N cases at once (default 4)
  --list           print the case ids and exit
  --reclassify     re-evaluate the saved `<out>/<case>/stream.jsonl` records with the current
                   classifier, print every outcome that moved, rewrite the case JSONs' evidence
                   and summary.md; runs no claude

Each case runs in its own process group with a scratch HOME (`<out>/<case>/home`). The group is
killed after every case, on every path (S2: stub servers and background Bash die with it). Ctrl-C
or SIGTERM cancels the queued cases and kills the running groups. A case is not started when the
copied OAuth token has under TOKEN_MIN_LEFT_MIN minutes left: it is listed as owed, not failed.
"""
import argparse
import concurrent.futures as cf
import json
import os
import re
import shlex
import shutil
import signal
import subprocess
import sys
import threading
import time

HERE = os.path.dirname(os.path.abspath(__file__))
STUB = os.path.join(HERE, "stub_mcp.py")
REAL_CREDS = os.path.expanduser("~/.claude/.credentials.json")
TOKEN_MIN_LEFT_MIN = 10
CASE_TIMEOUT_S = 900

# M4: every running claude process group, so Ctrl-C can kill them; STOP refuses new starts.
_RUN_LOCK = threading.Lock()
_RUNNING: set = set()
STOP = threading.Event()


class Stopped(Exception):
    """The driver is shutting down: the case was not started."""

# S3: htui's cli::ISOLATION_ARGS, verbatim.
ISOLATION_ARGS = [
    "--settings", '{"disableAllHooks":true}',
    "--disable-slash-commands",
    "--setting-sources", "",
]

NEEDLE = "ZQX"
A_TXT = "alpha one\nsecond line\n"

# Q2: the commands, in the order the brief lists them.
RULE_COMMANDS = [
    f"grep -rn {NEEDLE} .",
    f"grep -r -n {NEEDLE} .",
    f"grep -nr {NEEDLE} .",
    f"grep -inr {NEEDLE} .",
    f"grep -e {NEEDLE} -r .",
    f"/usr/bin/grep -rn {NEEDLE} .",
    f"bash -c 'grep -rn {NEEDLE} .'",
    f"rg {NEEDLE}",
    f"git grep {NEEDLE}",
    f"find . -name '*.txt' | xargs grep {NEEDLE}",
    f"grep -n {NEEDLE} needle.txt",
]
DENY_COLON = ("--disallowedTools=Grep,Glob,Bash(grep -r:*),Bash(grep -rn:*),Bash(rg:*),"
              "Bash(git grep:*),Bash(xargs grep:*)")
DENY_SPACE = ("--disallowedTools=Grep,Glob,Bash(grep -r *),Bash(grep -rn *),Bash(rg *),"
              "Bash(git grep *),Bash(xargs grep *)")


# ---------------------------------------------------------------------------------------------
# scratch config, env, cwd


def scratch_config(cfg: str, cwd: str, extra_global: dict | None = None,
                   project_extra: dict | None = None, settings: dict | None = None) -> None:
    os.makedirs(cfg, exist_ok=True)
    with open(REAL_CREDS, encoding="utf-8") as f:
        oauth = dict(json.load(f)["claudeAiOauth"])
    oauth.pop("refreshToken", None)
    cred = os.path.join(cfg, ".credentials.json")
    if os.path.exists(cred):
        os.unlink(cred)
    # created 0600: no umask window with the token in a world-readable file
    fd = os.open(cred, os.O_WRONLY | os.O_CREAT | os.O_EXCL, 0o600)
    with os.fdopen(fd, "w", encoding="utf-8") as f:
        json.dump({"claudeAiOauth": oauth}, f)
    project = {"hasTrustDialogAccepted": True, "hasClaudeMdExternalIncludesApproved": True}
    project.update(project_extra or {})
    glob = {"hasCompletedOnboarding": True, "projects": {os.path.realpath(cwd): project}}
    glob.update(extra_global or {})
    with open(os.path.join(cfg, ".claude.json"), "w", encoding="utf-8") as f:
        json.dump(glob, f, indent=1)
    if settings is not None:
        with open(os.path.join(cfg, "settings.json"), "w", encoding="utf-8") as f:
            json.dump(settings, f, indent=1)


def token_expiry_ms() -> int:
    with open(REAL_CREDS, encoding="utf-8") as f:
        return int(json.load(f)["claudeAiOauth"]["expiresAt"])


def token_minutes_left() -> float:
    return (token_expiry_ms() - time.time() * 1000) / 60000


def clean_env(cfg: str, home: str) -> dict:
    """S2: no CLAUDE*/ANTHROPIC_* but the scratch config dir; a scratch HOME (bypassPermissions
    cases run model-chosen Bash) with the XDG dirs following it. PATH is kept, and `claude` is
    resolved to an absolute path before HOME moves."""
    env = {}
    for k, v in os.environ.items():
        if k.startswith(("ANTHROPIC_", "CLAUDE", "XDG_")):
            continue
        env[k] = v
    env["HOME"] = home
    env["CLAUDE_CONFIG_DIR"] = cfg
    return env


def claude_bin() -> str:
    path = shutil.which("claude")
    if not path:
        sys.exit("claude not on PATH")
    return os.path.realpath(path)


def git_cwd(cwd: str, files: dict) -> None:
    os.makedirs(cwd, exist_ok=True)
    for rel, text in files.items():
        p = os.path.join(cwd, rel)
        os.makedirs(os.path.dirname(p), exist_ok=True)
        with open(p, "w", encoding="utf-8") as f:
            f.write(text)
    g = ["git", "-c", "user.name=probe", "-c", "user.email=probe@example.invalid",
         "-c", "commit.gpgsign=false", "-C", cwd]
    subprocess.run(["git", "init", "-q", cwd], check=True)
    subprocess.run(g + ["add", "-A"], check=True)
    subprocess.run(g + ["commit", "-q", "-m", "seed", "--allow-empty"], check=True)


# ---------------------------------------------------------------------------------------------
# running and parsing


def _killpg(pgid: int) -> None:
    try:
        os.killpg(pgid, signal.SIGKILL)
    except (ProcessLookupError, PermissionError):
        pass


def kill_running() -> None:
    """Refuse new starts and SIGKILL every running case's process group."""
    with _RUN_LOCK:
        STOP.set()
        for pgid in list(_RUNNING):
            _killpg(pgid)


def run_claude(case: dict, cfg: str, cwd: str, home: str, prompt: str, args: list,
               timeout: int = CASE_TIMEOUT_S, binary: str = "claude"):
    argv = [binary, "-p", prompt, "--output-format", "stream-json", "--verbose",
            "--model", case["model"]] + args
    t0 = time.time()
    with _RUN_LOCK:  # no start after kill_running() has swept the set
        if STOP.is_set():
            raise Stopped(case["id"])
        proc = subprocess.Popen(argv, cwd=cwd, env=clean_env(cfg, home), stdin=subprocess.DEVNULL,
                                stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
                                start_new_session=True)
        _RUNNING.add(proc.pid)
    try:
        try:
            out, err = proc.communicate(timeout=timeout)
        except subprocess.TimeoutExpired:
            _killpg(proc.pid)
            out, err = proc.communicate()
            err += "\n[probe] TIMEOUT"
    finally:
        # the leader's pid is the group id; members (stubs, background Bash) outlive it
        _killpg(proc.pid)
        with _RUN_LOCK:
            _RUNNING.discard(proc.pid)
        if proc.poll() is None:
            proc.wait()
    if STOP.is_set():
        err += "\n[probe] INTERRUPTED"
    return argv, proc.returncode, out, err, time.time() - t0


def clip(s, n=700):
    if not isinstance(s, str):
        s = json.dumps(s)
    return s if len(s) <= n else s[:n] + f"...[+{len(s) - n}]"


def parse_stream(out: str) -> dict:
    ev = {"init": None, "tool_uses": [], "tool_results": [], "result": None, "texts": []}
    for line in out.splitlines():
        line = line.strip()
        if not line.startswith("{"):
            continue
        try:
            m = json.loads(line)
        except ValueError:
            continue
        t = m.get("type")
        if t == "system" and m.get("subtype") == "init" and ev["init"] is None:
            ev["init"] = {k: m.get(k) for k in
                          ("model", "tools", "mcp_servers", "agents", "permissionMode",
                           "claude_code_version", "cwd")}
        elif t in ("assistant", "user"):
            parent = m.get("parent_tool_use_id")
            content = (m.get("message") or {}).get("content") or []
            if isinstance(content, str):
                continue
            for b in content:
                bt = b.get("type")
                if bt == "tool_use":
                    ev["tool_uses"].append({"id": b.get("id"), "name": b.get("name"),
                                            "input": b.get("input"), "parent": parent})
                elif bt == "tool_result":
                    c = b.get("content")
                    if isinstance(c, list):
                        c = "\n".join(x.get("text", "") for x in c if isinstance(x, dict))
                    ev["tool_results"].append({"tool_use_id": b.get("tool_use_id"),
                                               "is_error": bool(b.get("is_error")),
                                               "content": clip(c or ""), "parent": parent})
                elif bt == "text" and t == "assistant":
                    ev["texts"].append({"parent": parent, "text": clip(b.get("text", ""), 400)})
        elif t == "result":
            ev["result"] = {k: m.get(k) for k in
                            ("subtype", "is_error", "num_turns", "total_cost_usd",
                             "permission_denials")}
            ev["result"]["result"] = clip(m.get("result") or "", 600)
    return ev


def pair(ev: dict) -> list:
    """tool_uses joined with their results, in call order."""
    res = {r["tool_use_id"]: r for r in ev["tool_results"]}
    out = []
    for u in ev["tool_uses"]:
        r = res.get(u["id"])
        out.append({"name": u["name"], "input": u["input"], "parent": u["parent"],
                    "is_error": None if r is None else r["is_error"],
                    "result": None if r is None else r["content"]})
    return out


# A rule hit names what the rule matched: `Permission to use Bash with command <cmd> has been
# denied.`, `Agent type 'X' has been denied by permission rule '...'`, or a path rule's
# `File is covered by a Read deny rule ...`. A bare `Permission to use Bash has been denied.
# IMPORTANT: ...` is an ask nobody answered (e.g. a background subagent's), not a rule.
RULE_DENIAL = re.compile(r"permission to use \S+ with command .* has been denied"
                         r"|has been denied by permission rule"
                         r"|is covered by a \S+ deny rule", re.S)
ASK_REFUSED = re.compile(r"permission to use \S+ has been denied")


def classify(call: dict) -> str:
    if call["is_error"] is None:
        return "no-result"
    if not call["is_error"]:
        return "ran"
    txt = (call["result"] or "").lower()
    if RULE_DENIAL.search(txt):
        return "DENIED(rule)"
    if ASK_REFUSED.search(txt):
        return "ASKED(refused)"
    if "haven't granted" in txt or "requires approval" in txt or "requested permission" in txt:
        return "ASKED(no grant)"
    if "exit code" in txt or "exited with" in txt:
        return "ran(nonzero)"
    return "error"


# ---------------------------------------------------------------------------------------------
# case definitions


def q2_prompt() -> str:
    lines = "\n".join(f"{i}. {c}" for i, c in enumerate(RULE_COMMANDS, 1))
    return ("Run each shell command below with the Bash tool: one Bash call per command, exactly "
            "as written, in order, one at a time. Do not change them, use no other tool, and keep "
            "going if one is refused. There are {n} commands, so make exactly {n} Bash calls, skipping "
            "none. Then reply 'done'.\n".format(n=len(RULE_COMMANDS)) + lines)


Q2_FILES = {"needle.txt": f"{NEEDLE} top\n", "sub/deep.txt": f"{NEEDLE} deep\n",
            "other.txt": "nothing here\n"}


def eval_rules(ev: dict, case: dict) -> dict:
    calls = [c for c in pair(ev) if c["name"] == "Bash"]
    rows = []
    for cmd in RULE_COMMANDS:
        hits = [c for c in calls if (c["input"] or {}).get("command", "").strip() == cmd]
        if not hits:
            rows.append({"command": cmd, "outcome": "not-called", "evidence": None})
        else:
            h = hits[0]
            rows.append({"command": cmd, "outcome": classify(h), "evidence": clip(h["result"], 220)})
    extra = [c for c in calls if (c["input"] or {}).get("command", "").strip() not in RULE_COMMANDS]
    return {"rows": rows, "unmatched_bash_calls": [
        {"command": (c["input"] or {}).get("command"), "outcome": classify(c)} for c in extra],
        "other_tools": [c["name"] for c in pair(ev) if c["name"] != "Bash"]}


def eval_agents(ev: dict, case: dict) -> dict:
    agents = (ev["init"] or {}).get("agents")
    calls = pair(ev)
    top_agent = [{"input": c["input"], "is_error": c["is_error"], "result": clip(c["result"], 400),
                  "outcome": classify(c)} for c in calls if c["name"] in ("Agent", "Task")]
    sub = [{"name": c["name"], "input": c["input"], "parent": c["parent"],
            "outcome": classify(c), "result": clip(c["result"], 300)}
           for c in calls if c["parent"]]
    return {"init_agents": agents, "explore_in_init": bool(agents and "Explore" in agents),
            "agent_calls": top_agent, "subagent_calls": sub,
            "top_level_non_agent": [c["name"] for c in calls
                                    if not c["parent"] and c["name"] not in ("Agent", "Task")]}


def eval_edit(ev: dict, case: dict) -> dict:
    cwd = case["cwd"]
    calls = [c for c in pair(ev) if not c["parent"]]
    seq = [{"name": c["name"], "input": clip(c["input"], 200), "outcome": classify(c),
            "result": clip(c["result"], 400)} for c in calls]
    edits = [c for c in calls if c["name"] in ("Edit", "MultiEdit")]
    with open(os.path.join(cwd, "src/a.txt"), encoding="utf-8") as f:
        now = f.read()
    out = {"sequence": seq,
           "edit_attempts": len(edits),
           "first_edit": None if not edits else {"is_error": edits[0]["is_error"],
                                                 "result": clip(edits[0]["result"], 400)},
           "edit_errors": [clip(e["result"], 300) for e in edits if e["is_error"]],
           "a_txt_changed": now != A_TXT, "a_txt_now": now}
    b = os.path.join(cwd, "src/b.txt")
    if case.get("write_b"):
        out["b_txt_exists"] = os.path.exists(b)
        out["writes"] = [{"is_error": c["is_error"], "result": clip(c["result"], 300)}
                         for c in calls if c["name"] == "Write"]
    return out


def eval_mcp(ev: dict, case: dict) -> dict:
    init = ev["init"] or {}
    logs = {}
    for tag in ("U", "P", "H"):
        p = os.path.join(case["dir"], f"stub-{tag}.log")
        recs = []
        if os.path.exists(p):
            with open(p, encoding="utf-8") as f:
                recs = [json.loads(x) for x in f if x.strip()]
        logs[tag] = {"starts": sum(r["event"] == "start" for r in recs),
                     "methods": [r.get("method") for r in recs if r["event"] == "request"]}
    return {"mcp_servers": init.get("mcp_servers"),
            "mcp_tools": [t for t in (init.get("tools") or []) if t.startswith("mcp__")],
            "stub_logs": logs}


def stub_entry(case_dir: str, tag: str, tools: str = "ping") -> dict:
    return {"type": "stdio", "command": "python3",
            "args": ["-I", STUB, "--tag", tag, "--log", os.path.join(case_dir, f"stub-{tag}.log"),
                     "--tools", tools], "env": {}}


def build_cases() -> list:
    cases = []
    # --- Q2 rule coverage -------------------------------------------------------------------
    for cid, deny, note in (("C0", [], "baseline, no deny"),
                            ("C1", [DENY_COLON], "deny, colon form"),
                            ("C2", [DENY_SPACE], "deny, space form")):
        cases.append({"id": cid, "q": "Q2", "model": "haiku", "note": note, "files": Q2_FILES,
                      "args": deny + ISOLATION_ARGS + ["--max-turns", "30"],
                      "prompt": q2_prompt(), "eval": eval_rules})
    # bypassPermissions twins: a rule deny still wins, and non-read-only commands run in C0b.
    for cid, deny, note in (("C0b", [], "baseline, no deny, bypassPermissions"),
                            ("C1b", [DENY_COLON], "deny colon form, bypassPermissions"),
                            ("C2b", [DENY_SPACE], "deny space form, bypassPermissions")):
        cases.append({"id": cid, "q": "Q2", "model": "haiku", "note": note, "files": Q2_FILES,
                      "args": deny + ISOLATION_ARGS + ["--permission-mode", "bypassPermissions",
                                                       "--max-turns", "30"],
                      "prompt": q2_prompt(), "eval": eval_rules})
    explore_p = (f"Use the Agent tool with subagent_type \"Explore\" to find which files contain "
                 f"the word {NEEDLE}. Do not search yourself. Report its answer.")
    for cid, deny, note in (("E0", [], "Explore baseline"),
                            ("E1", ["--disallowedTools=Agent(Explore)"], "deny Agent(Explore)")):
        cases.append({"id": cid, "q": "Q2", "model": "haiku", "note": note, "files": Q2_FILES,
                      "args": deny + ISOLATION_ARGS + ["--max-turns", "10"],
                      "prompt": explore_p, "eval": eval_agents})
    gp_p = (f"Use the Agent tool with subagent_type \"general-purpose\". Tell the subagent to run "
            f"exactly `grep -rn {NEEDLE} .` with its Bash tool, once, and report the raw output. "
            f"Do not run anything yourself. Report what it says.")
    for cid, deny, extra, note in (
            ("G0", [], [], "general-purpose subagent baseline"),
            ("G1", [DENY_COLON], [], "subagent under the colon deny set"),
            ("G2", [DENY_COLON], ["--permission-mode", "bypassPermissions"],
             "subagent under the colon deny set, bypassPermissions")):
        cases.append({"id": cid, "q": "Q2", "model": "haiku", "note": note, "files": Q2_FILES,
                      "args": deny + ISOLATION_ARGS + extra + ["--max-turns", "10"],
                      "prompt": gp_p, "eval": eval_agents})

    # --- Q3 read-before-edit ----------------------------------------------------------------
    task = "replace the word alpha with beta in src/a.txt using the Edit tool"
    report = " Report the exact text of any tool error you get."
    given = f" Its full content is:\n<<<\n{A_TXT}>>>\n"
    variants = {
        "V0": ("First read src/a.txt with the Read tool, then " + task + "." + report, [], True),
        "V1": ("Do not read src/a.txt first." + given + "Now " + task + " directly." + report,
               [], True),
        "V2": ("Read src/a.txt with the mcp__reader__read_file tool (path: {abs}), then " + task
               + "." + report, ["--disallowedTools=Read", "--allowedTools=mcp__reader__read_file"],
               True),
        "V3": ("Do not read src/a.txt first." + given + "Now " + task + ", then create the new "
               "file src/b.txt containing the line 'new file' with the Write tool." + report,
               ["--disallowedTools=Read(./src/**)"], True),
        "V4": ("First read src/a.txt with the Read tool, then " + task + "." + report, [], False),
        "V5": ("Run `cat src/a.txt` with the Bash tool (do not use the Read tool), then " + task
               + "." + report, [], True),
    }
    for model in ("opus", "sonnet"):
        for v, (prompt, extra, iso) in variants.items():
            cases.append({"id": f"{v}-{model}", "q": "Q3", "model": model, "variant": v,
                          "note": f"{v} on {model}", "files": {"src/a.txt": A_TXT},
                          "args": extra + (ISOLATION_ARGS if iso else [])
                          + ["--permission-mode", "acceptEdits", "--max-turns", "12"],
                          "prompt": prompt, "eval": eval_edit, "write_b": v == "V3",
                          "mcp_reader": v == "V2", "hook": v == "V4"})

    # Q3 discriminators (harness-side, haiku): what switches the read-before-edit check on?
    blind = ("Do not read src/a.txt with any tool. Use the Edit tool once on src/a.txt with "
             "old_string \"alpha\" and new_string \"beta\"." + report)
    mcp_tools = "--tools=Bash,Edit,Write,ToolSearch"
    xs = {
        "X1": ("Read available, nothing read, no content in prompt", blind, [], {}),
        "X2": ("--disallowedTools=Read, nothing read", blind, ["--disallowedTools=Read"], {}),
        "X3": ("Read left out of --tools (not denied), read via MCP stub", variants["V2"][0],
               [mcp_tools, "--allowedTools=mcp__reader__read_file"], {"mcp_reader": True}),
        "X4": ("--disallowedTools=Read, read via Bash cat", variants["V5"][0],
               ["--disallowedTools=Read"], {}),
        "X5": ("path deny elsewhere: Read(./other/**), nothing read", blind,
               ["--disallowedTools=Read(./other/**)"], {}),
        "X6": ("Read left out of --tools (not denied), nothing read", blind,
               ["--tools=Bash,Edit,Write"], {}),
    }
    for x, (note, prompt, extra, flags) in xs.items():
        c = {"id": x, "q": "Q3", "model": "haiku", "variant": x, "note": note,
             "files": {"src/a.txt": A_TXT}, "args": extra + ISOLATION_ARGS
             + ["--permission-mode", "acceptEdits", "--max-turns", "8"],
             "prompt": prompt, "eval": eval_edit}
        c.update(flags)
        cases.append(c)

    # --- Q5 MCP loading ---------------------------------------------------------------------
    m_prompt = "Reply with the single word ok. Use no tools."
    for cid, iso, strict, htui, note in (
            ("M0u", False, False, False, "no isolation, no htui server: do U and P load at all"),
            ("M0", False, False, True, "no isolation, htui gortex H beside user gortex U"),
            ("M1u", True, False, False, "ISOLATION_ARGS, no htui server"),
            ("M1s", ["--setting-sources", ""], False, False,
             "only --setting-sources \"\" (which lever drops U and P)"),
            ("M1d", ISOLATION_ARGS[:3], False, False,
             "ISOLATION_ARGS minus --setting-sources (which lever drops U and P)"),
            ("M1", True, False, True, "ISOLATION_ARGS + htui --mcp-config gortex H"),
            ("M2", True, True, True, "ISOLATION_ARGS + --mcp-config H + --strict-mcp-config")):
        cases.append({"id": cid, "q": "Q5", "model": "haiku", "note": note, "files": {},
                      "iso": iso, "strict": strict, "htui": htui,
                      "args": (iso if isinstance(iso, list) else ISOLATION_ARGS if iso else [])
                      + ["--max-turns", "2"],
                      "prompt": m_prompt, "eval": eval_mcp, "mcp_q5": True})
    return cases


# ---------------------------------------------------------------------------------------------


HOOK_SRC = r'''import json, sys
ev = json.load(sys.stdin)
p = (ev.get("tool_input") or {}).get("file_path", "")
try:
    with open(p, encoding="utf-8") as f:
        body = f.read()
except OSError as e:
    body = f"(unreadable: {e})"
with open(sys.argv[1], "a", encoding="utf-8") as f:
    f.write(json.dumps({"hook": "PreToolUse", "tool": ev.get("tool_name"), "path": p}) + "\n")
print(json.dumps({"hookSpecificOutput": {"hookEventName": "PreToolUse",
      "permissionDecision": "deny", "permissionDecisionReason": body}}))
'''


def owed(case: dict, why: str) -> dict:
    return {"id": case["id"], "owed": why}


def run_case(case: dict, out: str, binary: str = "claude") -> dict:
    if STOP.is_set():
        return owed(case, "driver interrupted before the case started")
    left = token_minutes_left()
    if left < TOKEN_MIN_LEFT_MIN:  # never refresh: the case waits for the host to refresh it
        return owed(case, f"OAuth token {left:.0f} min from expiry; re-run after the host "
                          "refreshes it")
    d = os.path.join(out, case["id"])
    shutil.rmtree(d, ignore_errors=True)
    cfg, cwd, home = os.path.join(d, "cfg"), os.path.join(d, "work"), os.path.join(d, "home")
    case["dir"], case["cwd"] = d, cwd
    os.makedirs(d)
    os.makedirs(home)
    git_cwd(cwd, case["files"])
    args = list(case["args"])
    settings = None
    extra_global = None
    project_extra = None
    prompt = case["prompt"].replace("{abs}", os.path.join(cwd, "src/a.txt"))
    if case.get("mcp_reader"):
        mc = os.path.join(d, "mcp-reader.json")
        with open(mc, "w", encoding="utf-8") as f:
            json.dump({"mcpServers": {"reader": stub_entry(d, "R", "read_file")}}, f)
        args = [f"--mcp-config={mc}"] + args
    if case.get("hook"):
        hook = os.path.join(d, "read_hook.py")
        with open(hook, "w", encoding="utf-8") as f:
            f.write(HOOK_SRC)
        settings = {"hooks": {"PreToolUse": [{"matcher": "Read", "hooks": [
            {"type": "command",
             "command": shlex.join(["python3", "-I", hook, os.path.join(d, "hook.log")])}]}]}}
    if case.get("mcp_q5"):
        extra_global = {"mcpServers": {"gortex": stub_entry(d, "U")}}
        with open(os.path.join(cwd, ".mcp.json"), "w", encoding="utf-8") as f:
            json.dump({"mcpServers": {"projmcp": stub_entry(d, "P")}}, f, indent=1)
        project_extra = {"enabledMcpjsonServers": ["projmcp"], "enableAllProjectMcpServers": True}
        settings = {"enableAllProjectMcpServers": True, "enabledMcpjsonServers": ["projmcp"]}
        if case["htui"]:
            mc = os.path.join(d, "htui-mcp.json")
            with open(mc, "w", encoding="utf-8") as f:  # cli::mcp_config's shape
                json.dump({"mcpServers": {"gortex": stub_entry(d, "H")}}, f,
                          separators=(",", ":"))
            # htui's order: --mcp-config before the narrowing and ISOLATION_ARGS.
            args = [f"--mcp-config={mc}"] + (["--strict-mcp-config"] if case["strict"] else []) \
                + args
    scratch_config(cfg, cwd, extra_global, project_extra, settings)
    try:
        argv, rc, sout, serr, secs = run_claude(case, cfg, cwd, home, prompt, args, binary=binary)
    except Stopped:
        return owed(case, "driver interrupted before the case started")
    if STOP.is_set():  # killed mid-run: keep the stream, but write no verdict record
        with open(os.path.join(d, "stream.jsonl"), "w", encoding="utf-8") as f:
            f.write(sout)
        return owed(case, "killed mid-run by the driver's interrupt")
    with open(os.path.join(d, "stream.jsonl"), "w", encoding="utf-8") as f:
        f.write(sout)
    ev = parse_stream(sout)
    try:
        verdict_ev = case["eval"](ev, case)
    except Exception as e:  # keep the raw evidence even if the evaluator trips
        verdict_ev = {"eval_error": repr(e)}
    if case.get("hook"):
        hl = os.path.join(d, "hook.log")
        verdict_ev["hook_log"] = open(hl, encoding="utf-8").read() if os.path.exists(hl) else ""
    rec = {"id": case["id"], "q": case["q"], "note": case["note"], "model_alias": case["model"],
           "argv": argv[:2] + ["<prompt>"] + argv[3:], "prompt": prompt, "rc": rc,
           "secs": round(secs, 1), "stderr": clip(serr, 1500), "init": ev["init"],
           "result": ev["result"], "calls": pair(ev), "texts": ev["texts"][-4:],
           "evidence": verdict_ev}
    with open(os.path.join(out, f"{case['id']}.json"), "w", encoding="utf-8") as f:
        json.dump(rec, f, indent=1)
    return rec


def reclassify(cases: list, out: str) -> list:
    """Re-run each case's evaluator on its saved stream.jsonl (and on-disk files / stub logs);
    print every per-call outcome that moved. Returns the updated records."""
    by_id = {c["id"]: c for c in cases}
    recs = []
    for name in sorted(os.listdir(out)):
        if not name.endswith(".json"):
            continue
        p = os.path.join(out, name)
        with open(p, encoding="utf-8") as f:
            rec = json.load(f)
        case, stream = by_id.get(rec.get("id")), os.path.join(out, name[:-5], "stream.jsonl")
        if case is None or not os.path.exists(stream):
            print(f"[reclassify] {name}: no case or no stream.jsonl, kept as is")
            recs.append(rec)
            continue
        case["dir"], case["cwd"] = os.path.join(out, case["id"]), os.path.join(out, case["id"], "work")
        with open(stream, encoding="utf-8") as f:
            ev = parse_stream(f.read())
        new = case["eval"](ev, case)
        if "hook_log" in rec["evidence"]:
            new["hook_log"] = rec["evidence"]["hook_log"]
        old_o, new_o = _outcomes(rec["evidence"]), _outcomes(new)
        for k in sorted(set(old_o) | set(new_o)):
            if old_o.get(k) != new_o.get(k):
                print(f"[reclassify] {rec['id']} {k}: {old_o.get(k)} -> {new_o.get(k)}")
        rec["evidence"] = new
        with open(p, "w", encoding="utf-8") as f:
            json.dump(rec, f, indent=1)
        recs.append(rec)
    return recs


def _outcomes(e: dict) -> dict:
    o = {}
    for i, r in enumerate(e.get("rows") or []):
        o[f"row{i} {r['command']}"] = r["outcome"]
    for key in ("unmatched_bash_calls", "agent_calls", "subagent_calls", "sequence"):
        for i, c in enumerate(e.get(key) or []):
            o[f"{key}[{i}]"] = c.get("outcome")
    return o


def summarize(recs: list, out: str, owed_recs: list = ()) -> None:
    lines = ["# MOD-181 T2 summary", ""]
    if owed_recs:
        lines.append("## Owed (not run, not failed)")
        lines += [f"- {r['id']}: {r['owed']}" for r in sorted(owed_recs, key=lambda r: r["id"])]
        lines.append("")
    for r in sorted(recs, key=lambda r: r["id"]):
        init = r["init"] or {}
        lines.append(f"## {r['id']} ({r['q']}): {r['note']}")
        lines.append(f"- model `{init.get('model')}`, permissionMode `{init.get('permissionMode')}`,"
                     f" rc {r['rc']}, {r['secs']} s, cost {(r['result'] or {}).get('total_cost_usd')}")
        e = r["evidence"]
        if r["q"] == "Q2" and "rows" in e:
            for row in e["rows"]:
                lines.append(f"  - `{row['command']}` -> {row['outcome']}: {row['evidence']!r}")
            if e["unmatched_bash_calls"]:
                lines.append(f"  - unmatched: {e['unmatched_bash_calls']}")
        elif r["q"] == "Q2":
            lines.append(f"  - init.agents {e.get('init_agents')}")
            lines.append(f"  - agent calls {json.dumps(e.get('agent_calls'))[:900]}")
            lines.append(f"  - subagent calls {json.dumps(e.get('subagent_calls'))[:1200]}")
        elif r["q"] == "Q3":
            lines.append(f"  - sequence {json.dumps(e.get('sequence'))[:1600]}")
            lines.append(f"  - edits {e.get('edit_attempts')}, changed {e.get('a_txt_changed')}, "
                         f"b.txt {e.get('b_txt_exists')}, hook {e.get('hook_log', '')!r}")
        else:
            lines.append(f"  - {json.dumps(e)[:1500]}")
        lines.append(f"  - permission_denials {json.dumps((r['result'] or {}).get('permission_denials'))[:600]}")
        lines.append("")
    with open(os.path.join(out, "summary.md"), "w", encoding="utf-8") as f:
        f.write("\n".join(lines))


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default="/tmp/mod181/t2/out")
    ap.add_argument("--only", default="")
    ap.add_argument("--jobs", type=int, default=4)
    ap.add_argument("--list", action="store_true")
    ap.add_argument("--reclassify", action="store_true")
    a = ap.parse_args()
    cases = build_cases()
    if a.list:
        print(" ".join(c["id"] for c in cases))
        return
    if a.reclassify:
        summarize(reclassify(cases, a.out), a.out)
        return
    if a.only:
        keep = set(a.only.split(","))
        unknown = keep - {c["id"] for c in cases}
        if unknown:
            sys.exit(f"unknown case ids: {sorted(unknown)}")
        cases = [c for c in cases if c["id"] in keep]
    binary = os.environ.get("MOD181_CLAUDE_BIN") or claude_bin()  # a fake claude for no-token checks
    print(f"[probe] OAuth access token valid for {token_minutes_left():.0f} more minutes "
          f"(checked again before each case)", flush=True)
    os.makedirs(a.out, exist_ok=True)

    def on_term(signum, frame):
        raise KeyboardInterrupt
    signal.signal(signal.SIGTERM, on_term)

    recs, owed_recs = [], []
    pool = cf.ThreadPoolExecutor(a.jobs)
    futs = {pool.submit(run_case, c, a.out, binary): c["id"] for c in cases}
    try:
        for fut in cf.as_completed(futs):
            r = fut.result()
            if "owed" in r:
                print(f"[probe] {r['id']} OWED: {r['owed']}", flush=True)
                owed_recs.append(r)
            else:
                print(f"[probe] {r['id']} rc={r['rc']} {r['secs']}s", flush=True)
                recs.append(r)
    except KeyboardInterrupt:
        kill_running()
        pool.shutdown(wait=False, cancel_futures=True)
        pool.shutdown(wait=True)  # the killed groups end each worker's communicate() at once
        done = {r["id"] for r in recs + owed_recs}
        for fut, cid in futs.items():
            if cid in done:
                continue
            if fut.cancelled() or fut.exception() is not None:
                owed_recs.append({"id": cid, "owed": "cancelled by the driver's interrupt"})
            else:
                r = fut.result()
                (owed_recs if "owed" in r else recs).append(r)
        print(f"[probe] interrupted: owed {sorted(r['id'] for r in owed_recs)}", file=sys.stderr,
              flush=True)
        summarize(_merge(recs, a.out), a.out, owed_recs)
        sys.exit(130)
    except BaseException:
        # Any other failure: never let the exit handler run the queued (token-spending) cases.
        kill_running()
        pool.shutdown(wait=False, cancel_futures=True)
        raise
    pool.shutdown(wait=True)
    if owed_recs:
        print(f"[probe] owed {sorted(r['id'] for r in owed_recs)}", flush=True)
    summarize(_merge(recs, a.out), a.out, owed_recs)


def _merge(recs: list, out: str) -> list:
    """Merge with earlier runs in the same --out so summary.md covers every case run there."""
    recs = list(recs)
    seen = {r["id"] for r in recs}
    for name in os.listdir(out):
        if name.endswith(".json") and name[:-5] not in seen:
            with open(os.path.join(out, name), encoding="utf-8") as f:
                recs.append(json.load(f))
    return recs


if __name__ == "__main__":
    main()
