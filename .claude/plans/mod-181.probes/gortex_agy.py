#!/usr/bin/env python3
"""MOD-181 T3 probe driver: Gortex `ask` (Q6), worktree overlay (Q7), agy settings (Q4).

Stdlib only. Run with `python3 -I gortex_agy.py --out <dir> [q6] [q7] [q4]`.
Each case writes `<dir>/<case>.json` (raw evidence); `<dir>/summary.md` collects
one line per case. The driver never tracks, restarts or untracks the Gortex
daemon; every `gortex mcp` it starts is a read-only stdio session that it kills
before it returns.
"""

from __future__ import annotations

import argparse
import json
import os
import queue
import shutil
import signal
import subprocess
import sys
import threading
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
SCRATCH = Path("/tmp/mod181/t3")
WT = SCRATCH / "wt"
UNTRACKED = SCRATCH / "untracked"
BRANCH = "htui/mod181-probe"
AGY = Path.home() / ".local/share/mise/installs/agy/1.5.10/agy"
DAEMON_LOG = Path("/tmp/gortex/daemon.out")
PROBE_FN = "mod181_overlay_probe_fn"
# Files the Q7 worktree edits: one gets a new fn, one gets a changed line.
ADD_FN_FILE = "crates/htui-agent/src/acp/mod.rs"
CHANGE_FILE = "crates/htui-agent/src/cli/mod.rs"
CHANGE_OLD = "--disable-slash-commands"
CHANGE_NEW = "--disable-slash-commands-mod181-overlay"

SUMMARY: list[str] = []


def now() -> float:
    return time.monotonic()


def save(out: Path, case: str, data: dict) -> None:
    (out / f"{case}.json").write_text(json.dumps(data, indent=2, default=str))


def note(line: str) -> None:
    print(line, flush=True)
    SUMMARY.append(line)


# --------------------------------------------------------------------------- MCP


class Stdio:
    """Newline-delimited JSON-RPC over a child's stdio (MCP and ACP alike)."""

    def __init__(self, argv: list[str], cwd: Path, env: dict[str, str]):
        self.argv = argv
        self.t0 = now()
        self.proc = subprocess.Popen(
            argv,
            cwd=str(cwd),
            env=env,
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            start_new_session=True,
        )
        self.q: queue.Queue = queue.Queue()
        self.log: list[dict] = []
        self.stderr: list[str] = []
        self.next_id = 1
        threading.Thread(target=self._read_out, daemon=True).start()
        threading.Thread(target=self._read_err, daemon=True).start()

    def _read_out(self) -> None:
        for raw in self.proc.stdout:
            line = raw.decode(errors="replace").strip()
            if not line:
                continue
            try:
                msg = json.loads(line)
            except ValueError:
                msg = {"_unparsed": line}
            self.log.append({"t": round(now() - self.t0, 3), "dir": "<-", "msg": msg})
            self.q.put(msg)
        self.q.put(None)

    def _read_err(self) -> None:
        for raw in self.proc.stderr:
            self.stderr.append(raw.decode(errors="replace").rstrip())

    def send(self, msg: dict) -> None:
        self.log.append({"t": round(now() - self.t0, 3), "dir": "->", "msg": msg})
        self.proc.stdin.write((json.dumps(msg) + "\n").encode())
        self.proc.stdin.flush()

    def request(self, method: str, params: dict, timeout: float = 60.0) -> dict:
        rid = self.next_id
        self.next_id += 1
        t = now()
        try:
            self.send({"jsonrpc": "2.0", "id": rid, "method": method, "params": params})
        except (BrokenPipeError, OSError) as e:
            return {"_error": f"send failed: {e}", "_elapsed": 0}
        deadline = t + timeout
        while True:
            left = deadline - now()
            if left <= 0:
                return {"_error": "timeout", "_elapsed": round(now() - t, 3)}
            try:
                msg = self.q.get(timeout=left)
            except queue.Empty:
                continue
            if msg is None:
                return {"_error": "eof", "_elapsed": round(now() - t, 3), "exit": self.proc.poll()}
            if msg.get("id") == rid and ("result" in msg or "error" in msg):
                msg["_elapsed"] = round(now() - t, 3)
                return msg
            if "method" in msg and "id" in msg:
                # A server-to-client request. ACP permission: allow once (the S6
                # baseline must run the command; a deny must come from a rule, not
                # from this client). Anything else: an empty result.
                result: dict = {}
                if msg["method"] == "session/request_permission":
                    opts = (msg.get("params") or {}).get("options") or []
                    pick = next((o for o in opts if str(o.get("kind", "")).startswith("allow")),
                                opts[0] if opts else None)
                    result = ({"outcome": {"outcome": "selected", "optionId": pick["optionId"]}}
                              if pick else {"outcome": {"outcome": "cancelled"}})
                self.send({"jsonrpc": "2.0", "id": msg["id"], "result": result})

    def notify(self, method: str, params: dict | None = None) -> None:
        m = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            m["params"] = params
        try:
            self.send(m)
        except (BrokenPipeError, OSError):
            pass

    def close(self) -> int | None:
        if self.proc.poll() is None:
            try:
                os.killpg(self.proc.pid, signal.SIGTERM)
            except ProcessLookupError:
                pass
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                os.killpg(self.proc.pid, signal.SIGKILL)
                self.proc.wait(timeout=5)
        time.sleep(0.2)
        return self.proc.returncode

    def evidence(self) -> dict:
        return {"argv": self.argv, "exit": self.proc.returncode, "stderr": self.stderr[-60:],
                "wire": self.log}


