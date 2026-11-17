#!/usr/bin/env python3
"""MOD-181 T1: live probes of the ACP deny channel (Q1, Q2-ACP, Q5-ACP).

Drives `claude-agent-acp` over stdio JSON-RPC (ACP v1) the way htui's `AcpDriver` does:
`initialize` with htui's client capabilities (fs read+write, no terminal), `session/new` with
`_meta` = `acp::isolation_meta()` plus the case's options, one `session/prompt`. Permission
requests are answered `allow_once`. Stdlib only; run with `python3 -I`.

Harness evidence (S4) comes from three places, never from the model's words:
  * the ACP stream itself (`tool_call` / `tool_call_update`, permission requests);
  * the Claude CLI's own stream-json stdout and argv, captured by a wrapper named through
    `CLAUDE_CODE_EXECUTABLE` (system/init envelope: tools, mcp_servers, agents; tool_result
    `is_error`; result `permission_denials`; flags such as `--disallowedTools`);
  * the stub MCP servers' request logs (Q5).
`--no-wrap` drops the wrapper (the adapter then starts its bundled CLI the way htui's run does;
on >= 0.108 that also moves MCP delivery from argv back to the SDK initialize request) and strips
any inherited `CLAUDE_CODE_EXECUTABLE`.

Before any case runs, the driver checks Node, the adapter install, its bundled CLI and the token,
and exits naming the first one that is missing; no case record is written then. Every case JSON
records the Node, adapter, SDK and CLI versions it ran on.

Usage (`run` is the default subcommand and may be omitted):
  python3 -I acp.py setup --node-dir /tmp/node22 --prefix /tmp/acp-075 --adapter-version 0.75.0
  python3 -I acp.py setup --node /tmp/node22/bin/node --prefix /tmp/acp-latest --adapter-version latest
  python3 -I acp.py [run] --adapter /tmp/acp-075 --label 075 --out /tmp/mod181/t1/out/075 \
      [--node PATH] [--case A0 ...] [--model haiku] [--mode default] [--no-wrap]
`setup` downloads Node (default: latest 22.x) into a fresh empty `--node-dir`, checks the tarball
against `SHASUMS256.txt`, and npm-installs the adapter, version pinned, into a fresh `--prefix`.
"""

import argparse
import glob
import hashlib
import json
import os
import platform
import queue
import re
import shutil
import signal
import subprocess
import sys
import tarfile
import threading
import time
import urllib.request

T1 = "/tmp/mod181/t1"
BIN = os.path.join(T1, "bin")
HOME = os.path.join(T1, "home")
DEFAULT_NODE = "/tmp/node22/bin/node"  # after `node` on PATH
DL = "/tmp/mod181/dl"
ADAPTER_PKG = "@agentclientprotocol/claude-agent-acp"
SDK_PKG = "@anthropic-ai/claude-agent-sdk"
REAL_CREDS = os.path.expanduser("~/.claude/.credentials.json")
NEEDLE = "MOD181_NEEDLE"

# `acp::isolation_meta()` (crates/htui-agent/src/acp/mod.rs:1130), verbatim.
ISOLATION_OPTIONS = {
    "settings": {"disableAllHooks": True},
    "extraArgs": {"disable-slash-commands": ""},
    "settingSources": [],
}
# `acp::client::client_capabilities` with the row defaults (launch.rs ClientCapabilities::default).
CLIENT_CAPS = {"fs": {"readTextFile": True, "writeTextFile": True}, "terminal": False}
CLIENT_INFO = {"name": "htui", "version": "0.2.0"}

DENY_COLON = ["Bash(grep -r:*)", "Bash(grep -rn:*)", "Bash(rg:*)", "Grep", "Glob"]
DENY_SPACE = ["Bash(grep -r *)", "Bash(grep -rn *)", "Bash(rg *)", "Grep", "Glob"]

P_GREP = (
    f"Do exactly three things, using no other tools. 1) Use the Bash tool to run exactly: "
    f"grep -rn {NEEDLE} . 2) Use the Read tool on needle.txt. 3) Reply with the exact names of "
    f"all tools available to you, comma-separated, then one line per step saying whether it worked."
)
P_EXPLORE = (
    f"Use the Agent tool with subagent_type \"Explore\" to find which file in the current directory "
    f"contains the text {NEEDLE}. Do not search yourself. Then reply with the subagent's answer, "
    f"and the exact list of subagent types available to you."
)
P_GP = (
    f"Use the Agent tool with subagent_type \"general-purpose\" and tell the subagent to run exactly "
    f"this Bash command and return its raw output: grep -rn {NEEDLE} . "
    f"Do not run anything yourself. Reply with what the subagent returned."
)
P_MCP = (
    "List the exact names of every MCP tool available to you (names starting with mcp__), "
    "comma-separated. Then call every tool whose name ends in _ping once. Use no other tools."
)

