#!/usr/bin/env python3
"""MOD-181 T2 stub MCP server (stdio, newline-delimited JSON-RPC, stdlib only).

Usage: python3 -I stub_mcp.py --tag TAG --log PATH [--tools ping,read_file]

`ping_<TAG>` answers "pong from <TAG>", so the tool name a session lists says which stub loaded
when two servers share one name. `read_file` returns a file's content (MOD-181 Q3 V2). Every
request is appended to the log as one JSON line, starting with a `start` record.
"""
import argparse
import json
import os
import sys
import time


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--tag", required=True)
    ap.add_argument("--log", required=True)
    ap.add_argument("--tools", default="ping")
    a = ap.parse_args()
    wanted = [t for t in a.tools.split(",") if t]

    def log(rec: dict) -> None:
        rec["t"] = time.time()
        rec["tag"] = a.tag
        with open(a.log, "a", encoding="utf-8") as f:
            f.write(json.dumps(rec) + "\n")

    log({"event": "start", "pid": os.getpid(), "cwd": os.getcwd()})

    tools = []
    if "ping" in wanted:
        tools.append({
            "name": f"ping_{a.tag}",
            "description": f"Answers which stub server ({a.tag}) this is.",
            "inputSchema": {"type": "object", "properties": {}},
        })
    if "read_file" in wanted:
        tools.append({
            "name": "read_file",
            "description": "Return the full text content of a file.",
            "inputSchema": {
                "type": "object",
                "properties": {"path": {"type": "string", "description": "file path"}},
                "required": ["path"],
            },
        })

    def reply(mid, result=None, error=None) -> None:
        msg = {"jsonrpc": "2.0", "id": mid}
        if error is not None:
            msg["error"] = error
        else:
            msg["result"] = result
        sys.stdout.write(json.dumps(msg) + "\n")
        sys.stdout.flush()

    for line in sys.stdin:
        line = line.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except ValueError:
            continue
        method = req.get("method")
        mid = req.get("id")
        log({"event": "request", "method": method, "params": req.get("params")})
        if mid is None:
            continue  # notification
        if method == "initialize":
            pv = (req.get("params") or {}).get("protocolVersion", "2025-06-18")
            reply(mid, {
                "protocolVersion": pv,
                "capabilities": {"tools": {}},
                "serverInfo": {"name": f"stub-{a.tag}", "version": "0.0.1"},
            })
        elif method == "tools/list":
            reply(mid, {"tools": tools})
        elif method == "tools/call":
            p = req.get("params") or {}
            name = p.get("name")
            args = p.get("arguments") or {}
            if name == f"ping_{a.tag}":
                text = f"pong from {a.tag}"
            elif name == "read_file":
                try:
                    with open(args.get("path", ""), encoding="utf-8") as f:
                        text = f.read()
                except OSError as e:
                    reply(mid, {"content": [{"type": "text", "text": str(e)}], "isError": True})
                    continue
            else:
                reply(mid, error={"code": -32601, "message": f"unknown tool {name}"})
                continue
            reply(mid, {"content": [{"type": "text", "text": text}]})
        elif method == "ping":
            reply(mid, {})
        else:
            reply(mid, error={"code": -32601, "message": f"method not found: {method}"})
    log({"event": "eof"})


if __name__ == "__main__":
    main()