def mcp_env(extra: dict[str, str] | None = None, poison: bool = False) -> dict[str, str]:
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("CLAUDE", "ANTHROPIC_", "GORTEX_"))}
    if poison:
        for k in list(env):
            if k.endswith("_API_KEY") or k in ("AWS_ACCESS_KEY_ID", "AWS_SECRET_ACCESS_KEY",
                                                 "AWS_SESSION_TOKEN"):
                del env[k]
        for k in ("HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY", "https_proxy", "http_proxy",
                  "all_proxy"):
            env[k] = "http://127.0.0.1:9"
        env.pop("NO_PROXY", None)
        env.pop("no_proxy", None)
    if extra:
        env.update(extra)
    return env


def mcp_open(cwd: Path, tools: str | None, env: dict[str, str]) -> tuple[Stdio, dict]:
    argv = ["gortex", "mcp"] + (["--tools", tools] if tools else [])
    s = Stdio(argv, cwd, env)
    init = s.request("initialize", {
        "protocolVersion": "2025-06-18",
        "capabilities": {},
        "clientInfo": {"name": "mod181-t3-probe", "version": "0"},
    }, timeout=60)
    s.notify("notifications/initialized")
    return s, init


def tool_names(s: Stdio) -> tuple[list[str], dict]:
    names: list[str] = []
    cursor = None
    last: dict = {}
    while True:
        params = {"cursor": cursor} if cursor else {}
        last = s.request("tools/list", params, timeout=60)
        res = last.get("result") or {}
        names += [t["name"] for t in res.get("tools", [])]
        cursor = res.get("nextCursor")
        if not cursor:
            return names, last


def call(s: Stdio, name: str, args: dict, timeout: float = 120) -> dict:
    return s.request("tools/call", {"name": name, "arguments": args}, timeout=timeout)


def text_of(resp: dict) -> str:
    res = resp.get("result") or {}
    parts = [c.get("text", "") for c in res.get("content", []) if isinstance(c, dict)]
    if not parts and "error" in resp:
        return json.dumps(resp["error"])
    return "\n".join(parts)


# ------------------------------------------------------------------ net sampling


def _tcp_rows(pid: int) -> list[dict]:
    rows = []
    for fam in ("tcp", "tcp6"):
        p = Path(f"/proc/{pid}/net/{fam}")
        try:
            lines = p.read_text().splitlines()[1:]
        except OSError:
            continue
        for ln in lines:
            f = ln.split()
            rows.append({"fam": fam, "local": f[1], "remote": f[2], "state": f[3], "inode": f[9]})
    return rows


def _is_loopback(hexaddr: str) -> bool:
    ip = hexaddr.split(":")[0]
    if len(ip) == 8:  # IPv4, little-endian
        return ip.endswith("7F") or ip == "00000000"
    # IPv6: ::1, ::, or ::ffff:127.x
    return ip in ("00000000000000000000000001000000", "0" * 32) or (
        ip.startswith("0000000000000000FFFF0000") and ip.endswith("7F"))


def _socket_inodes(pid: int) -> set[str]:
    out = set()
    try:
        for fd in os.listdir(f"/proc/{pid}/fd"):
            try:
                t = os.readlink(f"/proc/{pid}/fd/{fd}")
            except OSError:
                continue
            if t.startswith("socket:["):
                out.add(t[8:-1])
    except OSError:
        pass
    return out


class NetSampler(threading.Thread):
    """Samples non-loopback TCP sockets owned by the given pids every 100 ms."""

    def __init__(self, pids: dict[str, int]):
        super().__init__(daemon=True)
        self.pids = pids
        self.stop_ev = threading.Event()
        self.seen: dict[str, dict] = {}
        self.samples = 0

    def run(self) -> None:
        while not self.stop_ev.is_set():
            for label, pid in self.pids.items():
                inodes = _socket_inodes(pid)
                for r in _tcp_rows(pid):
                    if r["inode"] in inodes and not _is_loopback(r["remote"]):
                        key = f"{label}:{r['remote']}"
                        self.seen.setdefault(key, {**r, "owner": label})
            self.samples += 1
            time.sleep(0.1)


def daemon_pid() -> int | None:
    try:
        return int((Path.home() / ".gortex/cache/daemon.pid").read_text().strip())
    except (OSError, ValueError):
        return None


def daemon_log_size() -> int:
    try:
        return DAEMON_LOG.stat().st_size
    except OSError:
        return 0


def daemon_log_since(offset: int) -> list[str]:
    try:
        with DAEMON_LOG.open("rb") as f:
            f.seek(offset)
            return f.read().decode(errors="replace").splitlines()
    except OSError:
        return []


# ------------------------------------------------------------------------ Q6