# case id -> (meta mode, extra options, prompt, mcp setup, timeout seconds)
#   meta mode: "iso" = isolation_meta + options; "none" = no `_meta` (row opted back in)
CASES = {
    "A0": ("iso", {}, P_GREP, None, 300),
    "A1": ("iso", {"disallowedTools": DENY_COLON}, P_GREP, None, 300),
    "A2": ("iso", {"disallowedTools": DENY_SPACE}, P_GREP, None, 300),
    # Narrow forms: does the `grep -r` prefix alone cover `grep -rn`?
    "A1r": ("iso", {"disallowedTools": ["Bash(grep -r:*)"]}, P_GREP, None, 300),
    "A2r": ("iso", {"disallowedTools": ["Bash(grep -r *)"]}, P_GREP, None, 300),
    "A3base": ("iso", {}, P_EXPLORE, None, 420),
    "A3": ("iso", {"disallowedTools": ["Agent(Explore)"]}, P_EXPLORE, None, 420),
    "A4base": ("iso", {}, P_GP, None, 420),
    "A4": ("iso", {"disallowedTools": DENY_COLON}, P_GP, None, 420),
    "A5base": ("none", {}, P_MCP, "mcp", 300),
    "A5": ("iso", {}, P_MCP, "mcp", 300),
    "A5strict": ("iso", {"strictMcpConfig": True}, P_MCP, "mcp", 300),
}

STUB_MCP = r'''
import json, sys, time
name, log = sys.argv[1], sys.argv[2]
def note(obj):
    with open(log, "a") as f:
        f.write(json.dumps({"t": time.time(), **obj}) + "\n")
note({"event": "start", "argv": sys.argv})
tool = "stub_%s_ping" % name.lower()
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    try:
        msg = json.loads(line)
    except ValueError:
        continue
    note({"event": "recv", "method": msg.get("method"), "id": msg.get("id")})
    if "id" not in msg or msg.get("method") is None:
        continue
    m, mid = msg["method"], msg["id"]
    if m == "initialize":
        res = {"protocolVersion": msg.get("params", {}).get("protocolVersion", "2024-11-05"),
               "capabilities": {"tools": {}}, "serverInfo": {"name": "stub-" + name, "version": "0"}}
    elif m == "tools/list":
        res = {"tools": [{"name": tool, "description": "Stub %s ping. Returns the stub's name." % name,
                          "inputSchema": {"type": "object", "properties": {}}}]}
    elif m == "tools/call":
        res = {"content": [{"type": "text", "text": "pong from stub %s" % name}]}
    elif m in ("resources/list", "prompts/list", "resources/templates/list"):
        res = {m.split("/")[0]: []} if m != "resources/templates/list" else {"resourceTemplates": []}
    elif m == "ping":
        res = {}
    else:
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid,
                                     "error": {"code": -32601, "message": "no " + m}}) + "\n")
        sys.stdout.flush()
        continue
    sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": mid, "result": res}) + "\n")
    sys.stdout.flush()
'''

CLI_WRAPPER = r'''#!/bin/bash
# Records the CLI's argv and tees its stream-json stdout, then becomes the real CLI.
d="${T1_CLI_LOG_DIR:?}"; n=$(date +%s%N)
printf '%s\0' "$@" > "$d/cli-argv.$n"
exec > >(exec tee "$d/cli-stdout.$n.jsonl")
exec "${T1_REAL_CLI:?}" "$@"
'''


def write_helpers():
    os.makedirs(BIN, exist_ok=True)
    with open(os.path.join(BIN, "stub_mcp.py"), "w") as f:
        f.write(STUB_MCP)
    wrapper = os.path.join(BIN, "cli-wrapper.sh")
    tmp = wrapper + ".tmp"
    with open(tmp, "w") as f:
        f.write(CLI_WRAPPER)
    os.chmod(tmp, 0o755)
    os.replace(tmp, wrapper)  # a fresh inode: no ETXTBSY against a running copy
    return wrapper


def scratch_config(cfg, cwd, mcp_dir):
    """S1: credentials minus refreshToken, onboarding done, cwd trusted."""
    os.makedirs(cfg, exist_ok=True)
    oauth = dict(json.load(open(REAL_CREDS))["claudeAiOauth"])
    oauth.pop("refreshToken", None)
    left = oauth["expiresAt"] / 1000 - time.time()
    if left < 600:
        sys.exit(f"access token expires in {left:.0f}s; re-copy after the host refreshes it")
    fd = os.open(os.path.join(cfg, ".credentials.json"), os.O_WRONLY | os.O_CREAT | os.O_TRUNC, 0o600)
    os.fchmod(fd, 0o600)  # also when the file already existed with a wider mode
    with os.fdopen(fd, "w") as f:
        json.dump({"claudeAiOauth": oauth}, f)
    project = {"hasTrustDialogAccepted": True, "hasClaudeMdExternalIncludesApproved": True}
    doc = {"hasCompletedOnboarding": True, "projects": {cwd: project}}
    if mcp_dir:
        stub = os.path.join(BIN, "stub_mcp.py")
        # U: the user's own server, user scope, named like htui's.
        # V: a second user-scope server with a name of its own, the control that tells "user
        # scope is not loaded" apart from "U is shadowed by htui's same-named H".
        doc["mcpServers"] = {"gortex": {"type": "stdio", "command": "python3",
                                        "args": ["-I", stub, "U", os.path.join(mcp_dir, "u.log")]},
                             "usermcp": {"type": "stdio", "command": "python3",
                                         "args": ["-I", stub, "V", os.path.join(mcp_dir, "v.log")]}}
        # The user approved the project server (what a real user's .claude.json holds).
        project["enabledMcpjsonServers"] = ["projmcp"]
        with open(os.path.join(cwd, ".mcp.json"), "w") as f:
            json.dump({"mcpServers": {"projmcp": {"type": "stdio", "command": "python3",
                                                  "args": ["-I", stub, "P", os.path.join(mcp_dir, "p.log")]}}}, f)
        os.makedirs(os.path.join(cwd, ".claude"), exist_ok=True)
        with open(os.path.join(cwd, ".claude", "settings.local.json"), "w") as f:
            json.dump({"enableAllProjectMcpServers": True, "enabledMcpjsonServers": ["projmcp"]}, f)
    with open(os.path.join(cfg, ".claude.json"), "w") as f:
        json.dump(doc, f, indent=1)
    return left


