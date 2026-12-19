#!/usr/bin/env python3
"""Minimal MCP stdio client used by tests. Logs every request/response.

Usage:
  mcp_client.py --log LOG --steps STEPS.json -- slens mcp --scopes read,propose
STEPS.json: [{"tool": "get_overview", "args": {}}, {"method": "resources/read", "params": {...}}, ...]
A step may contain "save": "name" to store structuredContent for later steps, and
args values like "$name.id" are substituted from saved results.
Prints a JSON summary of each call (tool, isError, ms) on stdout.
"""
import argparse
import json
import subprocess
import sys
import time


def subst(v, saved):
    if isinstance(v, str) and v.startswith("$") and "." in v:
        name, key = v[1:].split(".", 1)
        cur = saved.get(name, {})
        for k in key.split("."):
            cur = cur[int(k)] if isinstance(cur, list) else cur.get(k)
        return cur
    if isinstance(v, dict):
        return {k: subst(x, saved) for k, x in v.items()}
    if isinstance(v, list):
        return [subst(x, saved) for x in v]
    return v


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--log", required=True)
    ap.add_argument("--steps", required=True)
    ap.add_argument("cmd", nargs=argparse.REMAINDER)
    a = ap.parse_args()
    cmd = a.cmd[1:] if a.cmd and a.cmd[0] == "--" else a.cmd
    steps = json.load(open(a.steps))
    p = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True, bufsize=1)
    log = open(a.log, "a")
    saved = {}
    rid = 0
    summary = []

    def rpc(method, params, notify=False):
        nonlocal rid
        msg = {"jsonrpc": "2.0", "method": method, "params": params}
        if not notify:
            rid += 1
            msg["id"] = rid
        line = json.dumps(msg)
        log.write(f">>> {line}\n")
        p.stdin.write(line + "\n")
        p.stdin.flush()
        if notify:
            return None
        resp = p.stdout.readline()
        log.write(f"<<< {resp}")
        log.flush()
        return json.loads(resp)

    t = time.time()
    init = rpc("initialize", {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "test-agent", "version": "1.0"}})
    summary.append({"call": "initialize", "ms": round((time.time() - t) * 1000, 1), "protocolVersion": init["result"]["protocolVersion"]})
    rpc("notifications/initialized", {}, notify=True)
    for s in steps:
        t = time.time()
        if "tool" in s:
            r = rpc("tools/call", {"name": s["tool"], "arguments": subst(s.get("args", {}), saved)})
            res = r.get("result", {})
            ms = round((time.time() - t) * 1000, 1)
            if "save" in s:
                saved[s["save"]] = res.get("structuredContent", {})
            summary.append({"call": s["tool"], "ms": ms, "isError": res.get("isError"), "text_chars": len(res.get("content", [{}])[0].get("text", ""))})
        else:
            r = rpc(s["method"], subst(s.get("params", {}), saved))
            ms = round((time.time() - t) * 1000, 1)
            if "save" in s:
                saved[s["save"]] = r.get("result", {})
            summary.append({"call": s["method"], "ms": ms, "error": r.get("error")})
    p.stdin.close()
    p.wait(timeout=10)
    json.dump({"summary": summary, "saved": saved}, sys.stdout, indent=1)
    print()
    return 0


if __name__ == "__main__":
    sys.exit(main())