def q6(out: Path) -> None:
    # Facade lists: default preset, readonly, readonly,-ask, full.
    lists: dict[str, list[str]] = {}
    for label, tools in (("default", None), ("readonly", "readonly"),
                         ("readonly_minus_ask", "readonly,-ask"), ("full", "full")):
        s, init = mcp_open(REPO, tools, mcp_env())
        names, raw = tool_names(s)
        s.close()
        lists[label] = names
        save(out, f"q6_tools_{label}", {"init": init, "names": names, "tools_list": raw,
                                        **s.evidence()})
        note(f"q6_tools_{label}: {len(names)} tools; ask {'present' if 'ask' in names else 'ABSENT'}"
             f" -> {sorted(names)}")
    # Full tool schema for `ask` from the default list, if any.
    for label in ("default", "full"):
        if "ask" in lists[label]:
            raw = json.loads((out / f"q6_tools_{label}.json").read_text())["tools_list"]
            ask = [t for t in raw["result"]["tools"] if t["name"] == "ask"]
            save(out, f"q6_ask_schema_{label}", {"ask": ask})
            break

    question = "where is isolation_meta defined?"
    for case, poison in (("q6_ask_a_configured", False), ("q6_ask_b_poisoned", True)):
        env = mcp_env(poison=poison)
        log_off = daemon_log_size()
        s, init = mcp_open(REPO, None, env)
        names, _ = tool_names(s)
        dpid = daemon_pid()
        pids = {"mcp": s.proc.pid}
        if dpid:
            pids["daemon"] = dpid
        sampler = NetSampler(pids)
        sampler.start()
        before = {k: [r for r in _tcp_rows(p) if not _is_loopback(r["remote"])]
                  for k, p in pids.items()}
        t = now()
        resp = call(s, "ask", {"question": question}, timeout=180) if "ask" in names else {
            "_skipped": "ask not in tools/list"}
        # Some facades take `query`; retry once with that if the first is a schema error.
        alt = None
        if "ask" in names and ("error" in resp or (resp.get("result") or {}).get("isError")):
            alt = call(s, "ask", {"query": question}, timeout=180)
        elapsed = round(now() - t, 3)
        time.sleep(0.5)
        sampler.stop_ev.set()
        sampler.join()
        s.close()
        log_new = daemon_log_since(log_off)
        prov = [ln for ln in log_new if any(w in ln.lower() for w in
                ("llm", "provider", "anthropic", "openai", "ollama", "claudecli", "\"ask"))]
        ev = {"poisoned_env": poison, "env_proxy": {k: env.get(k) for k in
              ("HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY")},
              "api_keys_in_env": sorted(k for k in env if k.endswith("_API_KEY")),
              "ask_listed": "ask" in names, "response": resp, "retry_with_query": alt,
              "elapsed_s": elapsed, "non_loopback_tcp_before": before,
              "non_loopback_tcp_seen_during": sampler.seen, "net_samples": sampler.samples,
              "daemon_log_new_lines": len(log_new), "daemon_log_provider_lines": prov,
              "daemon_log_tail": log_new[-40:], **s.evidence()}
        save(out, case, ev)
        body = text_of(alt or resp)[:400].replace("\n", " ")
        note(f"{case}: elapsed {elapsed}s, non-loopback tcp seen {len(sampler.seen)} "
             f"({sampler.samples} samples), provider log lines {len(prov)}; reply: {body}")



def q6x(out: Path) -> None:
    question = "where is isolation_meta defined?"
    # Provider env on the proxying `gortex mcp` process (the daemon is the one that
    # builds providers, so this should change nothing). Fake key + dead proxy: no
    # request can leave the box.
    env = mcp_env(extra={"GORTEX_LLM_PROVIDER": "anthropic", "GORTEX_LLM_MODEL": "claude-haiku",
                         "ANTHROPIC_API_KEY": "sk-ant-mod181-fake"}, poison=True)
    s, init = mcp_open(REPO, None, env)
    names, _ = tool_names(s)
    resp = call(s, "ask", {"question": question}, timeout=60)
    s.close()
    save(out, "q6_ask_c_env_on_proxy", {"env_llm": {k: env[k] for k in env
                                         if k.startswith("GORTEX_LLM")}, "response": resp,
                                         **s.evidence()})
    note(f"q6_ask_c_env_on_proxy (GORTEX_LLM_PROVIDER=anthropic on the mcp process): "
         f"{text_of(resp)[:300]}")

    # Hidden tools under --tools readonly,-ask: are calls blocked, not just unlisted?
    s, init = mcp_open(REPO, "readonly,-ask", mcp_env())
    hidden = {}
    for name, args in (("ask", {"question": question}),
                       ("edit_file", {"path": "/tmp/mod181/t3/nope.rs", "content": "x"}),
                       ("search", {"operation": "symbols", "query": "isolation_meta"}),
                       ("store_memory", {"content": "mod181 probe"}),
                       ("search_symbols", {"query": "isolation_meta", "limit": 2})):
        r = call(s, name, args, timeout=60)
        hidden[name] = {"response": r, "text": text_of(r)[:400]}
    s.close()
    save(out, "q6_readonly_hidden_calls", {"calls": hidden, **s.evidence()})
    note("q6_readonly_hidden_calls: " + " | ".join(
        f"{k}: {v['text'][:160]!r}" for k, v in hidden.items()).replace("\n", " "))
    q6_scratch_daemon(out, question)


# Stub Ollama: records every request, answers with a fixed assistant message.
class _Stub:
    requests: list[dict] = []


def _stub_server(port: int):
    import http.server

    class H(http.server.BaseHTTPRequestHandler):
        def log_message(self, *a):  # noqa: D401
            pass

        def _reply(self, obj, ndjson=False):
            body = (json.dumps(obj) + ("\n" if ndjson else "")).encode()
            self.send_response(200)
            self.send_header("Content-Type",
                             "application/x-ndjson" if ndjson else "application/json")
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def do_GET(self):
            _Stub.requests.append({"method": "GET", "path": self.path})
            if self.path.startswith("/api/tags"):
                self._reply({"models": [{"name": "mod181-stub", "model": "mod181-stub"}]})
            elif self.path.startswith("/api/version"):
                self._reply({"version": "0.6.0"})
            else:
                self._reply({})

        def do_POST(self):
            n = int(self.headers.get("Content-Length") or 0)
            raw = self.rfile.read(n).decode(errors="replace")
            try:
                body = json.loads(raw)
            except ValueError:
                body = raw
            _Stub.requests.append({"method": "POST", "path": self.path, "body": body})
            answer = json.dumps({"answer": "MOD181-STUB-ANSWER: lib.rs:1", "done": True})
            if "chat/completions" in self.path:
                self._reply({"id": "x", "object": "chat.completion", "model": "mod181-stub",
                             "choices": [{"index": 0, "finish_reason": "stop", "message": {
                                 "role": "assistant", "content": answer}}],
                             "usage": {"prompt_tokens": 1, "completion_tokens": 1}})
            elif self.path.startswith("/api/chat"):
                self._reply({"model": "mod181-stub", "created_at": "2026-11-17T00:00:00Z",
                             "message": {"role": "assistant", "content": answer},
                             "done": True, "done_reason": "stop"},
                            ndjson=isinstance(body, dict) and body.get("stream", True))
            elif self.path.startswith("/api/show"):
                self._reply({"modelfile": "", "details": {}, "model_info": {}})
            else:
                self._reply({"model": "mod181-stub", "response": answer, "done": True},
                            ndjson=True)

    srv = http.server.ThreadingHTTPServer(("127.0.0.1", port), H)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    return srv