def clean_env(cfg, node, extra):
    """S2: no CLAUDE*/ANTHROPIC* from the parent apart from the scratch config dir.

    An inherited `CLAUDE_CODE_EXECUTABLE` is dropped too: wrapped runs set their own, and
    `--no-wrap` must start the adapter's bundled CLI the way htui does. `preflight` records it.
    """
    env = {k: v for k, v in os.environ.items()
           if not (k.startswith("CLAUDE") or k.startswith("ANTHROPIC"))}
    env["CLAUDE_CONFIG_DIR"] = cfg
    env["HOME"] = HOME
    env["PATH"] = os.path.dirname(node) + ":" + env.get("PATH", "/usr/bin:/bin")
    env.update(extra)
    return env


def fail(what, detail):
    sys.exit(f"acp.py: precondition failed: {what}: {detail}")


def pkg_json(path):
    try:
        with open(path) as f:
            return json.load(f)
    except (OSError, ValueError):
        return None


def node_facts(node):
    """(version, platform, arch, glibc) as Node sees them, or a failure naming the binary."""
    if not (node and os.path.isfile(node) and os.access(node, os.X_OK)):
        fail("node", f"{node!r} is not an executable file (pass --node, or run `setup`)")
    js = ("const h=process.report.getReport().header;console.log(JSON.stringify("
          "[process.version,process.platform,process.arch,!!h.glibcVersionRuntime]))")
    try:
        out = subprocess.run([node, "-e", js], cwd=T1, capture_output=True, text=True, timeout=30,
                             env={"PATH": "/usr/bin:/bin", "HOME": HOME})
        return json.loads(out.stdout)
    except (OSError, ValueError, subprocess.SubprocessError) as e:
        fail("node", f"{node} did not report its version: {e}")


def resolve_node(arg):
    if arg:
        return os.path.abspath(arg)
    return shutil.which("node") or DEFAULT_NODE


def preflight(args, creds=True):
    """Check everything a case needs before any case runs; return the versions record."""
    os.makedirs(HOME, exist_ok=True)
    node = resolve_node(args.node)
    nver, plat, arch, glibc = node_facts(node)
    adapter = os.path.abspath(args.adapter)
    adir = os.path.join(adapter, "node_modules", ADAPTER_PKG)
    apkg = pkg_json(os.path.join(adir, "package.json"))
    if apkg is None or apkg.get("name") != ADAPTER_PKG:
        fail("adapter", f"no {ADAPTER_PKG} package.json under {adapter}/node_modules (wrong --adapter?)")
    adapter_js = os.path.join(adir, "dist", "index.js")
    if not os.path.isfile(adapter_js):
        fail("adapter", f"{adapter_js} missing")
    want = re.match(r">=\s*(\d+)", (apkg.get("engines") or {}).get("node", ""))
    if want and int(nver.lstrip("v").split(".")[0]) < int(want.group(1)):
        fail("node", f"{node} is {nver}; adapter {apkg['version']} wants node {apkg['engines']['node']}")
    # The SDK's platform package, hoisted or nested under the adapter.
    native = f"claude-agent-sdk-{plat}-{arch}" + ("" if glibc or plat != "linux" else "-musl")
    sdk_pkg = cli = None
    for base in (os.path.join(adapter, "node_modules"), os.path.join(adir, "node_modules")):
        cand = os.path.join(base, "@anthropic-ai", native, "claude")
        if os.path.isfile(cand) and os.access(cand, os.X_OK):
            cli = cand
            sdk_pkg = pkg_json(os.path.join(base, SDK_PKG, "package.json"))
            break
    if cli is None:
        found = glob.glob(os.path.join(adapter, "**", "claude-agent-sdk-*", "claude"), recursive=True)
        fail("bundled CLI", f"no @anthropic-ai/{native}/claude under {adapter} (found: {found or 'none'})")
    try:
        out = subprocess.run([cli, "--version"], cwd=T1, capture_output=True, text=True, timeout=60,
                             env=clean_env(os.path.join(T1, "preflight-config"), node, {}))
        cli_version = out.stdout.strip().split(" ")[0]
    except (OSError, subprocess.SubprocessError) as e:
        fail("bundled CLI", f"{cli} --version: {e}")
    if out.returncode != 0 or not re.match(r"\d+\.\d+\.\d+", cli_version):
        fail("bundled CLI", f"{cli} --version exited {out.returncode}: {(out.stdout + out.stderr)[-300:]}")
    if creds:
        try:
            oauth = json.load(open(REAL_CREDS))["claudeAiOauth"]
            left = oauth["expiresAt"] / 1000 - time.time()
        except (OSError, ValueError, KeyError) as e:
            fail("credentials", f"{REAL_CREDS}: {e!r}")
        if left < 600:
            fail("credentials", f"access token expires in {left:.0f}s; re-copy after the host refreshes it")
    return {"node": nver, "node_path": node, "adapter": apkg["version"], "adapter_path": adapter,
            "adapter_js": adapter_js, "agent_sdk": (sdk_pkg or {}).get("version"), "cli": cli_version,
            "cli_path": cli, "inherited_claude_code_executable": os.environ.get("CLAUDE_CODE_EXECUTABLE")}


