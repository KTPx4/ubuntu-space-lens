#!/usr/bin/env python3
"""Generate the endpoint table of docs/API.md from docs/openapi.json.

Usage: gen-api-doc.py docs/openapi.json > docs/API.md.endpoints
"""
import json
import sys

spec = json.load(open(sys.argv[1]))
print("| Method | Path | Parameters | Body | Responses |")
print("|---|---|---|---|---|")
for path, ops in spec["paths"].items():
    for method, op in ops.items():
        params = ", ".join(f"`{p['name']}`" for p in op.get("parameters", []))
        body = ""
        rb = op.get("requestBody", {}).get("content", {}).get("application/json", {}).get("schema", {})
        if "$ref" in rb:
            body = "`" + rb["$ref"].rsplit("/", 1)[-1] + "`"
        elif rb:
            body = rb.get("type", "json")
        resp = []
        for code, r in op.get("responses", {}).items():
            sch = r.get("content", {}).get("application/json", {}).get("schema", {})
            name = sch.get("$ref", "").rsplit("/", 1)[-1] or (sch.get("items", {}).get("$ref", "").rsplit("/", 1)[-1] and "[" + sch["items"]["$ref"].rsplit("/", 1)[-1] + "]")
            desc = r.get("description", "")
            resp.append(f"{code}{' ' + name if name else ''}{' — ' + desc if desc and not name else ''}")
        print(f"| {method.upper()} | `{path}` | {params} | {body} | {'; '.join(resp)} |")