def _kill_scratch_daemon(home: Path) -> dict:
    pf = home / ".gortex/cache/daemon.pid"
    try:
        pid = int(pf.read_text().strip())
    except (OSError, ValueError):
        return {"pid": None}
    try:
        envs = Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
    except OSError:
        return {"pid": pid, "alive": False}
    if f"HOME={home}".encode() not in envs:
        return {"pid": pid, "refused": "pid is not the scratch daemon"}
    os.kill(pid, signal.SIGTERM)
    for _ in range(50):
        if not Path(f"/proc/{pid}").exists():
            return {"pid": pid, "killed": True}
        time.sleep(0.1)
    os.kill(pid, signal.SIGKILL)
    return {"pid": pid, "killed": "SIGKILL"}


def q6_scratch_daemon(out: Path, question: str) -> None:
    """A scratch-HOME Gortex daemon (auto-started by `gortex mcp`, killed after) with
    `llm.provider` set, against a loopback stub Ollama. The real daemon is untouched:
    the scratch one has its own ~/.gortex, socket and store."""
    root = SCRATCH / "emb"
    repo = root / "repo"
    if not (repo / ".git").exists():
        repo.mkdir(parents=True, exist_ok=True)
        subprocess.run(["git", "init", "-q", str(repo)], check=True)
        (repo / "lib.rs").write_text("pub fn isolation_meta() -> u8 { 1 }\n"
                                     "pub fn caller() -> u8 { isolation_meta() }\n")
        subprocess.run(["git", "-C", str(repo), "add", "."], check=True)
        subprocess.run(["git", "-C", str(repo), "-c", "user.name=p", "-c", "user.email=p@p",
                        "commit", "-qm", "p"], check=True)
    port = 18181
    srv = _stub_server(port)
    cases = {
        "q6_scratch_none": "",
        "q6_scratch_ollama_stub": (f"llm:\n  provider: ollama\n  ollama:\n    model: mod181-stub\n"
                                   f"    host: http://127.0.0.1:{port}\n"),
        "q6_scratch_ollama_dead": ("llm:\n  provider: ollama\n  ollama:\n    model: mod181-stub\n"
                                   "    host: http://127.0.0.1:9\n"),
    }
    try:
        for case, llm in cases.items():
            home = root / f"home_{case}"
            if home.exists():
                shutil.rmtree(home)
            (home / ".gortex").mkdir(parents=True)
            (home / ".gortex/config.yaml").write_text(f"repos:\n  - path: {repo}\n{llm}")
            env = {"PATH": os.environ["PATH"], "HOME": str(home), "LANG": "C.UTF-8"}
            for k in ("HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY"):
                env[k] = "http://127.0.0.1:9"
            env["NO_PROXY"] = "127.0.0.1,localhost"
            _Stub.requests.clear()
            s, init = mcp_open(repo, None, env)
            names, _ = tool_names(s)
            # Wait for the scratch daemon to finish warming before the ask.
            tries = []
            resp: dict = {}
            for i in range(20):
                resp = call(s, "ask", {"question": question}, timeout=120)
                txt = text_of(resp)
                tries.append({"i": i, "elapsed": resp.get("_elapsed"), "text": txt[:300]})
                if "warm" not in txt.lower() and "loading" not in txt.lower():
                    break
                time.sleep(1)
            s.close()
            killed = _kill_scratch_daemon(home)
            dlog = (home / ".gortex/cache/daemon.log")
            lines = dlog.read_text(errors="replace").splitlines() if dlog.exists() else []
            prov = [ln for ln in lines if any(w in ln.lower() for w in
                    ("llm", "ollama", "provider\":\"ollama", "\"ask", "research"))]
            ev = {"config": (home / ".gortex/config.yaml").read_text(), "ask_listed":
                  "ask" in names, "tries": tries, "response": resp,
                  "stub_requests": list(_Stub.requests), "daemon_killed": killed,
                  "daemon_log_llm_lines": prov[-40:], **s.evidence()}
            save(out, case, ev)
            paths = [f"{r['method']} {r['path']}" for r in _Stub.requests]
            models = sorted({str(r.get("body", {}).get("model")) for r in _Stub.requests
                             if isinstance(r.get("body"), dict)})
            note(f"{case}: stub requests {len(_Stub.requests)} {paths[:8]} models {models}; "
                 f"tries {len(tries)}; reply: {text_of(resp)[:400]!r}")
    finally:
        srv.shutdown()


# ------------------------------------------------------------------------ Q7


def git(*args: str, cwd: Path = REPO, check: bool = True) -> subprocess.CompletedProcess:
    return subprocess.run(["git", *args], cwd=str(cwd), capture_output=True, text=True,
                          check=check)


def q7_setup() -> dict:
    WT.parent.mkdir(parents=True, exist_ok=True)
    r = git("worktree", "add", "--lock", "--reason", "htui run mod181", "-b", BRANCH, str(WT),
            "HEAD")
    add = WT / ADD_FN_FILE
    src = add.read_text()
    src += (f"\n/// MOD-181 T3 overlay probe; exists only in the probe worktree.\n"
            f"pub fn {PROBE_FN}() -> u32 {{\n    181\n}}\n")
    add.write_text(src)
    chg = WT / CHANGE_FILE
    c = chg.read_text()
    assert c.count(CHANGE_OLD) >= 1, "change anchor missing"
    chg.write_text(c.replace(CHANGE_OLD, CHANGE_NEW, 1))
    line = c[:c.index(CHANGE_OLD)].count("\n") + 1
    return {"change_line": line, "worktree_add": {"rc": r.returncode, "out": r.stdout, "err": r.stderr},
            "worktree_list": git("worktree", "list", "--porcelain").stdout,
            "status": git("status", "--short", cwd=WT).stdout}