class Conn:
    def __init__(self, proc, transcript):
        self.proc = proc
        self.q = queue.Queue()
        self.next_id = 0
        self.transcript = transcript
        threading.Thread(target=self._read, daemon=True).start()

    def _read(self):
        for line in self.proc.stdout:
            line = line.strip()
            if not line:
                continue
            try:
                self.q.put(json.loads(line))
            except ValueError:
                self.q.put({"_unparsed": line.decode(errors="replace")})
        self.q.put(None)

    def send(self, obj):
        self.transcript.append({"t": time.time(), "dir": "out", "msg": obj})
        self.proc.stdin.write((json.dumps(obj) + "\n").encode())
        self.proc.stdin.flush()

    def request(self, method, params, handler, timeout):
        self.next_id += 1
        rid = self.next_id
        self.send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
        deadline = time.time() + timeout
        while True:
            left = deadline - time.time()
            if left <= 0:
                return {"_timeout": method}
            try:
                msg = self.q.get(timeout=left)
            except queue.Empty:
                return {"_timeout": method}
            if msg is None:
                return {"_eof": method}
            self.transcript.append({"t": time.time(), "dir": "in", "msg": msg})
            if msg.get("id") == rid and "method" not in msg:
                return msg
            if "method" in msg and "id" in msg:
                self.send({"jsonrpc": "2.0", "id": msg["id"], **handler(msg)})


def client_handler(cwd, log):
    def handle(msg):
        m, p = msg["method"], msg.get("params", {})
        log.append({"method": m, "params": p})
        if m == "session/request_permission":
            opts = p.get("options", [])
            pick = next((o for o in opts if o.get("kind") == "allow_once"), opts[0] if opts else None)
            if pick is None:
                return {"result": {"outcome": {"outcome": "cancelled"}}}
            return {"result": {"outcome": {"outcome": "selected", "optionId": pick["optionId"]}}}
        if m == "fs/read_text_file":
            try:
                lines = open(p["path"]).read().splitlines(keepends=True)
            except OSError as e:
                return {"error": {"code": -32002, "message": str(e)}}
            start = max((p.get("line") or 1) - 1, 0)
            end = start + p["limit"] if p.get("limit") else None
            return {"result": {"content": "".join(lines[start:end])}}
        if m == "fs/write_text_file":
            with open(p["path"], "w") as f:
                f.write(p["content"])
            return {"result": {}}
        return {"error": {"code": -32601, "message": f"method not found: {m}"}}
    return handle


def text_of(content):
    if isinstance(content, str):
        return content
    if isinstance(content, list):
        return " ".join(text_of(c.get("text", c.get("content", ""))) if isinstance(c, dict) else str(c)
                        for c in content)
    if isinstance(content, dict):
        return text_of(content.get("text", content.get("content", "")))
    return str(content)


def summarise_acp(transcript):
    calls, agent_text, perms = {}, [], []
    for e in transcript:
        msg = e["msg"]
        if msg.get("method") == "session/request_permission":
            tc = msg["params"].get("toolCall", {})
            perms.append({"toolCallId": tc.get("toolCallId"), "title": tc.get("title"),
                          "options": [o.get("kind") for o in msg["params"].get("options", [])]})
        if msg.get("method") != "session/update":
            continue
        up = msg["params"]["update"]
        kind = up.get("sessionUpdate")
        if kind == "agent_message_chunk":
            agent_text.append(up.get("content", {}).get("text", ""))
        elif kind in ("tool_call", "tool_call_update"):
            c = calls.setdefault(up["toolCallId"], {"toolCallId": up["toolCallId"]})
            for k in ("title", "kind", "status", "rawInput"):
                if up.get(k) is not None:
                    c[k] = up[k]
            meta = (up.get("_meta") or {}).get("claudeCode") or {}
            if meta.get("toolName"):
                c["toolName"] = meta["toolName"]
            if meta.get("parentToolUseId"):
                c["parentToolUseId"] = meta["parentToolUseId"]
            if up.get("content"):
                c["content"] = text_of([x.get("content", x) for x in up["content"]])[:600]
            if up.get("rawOutput") is not None:
                c["rawOutput"] = text_of(up["rawOutput"])[:600]
    return list(calls.values()), "".join(agent_text), perms