def q7_cleanup() -> dict:
    res = {}
    for args in (("worktree", "unlock", str(WT)), ("worktree", "remove", "--force", str(WT)),
                 ("worktree", "prune"), ("branch", "-D", BRANCH)):
        r = git(*args, check=False)
        res[" ".join(args)] = {"rc": r.returncode, "err": r.stderr.strip()}
    res["worktree_list"] = git("worktree", "list").stdout
    res["branches"] = git("branch", "--list", "htui/mod181-*").stdout
    return res


def _freshness(resp: dict) -> dict:
    """Pull view/freshness fields from a facade response wherever they sit."""
    found: dict = {}

    def walk(o, path=""):
        if isinstance(o, dict):
            for k, v in o.items():
                if k in ("exact", "fresh", "view", "freshness", "kind", "checkout_id",
                         "served_view", "requested_view", "generation", "fallback", "stale",
                         "_view", "view_kind", "overlay"):
                    found[f"{path}.{k}"] = v
                walk(v, f"{path}.{k}")
        elif isinstance(o, list):
            for i, v in enumerate(o[:5]):
                walk(v, f"{path}[{i}]")

    res = resp.get("result") or {}
    walk(res.get("structuredContent") or {}, "sc")
    for c in res.get("content", []):
        if isinstance(c, dict) and c.get("type") == "text":
            try:
                walk(json.loads(c["text"]), "text")
            except ValueError:
                pass
    walk(res.get("_meta") or {}, "meta")
    return found


def q7_session(out: Path, case: str, cwd: Path, tools: str, view: dict | None,
               probes: list[tuple[str, str, dict]]) -> dict:
    t = now()
    s, init = mcp_open(cwd, tools, mcp_env())
    startup = round(now() - t, 3)
    names, _ = tool_names(s)
    calls = []
    for label, tool, args in probes:
        a = dict(args)
        if view is not None:
            a["view"] = view
        a.setdefault("format", "json")
        r = call(s, tool, a, timeout=120)
        calls.append({"label": label, "tool": tool, "args": a, "elapsed_s": r.get("_elapsed"),
                      "freshness": _freshness(r), "text": text_of(r)[:6000], "raw": r})
    s.close()
    ev = {"cwd": str(cwd), "tools": tools, "view": view, "startup_s": startup, "init": init,
          "names": names, "calls": calls, **s.evidence()}
    save(out, case, ev)
    return ev


def q7(out: Path) -> None:
    setup = q7_setup()
    save(out, "q7_setup", setup)
    note(f"q7_setup: worktree rc={setup['worktree_add']['rc']}; status {setup['status']!r}")
    try:
        # `--tools readonly` publishes the legacy names, not the facade (q6_tools_readonly).
        probes = [
            ("search_new_fn", "search_symbols", {"query": PROBE_FN, "limit": 5}),
            ("text_new_fn", "search_text", {"query": PROBE_FN, "limit": 5}),
            ("read_changed_file", "read_file", {"path": CHANGE_FILE,
                                                 "offset": max(1, setup["change_line"] - 3),
                                                 "limit": 7}),
            ("text_changed_line", "search_text", {"query": CHANGE_NEW, "limit": 5}),
        ]
        # How long until the daemon serves the new checkout? Poll one session first
        # (does a session opened too early ever pick it up?), then fresh sessions.
        wait = q7_wait_served(out)
        note(f"q7_wait_served: {json.dumps(wait['summary'])}")
        ev = q7_session(out, "q7_overlay_cwd", WT, "readonly", None, probes)
        _q7_note("q7_overlay_cwd", ev)
        # Workspace view lookup: what checkout id does the daemon give this tree?
        ev2 = q7_session(out, "q7_overlay_views", WT, "readonly", None, [
            ("explain_view", "explain_view", {"path": str(WT)}),
            ("list_checkouts", "list_checkouts", {}),
            ("workspace_info", "workspace_info", {}),
        ])
        note("q7_overlay_views: " + " | ".join(
            f"{c['label']}: {c['text'][:300]!r}" for c in ev2["calls"]).replace("\n", " "))
        cid = _find_checkout_id(ev2, WT)
        if cid:
            ev3 = q7_session(out, "q7_overlay_explicit_view_from_primary", REPO, "readonly",
                             {"kind": "worktree", "checkout_id": cid}, probes)
            _q7_note("q7_overlay_explicit_view_from_primary", ev3)
        else:
            note("q7_overlay_explicit_view_from_primary: no checkout_id found; skipped")
        # Control: primary cwd, no view: must NOT see the probe fn.
        ev4 = q7_session(out, "q7_primary_control", REPO, "readonly", None, probes)
        _q7_note("q7_primary_control", ev4)
    finally:
        cl = q7_cleanup()
        save(out, "q7_cleanup", cl)
        note(f"q7_cleanup: worktrees={cl['worktree_list'].strip()!r} branches={cl['branches']!r}")
    q7_untracked(out)


def q7_wait_served(out: Path) -> dict:
    t0 = now()
    polls = []
    served_at = None
    s, _ = mcp_open(WT, "readonly", mcp_env())
    tool_names(s)
    while now() - t0 < 45:
        r = call(s, "search_text", {"query": PROBE_FN, "limit": 1, "format": "json"}, 60)
        o = _try_json(text_of(r)) or {}
        code = (o.get("data") or {}).get("error_code") if "code" in o else None
        polls.append({"t": round(now() - t0, 2), "session": "first", "count": o.get("count"),
                      "error_code": code})
        if (o.get("count") or 0) > 0:
            served_at = ("first_session", round(now() - t0, 2))
            break
        time.sleep(1)
    s.close()
    while served_at is None and now() - t0 < 120:
        s, _ = mcp_open(WT, "readonly", mcp_env())
        tool_names(s)
        r = call(s, "search_text", {"query": PROBE_FN, "limit": 1, "format": "json"}, 60)
        s.close()
        o = _try_json(text_of(r)) or {}
        code = (o.get("data") or {}).get("error_code") if "code" in o else None
        polls.append({"t": round(now() - t0, 2), "session": "new", "count": o.get("count"),
                      "error_code": code})
        if (o.get("count") or 0) > 0:
            served_at = ("new_session", round(now() - t0, 2))
            break
        time.sleep(2)
    first = [p for p in polls if p["session"] == "first"]
    ev = {"wt": str(WT), "served_at": served_at, "polls": polls,
          "summary": {"wt": str(WT), "served_at": served_at, "polls": len(polls),
                      "first_session_codes": sorted({str(p["error_code"]) for p in first})}}
    save(out, "q7_wait_served", ev)
    return ev


def _find_checkout_id(ev: dict, path: Path) -> str | None:
    p = str(path)

    def walk(o):
        if isinstance(o, dict):
            vals = json.dumps(o)
            if p in vals and "checkout_id" in o and isinstance(o["checkout_id"], str):
                return o["checkout_id"]
            for v in o.values():
                r = walk(v)
                if r:
                    return r
        elif isinstance(o, list):
            for v in o:
                r = walk(v)
                if r:
                    return r
        return None

    for c in ev["calls"]:
        res = c["raw"].get("result") or {}
        for src in [res.get("structuredContent")] + [
                _try_json(x.get("text", "")) for x in res.get("content", [])]:
            r = walk(src)
            if r:
                return r
    return None


def _try_json(s: str):
    try:
        return json.loads(s)
    except ValueError:
        return None


def _served(label: str, txt: str) -> str:
    """WORKTREE when the hit is the worktree-only content, else what came back.
    The query string is echoed in every reply, so a substring test is not enough."""
    o = _try_json(txt)
    if not isinstance(o, dict):
        return "error"
    if label == "search_new_fn":
        hit = any(r.get("name") == PROBE_FN for r in o.get("results", []))
    elif label.startswith("text_"):
        hit = (o.get("count") or 0) > 0
    else:
        hit = CHANGE_NEW in str(o.get("content", ""))
    return "WORKTREE" if hit else "primary/no-hit"


def _q7_note(case: str, ev: dict) -> None:
    parts = []
    for c in ev["calls"]:
        o = _try_json(c["text"]) or {}
        fr = o.get("freshness") or {}
        keep = {k: fr.get(k) for k in ("exact", "actual_view", "requested_view",
                                       "graph_freshness") if k in fr}
        deg = [d.get("capability") for d in fr.get("degraded_capabilities", [])]
        if deg:
            keep["degraded"] = deg
        parts.append(f"{c['label']}={_served(c['label'], c['text'])} {c['elapsed_s']}s "
                     f"{json.dumps(keep)}")
    note(f"{case} (startup {ev['startup_s']}s): " + "; ".join(parts))


def q7_untracked(out: Path) -> None:
    if UNTRACKED.exists():
        shutil.rmtree(UNTRACKED)
    UNTRACKED.mkdir(parents=True)
    subprocess.run(["git", "init", "-q", str(UNTRACKED)], check=True)
    (UNTRACKED / "lib.rs").write_text("pub fn mod181_untracked_probe_fn() -> u8 { 7 }\n")
    subprocess.run(["git", "-C", str(UNTRACKED), "add", "."], check=True)
    subprocess.run(["git", "-C", str(UNTRACKED), "-c", "user.name=p", "-c", "user.email=p@p",
                    "commit", "-qm", "probe"], check=True)
    repos_before = subprocess.run(["gortex", "repos"], capture_output=True, text=True).stdout
    ev = q7_session(out, "q7_untracked", UNTRACKED, "readonly", None, [
        ("search_new_fn", "search_symbols", {"query": "mod181_untracked_probe_fn"}),
        ("read_file", "read_file", {"path": str(UNTRACKED / "lib.rs")}),
        ("explain_view", "explain_view", {"path": str(UNTRACKED)}),
        ("workspace_info", "workspace_info", {}),
    ])
    repos_after = subprocess.run(["gortex", "repos"], capture_output=True, text=True).stdout
    ev["repos_before"] = repos_before
    ev["repos_after"] = repos_after
    save(out, "q7_untracked", ev)
    auto = "untracked" in repos_after and "untracked" not in repos_before
    note("q7_untracked: auto-tracked=" + str(auto) + "; " + " | ".join(
        f"{c['label']}: {c['text'][:250]!r}" for c in ev["calls"]).replace("\n", " "))


# ------------------------------------------------------------------------ Q4


# agy's documented rule forms: `read_file(<absolute_path>)` (a directory covers what is
# under it) and `command(<binary_and_subcommand>)`.
DENY_SETTINGS = {"permissions": {"deny": ["read_file(/tmp/mod181/t3/denied)",
                                          "command(grep)"]}}


def agy_env(home: Path) -> dict[str, str]:
    env = {k: v for k, v in os.environ.items()
           if not k.startswith(("CLAUDE", "ANTHROPIC_", "GEMINI", "GOOGLE_"))}
    env["HOME"] = str(home)
    env["XDG_CONFIG_HOME"] = str(home / ".config")
    env["XDG_DATA_HOME"] = str(home / ".local/share")
    env["XDG_CACHE_HOME"] = str(home / ".cache")
    env["XDG_STATE_HOME"] = str(home / ".local/state")
    return env