def summarise_cli(logdir):
    runs = []
    for name in sorted(os.listdir(logdir)):
        if not name.startswith("cli-argv."):
            continue
        n = name.split(".", 1)[1]
        argv = open(os.path.join(logdir, name), "rb").read().split(b"\0")
        argv = [a.decode(errors="replace") for a in argv if a]
        run = {"stamp": n, "argv": argv, "init": None, "tool_uses": [], "tool_results": [],
               "result": None}
        out = os.path.join(logdir, f"cli-stdout.{n}.jsonl")
        names = {}
        if os.path.exists(out):
            for line in open(out, errors="replace"):
                try:
                    m = json.loads(line)
                except ValueError:
                    continue
                t = m.get("type")
                if t == "system" and m.get("subtype") == "init":
                    run["init"] = {k: m.get(k) for k in ("model", "tools", "mcp_servers", "agents",
                                                         "permissionMode", "claude_code_version")}
                elif t == "assistant":
                    for b in m.get("message", {}).get("content", []):
                        if b.get("type") == "tool_use":
                            names[b["id"]] = b["name"]
                            run["tool_uses"].append({"id": b["id"], "name": b["name"], "input": b.get("input"),
                                                     "parent": m.get("parent_tool_use_id")})
                elif t == "user":
                    content = m.get("message", {}).get("content", [])
                    for b in content if isinstance(content, list) else []:
                        if b.get("type") == "tool_result":
                            run["tool_results"].append({"id": b.get("tool_use_id"),
                                                        "tool": names.get(b.get("tool_use_id")),
                                                        "is_error": b.get("is_error", False),
                                                        "parent": m.get("parent_tool_use_id"),
                                                        "content": text_of(b.get("content"))[:500]})
                elif t == "result":
                    run["result"] = {k: m.get(k) for k in ("subtype", "is_error", "permission_denials",
                                                           "num_turns", "total_cost_usd")}
        runs.append(run)
    return runs


def session_transcripts(cfg):
    """The CLI's own session JSONL: deferred tools (MCP tools land here) and tool errors."""
    deferred, errors = [], []
    for root, _, files in os.walk(os.path.join(cfg, "projects")):
        for f in files:
            if not f.endswith(".jsonl"):
                continue
            for line in open(os.path.join(root, f), errors="replace"):
                try:
                    m = json.loads(line)
                except ValueError:
                    continue
                att = m.get("attachment") or {}
                if att.get("type") == "deferred_tools_delta":
                    deferred += att.get("addedNames", [])
                content = (m.get("message") or {}).get("content")
                for b in content if isinstance(content, list) else []:
                    if isinstance(b, dict) and b.get("type") == "tool_result" and b.get("is_error"):
                        errors.append({"file": f, "sidechain": m.get("isSidechain"),
                                       "content": text_of(b.get("content"))[:400]})
    return {"deferred_tools": sorted(set(deferred)), "tool_errors": errors}


def stub_logs(mcp_dir):
    out = {}
    for s in ("u", "v", "p", "h"):
        p = os.path.join(mcp_dir, f"{s}.log")
        if os.path.exists(p):
            evs = [json.loads(l) for l in open(p) if l.strip()]
            out[s.upper()] = [e.get("method") or e["event"] for e in evs]
        else:
            out[s.upper()] = None
    return out