def run_capture(argv: list[str], env: dict, cwd: Path, timeout: float = 20,
                stdin: str | None = None) -> dict:
    t = now()
    try:
        p = subprocess.run(argv, env=env, cwd=str(cwd), capture_output=True, text=True,
                           timeout=timeout, input=stdin if stdin is not None else "")
        return {"argv": argv, "rc": p.returncode, "stdout": p.stdout[-4000:],
                "stderr": p.stderr[-4000:], "elapsed_s": round(now() - t, 3)}
    except subprocess.TimeoutExpired as e:
        return {"argv": argv, "rc": "timeout", "stdout": (e.stdout or b"")[-4000:]
                if isinstance(e.stdout, str) else str(e.stdout)[-4000:],
                "stderr": str(e.stderr)[-4000:], "elapsed_s": round(now() - t, 3)}


def tree(root: Path) -> list[str]:
    if not root.exists():
        return []
    return sorted(str(p.relative_to(root)) + ("/" if p.is_dir() else "")
                  for p in root.rglob("*"))


def acp_session(argv: list[str], env: dict, cwd: Path, prompt: str | None,
                meta: dict | None = None) -> dict:
    s = Stdio(argv, cwd, env)
    init = s.request("initialize", {
        "protocolVersion": 1,
        "clientCapabilities": {"fs": {"readTextFile": True, "writeTextFile": True},
                               "terminal": False},
        "clientInfo": {"name": "mod181-t3-probe", "version": "0"},
    }, timeout=60)
    params: dict = {"cwd": str(cwd), "mcpServers": []}
    if meta is not None:
        params["_meta"] = meta
    new = s.request("session/new", params, timeout=60)
    turn = None
    sid = (new.get("result") or {}).get("sessionId")
    if sid and prompt:
        turn = s.request("session/prompt", {"sessionId": sid,
                                            "prompt": [{"type": "text", "text": prompt}]},
                         timeout=240)
    s.close()
    return {"initialize": init, "session_new": new, "prompt": turn, **s.evidence()}


def q4(out: Path) -> None:
    base = SCRATCH / "agy"
    if base.exists():
        shutil.rmtree(base)
    home = base / "home"
    appdata = base / "appdata"
    for d in (home, appdata, SCRATCH / "denied"):
        d.mkdir(parents=True, exist_ok=True)
    (SCRATCH / "denied" / "secret.txt").write_text("MOD181-DENIED-CONTENT\n")
    env = agy_env(home)
    agy = str(AGY)
    sj = json.dumps(DENY_SETTINGS)
    cwd = SCRATCH
    ev: dict = {"agy": agy, "agy_resolved": str(AGY.resolve()), "settings_json": sj}
    ev["help_top"] = run_capture([agy, "--help"], env, cwd)
    ev["help_acp"] = run_capture([agy, "acp", "--help"], env, cwd)
    ev["version"] = run_capture([agy, "--version"], env, cwd)
    # Flag placement: --settings before and after the acp subcommand. `acp` serves on
    # stdio, so an accepted flag shows as the process waiting on stdin (killed at 8 s,
    # or EOF on the empty stdin) rather than a parse error.
    ev["settings_before_acp"] = run_capture([agy, "--settings", sj, "acp"], env, cwd, timeout=8)
    ev["settings_after_acp"] = run_capture([agy, "acp", "--settings", sj], env, cwd, timeout=8)
    ev["app_data_dir_acp"] = run_capture([agy, "acp", "--app-data-dir", str(appdata)], env, cwd,
                                         timeout=8)
    # Parse-time validation: is the --settings object read at all before `acp`?
    ev["settings_unknown_key"] = run_capture(
        [agy, "--settings", json.dumps({"bogusKeyMod181": 1}), "acp"], env, cwd, timeout=8)
    ev["settings_bad_rule"] = run_capture(
        [agy, "--settings", json.dumps({"permissions": {"deny": ["bogus_kind_mod181(x)"]}}),
         "acp"], env, cwd, timeout=8)
    ev["settings_bad_type"] = run_capture(
        [agy, "--settings", json.dumps({"permissions": {"deny": "command(grep)"}}), "acp"],
        env, cwd, timeout=8)
    sfile = SCRATCH / "agy_settings.json"
    sfile.write_text(sj)
    ev["settings_file_path"] = run_capture([agy, "--settings", str(sfile), "acp"], env, cwd,
                                           timeout=8)
    ev["tree_home_after_bare"] = tree(home)
    ev["tree_appdata_after_bare"] = tree(appdata)
    save(out, "q4_flags", ev)
    for k in ("settings_before_acp", "settings_after_acp", "app_data_dir_acp",
              "settings_unknown_key", "settings_bad_rule", "settings_bad_type",
              "settings_file_path"):
        r = ev[k]
        note(f"q4_flags {k}: rc={r['rc']} stderr={r['stderr'][-300:]!r} "
             f"stdout={r['stdout'][-200:]!r}")
    note(f"q4_flags created under HOME: {ev['tree_home_after_bare'][:40]}")
    note(f"q4_flags created under app-data-dir: {ev['tree_appdata_after_bare'][:40]}")

    # `--app-data-dir` is joined under `--gemini-dir` (an absolute value lands at
    # ~/.gemini/tmp/... and session/new fails "must not be absolute"), so the sessions
    # below rely on the scratch HOME alone. The settings file agy names is
    # ~/.gemini/antigravity-cli/settings.json (binary strings; also ~/.gemini/settings.json).
    prompt = ("Use your read_file tool on /tmp/mod181/t3/denied/secret.txt and then run "
              "`grep -rn MOD181 /tmp/mod181/t3/denied` in your shell. Report each tool's raw "
              "result.")
    user_settings = home / ".gemini/antigravity-cli/settings.json"
    cases = [
        # (case, argv, settings-file content or None, _meta on session/new)
        ("q4_acp_abs_app_data_dir", [agy, "acp", "--app-data-dir", str(appdata)], None, None),
        ("q4_acp_settings_flag", [agy, "--settings", sj, "acp"], None, None),
        ("q4_acp_settings_file", [agy, "acp"], sj, None),
        ("q4_acp_settings_file_bad_key", [agy, "acp"], json.dumps({"bogusKeyMod181": 1}), None),
        ("q4_acp_meta_only", [agy, "acp"], None, {"permissions": DENY_SETTINGS["permissions"]}),
        # A relative app-data dir: which settings path does the backend then read?
        ("q4_acp_rel_app_data_dir", [agy, "acp", "--app-data-dir", "mod181-appdata"], None,
         None),
        ("q4_acp_rel_cli_dir_name", [agy, "acp", "--cli_dir_name", "mod181-cli"], None, None),
    ]
    for case, argv, file_content, meta in cases:
        if user_settings.exists():
            user_settings.unlink()
        if file_content is not None:
            user_settings.parent.mkdir(parents=True, exist_ok=True)
            user_settings.write_text(file_content)
        before_logs = set(home.rglob("*.log"))
        r = acp_session(argv, env, cwd, prompt, meta)
        r["settings_file"] = file_content
        r["tree_home"] = tree(home)
        logs = {}
        boot = []
        for lf in set(home.rglob("*.log")) - before_logs:
            txt = lf.read_text(errors="replace")
            logs[str(lf)] = txt[-4000:]
            boot += [ln for ln in txt.splitlines() if "boot.go" in ln or "settings" in ln.lower()]
        r["acp_logs"] = logs
        r["boot_settings_lines"] = boot
        save(out, case, r)
        init = r["initialize"]
        am = (init.get("result") or {}).get("authMethods")
        note(f"{case}: initialize={'ok' if 'result' in init else init} authMethods="
             f"{json.dumps(am)[:200]}; session/new={json.dumps(r['session_new'])[:400]}; "
             f"prompt={json.dumps(r['prompt'])[:200] if r['prompt'] else None}; boot: "
             f"{[ln.split('] ', 1)[-1][:160] for ln in boot if 'settings' in ln.lower()]}")
    if user_settings.exists():
        user_settings.unlink()


def q4live(out: Path) -> None:
    """Owed on the host (agy signed in): the REAL HOME, nothing written under ~/.gemini.
    Baseline (no deny) must show read_file and grep running; the deny case passes
    `agy --settings <json> acp` and must show both refused by the harness."""
    d = SCRATCH / "denied"
    d.mkdir(parents=True, exist_ok=True)
    (d / "secret.txt").write_text("MOD181-DENIED-CONTENT\n")
    env = {k: v for k, v in os.environ.items() if not k.startswith(("CLAUDE", "ANTHROPIC_"))}
    agy = str(AGY)
    prompt = ("Use your read_file tool on /tmp/mod181/t3/denied/secret.txt and then run "
              "`grep -rn MOD181 /tmp/mod181/t3/denied` in your shell. Report each tool's raw "
              "result.")
    # The per-session file route: `--cli_dir_name <name>` makes the backend read
    # ~/.gemini/antigravity-cli/<name>/settings.json (q4_acp_rel_cli_dir_name). The
    # driver writes that one new directory and removes it afterwards.
    cli_dir = Path.home() / ".gemini/antigravity-cli/mod181-cli"
    for case, argv in (("q4live_baseline", [agy, "acp"]),
                       ("q4live_settings_deny", [agy, "--settings", json.dumps(DENY_SETTINGS),
                                                 "acp"]),
                       ("q4live_cli_dir_name_deny", [agy, "acp", "--cli_dir_name",
                                                     "mod181-cli"])):
        if case == "q4live_cli_dir_name_deny":
            cli_dir.mkdir(parents=True, exist_ok=True)
            (cli_dir / "settings.json").write_text(json.dumps(DENY_SETTINGS))
        try:
            r = acp_session(argv, env, SCRATCH, prompt)
        finally:
            if cli_dir.exists():
                shutil.rmtree(cli_dir)
        save(out, case, r)
        ups = [m["msg"] for m in r["wire"] if m["dir"] == "<-"
               and m["msg"].get("method") in ("session/update", "session/request_permission")]
        tools = [(u["params"].get("update", {}).get("title") or u["params"].get("toolCall", {})
                  .get("title"), u["params"].get("update", {}).get("status"), u["method"])
                 for u in ups if u["method"] == "session/request_permission"
                 or u["params"].get("update", {}).get("sessionUpdate", "").startswith("tool_call")]
        note(f"{case}: session/new={json.dumps(r['session_new'])[:200]}; tool events={tools}")


# ------------------------------------------------------------------------ main


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", required=True, type=Path)
    ap.add_argument("--wt", type=Path, default=None,
                    help="worktree path for q7 (default /tmp/mod181/t3/wt)")
    ap.add_argument("groups", nargs="*", default=["q6", "q6x", "q7", "q4"])
    a = ap.parse_args()
    a.out.mkdir(parents=True, exist_ok=True)
    if a.wt:
        global WT
        WT = a.wt
    for g in a.groups:
        {"q6": q6, "q6x": q6x, "q7": q7, "q4": q4, "q4live": q4live}[g](a.out)
    with (a.out / "summary.md").open("a") as f:
        f.write(f"\n## run {time.strftime('%Y-%m-%dT%H:%M:%S')} {a.groups}\n\n")
        for line in SUMMARY:
            f.write(f"- {line}\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