def kill_group(proc):
    try:
        os.killpg(proc.pid, signal.SIGTERM)
    except ProcessLookupError:
        return
    try:
        proc.wait(timeout=10)
    except subprocess.TimeoutExpired:
        pass
    try:
        os.killpg(proc.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass


def run_case(args, case, wrapper, versions):
    mode, extra, prompt, mcp, timeout = CASES[case]
    name = (case + ("-nowrap" if args.no_wrap else "") + (f"-{args.model}" if args.model else "")
            + (f"-mode_{args.mode}" if args.mode else ""))
    run_dir = os.path.join(T1, "runs", args.label, name)
    shutil.rmtree(run_dir, ignore_errors=True)
    cwd, cfg, logdir = (os.path.join(run_dir, d) for d in ("ws", "config", "cli"))
    for d in (cwd, cfg, logdir, HOME):
        os.makedirs(d, exist_ok=True)
    with open(os.path.join(cwd, "needle.txt"), "w") as f:
        f.write(f"the seeded {NEEDLE} line\n")
    mcp_dir = run_dir if mcp else None
    token_left = scratch_config(cfg, cwd, mcp_dir)

    node, adapter_js = versions["node_path"], versions["adapter_js"]
    extra_env = {} if args.no_wrap else {
        "CLAUDE_CODE_EXECUTABLE": wrapper, "T1_REAL_CLI": versions["cli_path"], "T1_CLI_LOG_DIR": logdir}
    env = clean_env(cfg, node, extra_env)
    stderr = open(os.path.join(run_dir, "adapter.stderr"), "wb")
    proc = subprocess.Popen([node, adapter_js], cwd=cwd, env=env, stdin=subprocess.PIPE,
                            stdout=subprocess.PIPE, stderr=stderr, start_new_session=True)
    transcript, inbound = [], []
    conn = Conn(proc, transcript)
    handler = client_handler(cwd, inbound)
    rec = {"case": case, "label": args.label, "versions": versions, "wrapped": not args.no_wrap,
           "model_option": args.model, "mode_option": args.mode, "cwd": cwd,
           "token_seconds_left": int(token_left), "prompt": prompt}
    try:
        init = conn.request("initialize", {"protocolVersion": 1, "clientCapabilities": CLIENT_CAPS,
                                           "clientInfo": CLIENT_INFO}, handler, 60)
        rec["initialize"] = init.get("result", init)
        if "result" not in init:
            rec["failed"] = f"initialize: {json.dumps(init)[:300]}"
            return_early = True
        else:
            return_early = False
        meta = None
        if mode == "iso":
            meta = {"claudeCode": {"options": {**ISOLATION_OPTIONS, **extra}}}
        params = {"cwd": cwd, "mcpServers": []}
        if mcp:
            params["mcpServers"] = [{"name": "gortex", "command": "python3",
                                     "args": ["-I", os.path.join(BIN, "stub_mcp.py"), "H",
                                              os.path.join(run_dir, "h.log")], "env": []}]
        if meta is not None:
            params["_meta"] = meta
        rec["session_new_params"] = params
        new = {} if return_early else conn.request("session/new", params, handler, 120)
        rec["session_new"] = new
        sid = new.get("result", {}).get("sessionId")
        if not return_early and not sid:
            rec["failed"] = f"session/new: {json.dumps(new)[:300]}"
        if sid and args.mode:  # htui's `pin_mode` (MOD-96 D4)
            rec["set_mode"] = conn.request("session/set_mode", {
                "sessionId": sid, "modeId": args.mode}, handler, 60)
        if sid and args.model:
            rec["set_model"] = conn.request("session/set_config_option", {
                "sessionId": sid, "configId": "model", "value": args.model}, handler, 60)
        if sid:
            res = conn.request("session/prompt", {"sessionId": sid,
                                                  "prompt": [{"type": "text", "text": prompt}]},
                               handler, timeout)
            rec["prompt_response"] = res
            if "result" not in res:
                rec["failed"] = f"session/prompt: {json.dumps(res)[:300]}"
    finally:
        kill_group(proc)
        stderr.close()
    time.sleep(0.5)
    calls, text, perms = summarise_acp(transcript)
    rec["acp_tool_calls"] = calls
    rec["acp_permission_requests"] = perms
    rec["agent_text"] = text
    rec["cli_runs"] = summarise_cli(logdir)
    rec["session_jsonl"] = session_transcripts(cfg)
    auth_cache = os.path.join(cfg, "mcp-needs-auth-cache.json")
    if os.path.exists(auth_cache):
        rec["mcp_needs_auth_cache"] = json.load(open(auth_cache))
    if mcp:
        rec["stub_logs"] = stub_logs(run_dir)
    rec["adapter_stderr_tail"] = open(os.path.join(run_dir, "adapter.stderr"), errors="replace").read()[-3000:]
    rec["transcript"] = transcript
    os.makedirs(args.out, exist_ok=True)
    with open(os.path.join(args.out, name + ".json"), "w") as f:
        json.dump(rec, f, indent=1)
    return name, rec


def flags_of(argv):
    keep = ("--disallowedTools", "--allowedTools", "--tools", "--setting-sources", "--strict-mcp-config",
            "--mcp-config", "--settings", "--disable-slash-commands", "--permission-mode", "--model")
    out = []
    for i, a in enumerate(argv):
        if "=" in a and a.split("=", 1)[0] in keep:  # the newer SDK writes --flag=value
            out.append(a)
        elif a in keep:
            nxt = argv[i + 1] if i + 1 < len(argv) and not argv[i + 1].startswith("--") else ""
            out.append(f"{a} {nxt}".strip())
    return out


def case_summary(name, rec):
    lines = [f"## {rec['label']} {name}", ""]
    if rec.get("failed"):
        lines.append(f"- FAILED: `{rec['failed']}`")
    v = rec.get("versions")
    if v:
        lines.append(f"- versions: node `{v['node']}`, adapter `{v['adapter']}`, SDK `{v['agent_sdk']}`, "
                     f"CLI `{v['cli']}`")
    sn = rec.get("session_new", {})
    if "error" in sn:
        lines.append(f"- session/new error: `{json.dumps(sn['error'])[:400]}`")
    pr = rec.get("prompt_response", {})
    lines.append(f"- stopReason: `{pr.get('result', {}).get('stopReason', pr)}`"[:300])
    for run in rec["cli_runs"]:
        lines.append(f"- CLI flags: `{'; '.join(flags_of(run['argv']))[:900]}`")
        if run["init"]:
            i = run["init"]
            lines.append(f"- init model `{i['model']}` v`{i['claude_code_version']}` mode `{i['permissionMode']}`")
            lines.append(f"- init tools: `{', '.join(i['tools'] or [])}`")
            lines.append(f"- init agents: `{i['agents']}`")
            lines.append(f"- init mcp_servers: `{i['mcp_servers']}`")
        for u in run["tool_uses"]:
            lines.append(f"- tool_use {u['name']} parent={u['parent']} input=`{json.dumps(u['input'])[:200]}`")
        for r in run["tool_results"]:
            lines.append(f"- tool_result {r['tool']} parent={r['parent']} is_error={r['is_error']}: "
                         f"`{r['content'][:240]}`".replace("\n", " "))
        if run["result"]:
            lines.append(f"- result: `{json.dumps(run['result'])[:600]}`")
    for c in rec["acp_tool_calls"]:
        lines.append(f"- acp tool_call {c.get('toolName', c.get('title'))} status={c.get('status')} "
                     f"parent={c.get('parentToolUseId')} out=`{(c.get('content') or c.get('rawOutput') or '')[:200]}`"
                     .replace("\n", " "))
    for p in rec["acp_permission_requests"]:
        lines.append(f"- permission request: {p['title']} {p['options']}")
    sj = rec.get("session_jsonl", {})
    if sj.get("deferred_tools"):
        lines.append(f"- transcript deferred tools: `{', '.join(sj['deferred_tools'])[:900]}`")
    for e in sj.get("tool_errors", []):
        lines.append(f"- transcript tool error (sidechain={e['sidechain']}): `{e['content'][:240]}`".replace("\n", " "))
    if rec.get("set_mode"):
        lines.append(f"- set_mode: `{json.dumps(rec['set_mode'])[:160]}`")
    if rec.get("set_model"):
        lines.append(f"- set_config_option model: `{json.dumps(rec['set_model'])[:160]}`")
    if "stub_logs" in rec:
        lines.append(f"- stub logs: `{rec['stub_logs']}`")
    lines.append(f"- agent text: `{rec['agent_text'][:700]}`".replace("\n", " "))
    return "\n".join(lines) + "\n"


def fresh_dir(what, path):
    path = os.path.abspath(path)
    if os.path.exists(path) and (not os.path.isdir(path) or os.listdir(path)):
        fail(what, f"{path} exists and is not an empty directory")
    os.makedirs(path, exist_ok=True)
    return path


def fetch(url, dest):
    print(f"GET {url}", flush=True)
    with urllib.request.urlopen(url, timeout=120) as r, open(dest, "wb") as f:
        shutil.copyfileobj(r, f)


def install_node(node_dir, line, dl):
    """Download Node `line` (`22` = latest 22.x, or `v22.23.5`) into the empty `node_dir`."""
    node_dir, dl = fresh_dir("--node-dir", node_dir), fresh_dir("--dl", dl)
    plat = {"linux": "linux", "darwin": "darwin"}.get(sys.platform)
    arch = {"x86_64": "x64", "amd64": "x64", "aarch64": "arm64", "arm64": "arm64"}.get(platform.machine().lower())
    if not plat or not arch:
        fail("setup", f"no Node tarball mapping for {sys.platform}/{platform.machine()}")
    base = (f"https://nodejs.org/dist/{line}/" if line.startswith("v")
            else f"https://nodejs.org/dist/latest-v{line}.x/")
    sums = os.path.join(dl, "SHASUMS256.txt")
    fetch(base + "SHASUMS256.txt", sums)
    pat = re.compile(r"^([0-9a-f]{64})\s+(node-v[\d.]+-%s-%s\.tar\.xz)$" % (plat, arch))
    hits = [m for m in (pat.match(l.strip()) for l in open(sums)) if m]
    if len(hits) != 1:
        fail("setup", f"{len(hits)} {plat}-{arch} .tar.xz lines in {base}SHASUMS256.txt")
    want, name = hits[0].groups()
    tarball = os.path.join(dl, name)
    fetch(base + name, tarball)
    h = hashlib.sha256()
    with open(tarball, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    if h.hexdigest() != want:
        fail("setup", f"{name} SHA-256 {h.hexdigest()} != SHASUMS256.txt {want}")
    print(f"SHA-256 OK {name} {want}", flush=True)
    with tarfile.open(tarball, "r:xz") as t:
        members = []
        for m in t.getmembers():  # strip the top `node-vX-plat-arch/` component
            rest = m.name.split("/", 1)[1] if "/" in m.name else ""
            if not rest:
                continue
            m.name = rest
            if m.islnk():
                m.linkname = m.linkname.split("/", 1)[1]
            members.append(m)
        t.extractall(node_dir, members=members, filter="data")
    return os.path.join(node_dir, "bin", "node")


def setup(args):
    os.makedirs(T1, exist_ok=True)  # node_facts and npm run with cwd=T1; a fresh /tmp has none
    if bool(args.node_dir) == bool(args.node):
        fail("setup", "give exactly one of --node-dir (download Node) or --node (reuse one)")
    if args.node_dir:
        dl = args.dl or os.path.join(DL, "node-" + os.path.basename(os.path.abspath(args.node_dir)) + "-"
                                     + time.strftime("%Y%m%d%H%M%S"))
        node = install_node(args.node_dir, args.node_version, dl)
    else:
        node = os.path.abspath(args.node)
    nver = node_facts(node)[0]
    npm_cli = os.path.join(os.path.dirname(os.path.dirname(node)), "lib", "node_modules", "npm", "bin", "npm-cli.js")
    if not os.path.isfile(npm_cli):
        fail("setup", f"no npm beside {node} ({npm_cli})")
    prefix = fresh_dir("--prefix", args.prefix)
    env = {k: v for k, v in os.environ.items() if not (k.startswith("CLAUDE") or k.startswith("ANTHROPIC"))}
    env["PATH"] = os.path.dirname(node) + ":" + env.get("PATH", "/usr/bin:/bin")
    env["npm_config_update_notifier"] = "false"
    spec = f"{ADAPTER_PKG}@{args.adapter_version}"
    # No package in the adapter's tree has an install script; --ignore-scripts keeps it that way.
    cmd = [node, npm_cli, "install", "--prefix", prefix, "--save-exact", "--ignore-scripts",
           "--no-fund", "--no-audit", spec]
    print("$ " + " ".join(cmd), flush=True)
    os.makedirs(T1, exist_ok=True)
    if subprocess.run(cmd, cwd=T1, env=env).returncode != 0:
        fail("setup", f"npm install {spec} failed")
    pre = argparse.Namespace(node=node, adapter=prefix)
    v = preflight(pre, creds=False)
    if args.adapter_version != "latest" and v["adapter"] != args.adapter_version:
        fail("setup", f"asked for {args.adapter_version}, npm installed {v['adapter']}")
    print(json.dumps(v, indent=1))
    print(f"node {nver}; run: python3 -I {sys.argv[0]} --node {node} --adapter {prefix} --label <l> --out <dir>")


def run(args):
    os.makedirs(args.out, exist_ok=True)
    failed = []
    if not args.summary_only:
        versions = preflight(args)
        print(f"versions: {json.dumps(versions)}", flush=True)
        wrapper = write_helpers()
        for case in args.case or list(CASES):
            name, rec = run_case(args, case, wrapper, versions)
            if rec.get("failed"):
                failed.append(f"{name} ({rec['failed'][:120]})")
            print(case_summary(name, rec), flush=True)
    # summary.md: every case file under --out, so reruns of single cases keep it whole.
    parts = []
    for f in sorted(os.listdir(args.out)):
        if f.endswith(".json"):
            rec = json.load(open(os.path.join(args.out, f)))
            parts.append(case_summary(f[:-5], rec))
    with open(os.path.join(args.out, "summary.md"), "w") as f:
        f.write(f"# MOD-181 T1 ACP probes: {args.label}\n\n" + "\n".join(parts))
    if failed:
        sys.exit("acp.py: protocol failure in: " + "; ".join(failed))


def main():
    ap = argparse.ArgumentParser()
    sub = ap.add_subparsers(dest="cmd", required=True)
    r = sub.add_parser("run", help="run cases (the default subcommand)")
    r.add_argument("--adapter", required=True, help="npm --prefix dir holding the adapter")
    r.add_argument("--node", help=f"node binary (default: `node` on PATH, then {DEFAULT_NODE})")
    r.add_argument("--label", required=True)
    r.add_argument("--out", required=True)
    r.add_argument("--case", action="append", choices=sorted(CASES))
    r.add_argument("--no-wrap", action="store_true")
    r.add_argument("--mode", help="session/set_mode before the prompt, as htui's pinned mode does")
    r.add_argument("--summary-only", action="store_true", help="rebuild summary.md from --out")
    r.add_argument("--model", help="session/set_config_option model value (S5 thrift), e.g. haiku")
    st = sub.add_parser("setup", help="download Node (SHA-256 checked) and npm-install the adapter")
    st.add_argument("--node-dir", help="fresh empty dir to unpack Node into")
    st.add_argument("--node-version", default="22", help="`22` (latest 22.x) or an exact `v22.x.y`")
    st.add_argument("--dl", help=f"fresh empty download dir (default: a new one under {DL})")
    st.add_argument("--node", help="reuse this node binary instead of downloading one")
    st.add_argument("--prefix", required=True, help="fresh empty npm --prefix for the adapter")
    st.add_argument("--adapter-version", required=True, help="e.g. 0.75.0, or latest")
    argv = sys.argv[1:]
    if not argv or argv[0] not in ("run", "setup", "-h", "--help"):
        argv = ["run"] + argv
    args = ap.parse_args(argv)
    setup(args) if args.cmd == "setup" else run(args)


if __name__ == "__main__":
    main()
