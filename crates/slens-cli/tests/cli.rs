//! CLI, REST (daemon over a Unix socket) and MCP tests against a fixture root.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

struct Fx {
    _dir: tempfile::TempDir,
    root: PathBuf,
    sock: PathBuf,
}

fn fixture() -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    slens_core::testkit::build_fixture(&root).unwrap();
    let sock = dir.path().join("slens.sock");
    let fx = Fx { _dir: dir, root, sock };
    let (code, _, err) = run(&fx, &["refresh", "--scope", "all", "--wait", "-q"]);
    assert_eq!(code, 0, "{err}");
    fx
}

fn cmd(fx: &Fx) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_slens"));
    c.env("SLENS_ROOT", &fx.root).env("SLENS_SOCKET", &fx.sock).env_remove("SLENS_DATA_DIR").env("NO_COLOR", "1");
    c
}

fn run(fx: &Fx, args: &[&str]) -> (i32, String, String) {
    let o = cmd(fx).args(args).stdin(Stdio::null()).output().unwrap();
    (o.status.code().unwrap_or(-1), String::from_utf8_lossy(&o.stdout).into_owned(), String::from_utf8_lossy(&o.stderr).into_owned())
}

fn json_of(fx: &Fx, args: &[&str]) -> Value {
    let mut a = args.to_vec();
    a.push("--json");
    let (code, out, err) = run(fx, &a);
    assert_eq!(code, 0, "{args:?} failed: {err}{out}");
    serde_json::from_str(&out).unwrap_or_else(|e| panic!("{args:?}: bad json {e}: {out}"))
}

#[test]
fn every_cli_command() {
    let fx = fixture();
    let st = json_of(&fx, &["status"]);
    assert_eq!(st["meta"]["stale"], false, "{st}");
    assert_eq!(st["data"]["counts"]["apt"], 13);
    let sm = json_of(&fx, &["summary"]);
    assert!(sm["data"]["reclaimable_bytes"].as_u64().unwrap() > 0);
    let (c, md, _) = run(&fx, &["snapshot"]);
    assert_eq!(c, 0);
    assert!(md.starts_with("# SpaceLens snapshot"));
    let sj = json_of(&fx, &["snapshot", "--format", "json"]);
    assert!(sj["top"].is_array());

    let l = json_of(&fx, &["list", "--tag", "gui-app", "--limit", "1"]);
    assert_eq!(l["meta"]["returned"], 1);
    assert!(l["meta"]["next_cursor"].is_string());
    let l2 = json_of(&fx, &["list", "--tag", "gui-app", "--limit", "1", "--cursor", l["meta"]["next_cursor"].as_str().unwrap()]);
    assert_ne!(l["data"][0]["id"], l2["data"][0]["id"]);
    let f = json_of(&fx, &["list", "--source", "apt", "--fields", "id,size_on_disk", "--limit", "500"]);
    assert_eq!(f["meta"]["total"], 13);
    assert_eq!(f["data"][0].as_object().unwrap().len(), 2);
    let g = json_of(&fx, &["get", "apt:bigeditor"]);
    assert_eq!(g["data"]["installed_at_source"], "dpkg_log");
    assert!(g["data"]["last_used_note"].is_string());
    let (c, _, _) = run(&fx, &["get", "apt:does-not-exist"]);
    assert_eq!(c, 3, "not found exit code");
    assert!(json_of(&fx, &["search", "editor"])["data"].as_array().unwrap().iter().any(|a| a["id"] == "apt:bigeditor"));
    for by in ["total", "size", "data", "cache"] {
        json_of(&fx, &["top", "--by", by]);
    }
    json_of(&fx, &["unused", "--days", "30", "--include-unknown"]);
    let o = json_of(&fx, &["orphans"]);
    assert!(o["data"].as_array().unwrap().iter().any(|a| a["id"] == "apt:oldlib0"));
    let r = json_of(&fx, &["reclaimable"]);
    assert!(r["data"]["items"].as_array().unwrap().len() >= 5);
    let u = json_of(&fx, &["updates"]);
    assert_eq!(u["data"]["count"], 1, "scope=all checks updates: {u}");
    json_of(&fx, &["refresh", "--scope", "updates", "--wait"]);
    assert_eq!(json_of(&fx, &["updates"])["data"]["count"], 1);
    json_of(&fx, &["dirs"]);

    json_of(&fx, &["tag", "add", "apt:cowsay", "keep-me"]);
    assert!(json_of(&fx, &["get", "apt:cowsay"])["data"]["tags"].as_array().unwrap().contains(&json!("keep-me")));
    json_of(&fx, &["refresh", "--scope", "apps", "--wait", "--full"]);
    assert!(
        json_of(&fx, &["get", "apt:cowsay"])["data"]["tags"].as_array().unwrap().contains(&json!("keep-me")),
        "user tag survives rescan"
    );
    assert!(json_of(&fx, &["tag", "list"])["user_tags"].as_array().unwrap().contains(&json!("keep-me")));
    json_of(&fx, &["tag", "rm", "apt:cowsay", "keep-me"]);
    let (c, _, _) = run(&fx, &["tag", "add", "apt:cowsay", "orphan"]);
    assert_eq!(c, 2, "auto tag cannot be set");

    // Plans.
    let p = json_of(&fx, &["plan", "create", "cleanup", "--target", "1M", "--strategy", "safe"]);
    let pid = p["id"].as_str().unwrap().to_string();
    assert!(p["est_bytes"].as_u64().unwrap() >= 1024 * 1024);
    assert_eq!(p["status"], "pending");
    assert!(json_of(&fx, &["plan", "list"]).as_array().unwrap().iter().any(|x| x["id"] == pid.as_str()));
    json_of(&fx, &["plan", "show", &pid]);
    let (c, _, err) = run(&fx, &["plan", "apply", &pid]);
    assert_eq!(c, 5, "unapproved plan must not run: {err}");
    let (c, _, _) = run(&fx, &["plan", "approve", &pid]);
    assert_ne!(c, 0, "approval without a TTY must fail");
    let dry = json_of(&fx, &["plan", "apply", &pid, "--dry-run"]);
    assert!(dry["result"]["dry_run"].as_bool().unwrap());
    let (c, _, err) = run(&fx, &["plan", "create", "uninstall", "apt:pop-desktop", "--json"]);
    assert_eq!(c, 4, "protected refusal exit code: {err}");
    let (c, out, _) = run(&fx, &["uninstall", "appimage:does-not-exist", "--dry-run", "--json"]);
    assert!(c == 2 && out.contains("unknown app id"), "{c} {out}");
    let (c, out, _) = run(&fx, &["uninstall", "apt:cowsay", "--dry-run"]);
    assert_eq!(c, 0, "{out}");
    let (c, out, err) = run(&fx, &["uninstall", "apt:cowsay", "--full", "--dry-run", "--json"]);
    assert_eq!(c, 0, "{out}{err}");
    let fp: Value = serde_json::from_str(&out).unwrap();
    assert!(fp["related_items"].as_array().unwrap().iter().any(|i| i["package"] == "libcow1" && i["selected"] == true), "{out}");
    let (c, out, _) = run(&fx, &["uninstall", "apt:cowsay", "--full", "--select", "it_nope", "--dry-run", "--json"]);
    assert_eq!(c, 2, "unknown item id is a bad request: {out}");
    let up = json_of(&fx, &["update", "apt:cowsay", "--dry-run"]);
    assert_eq!(up["kind"], "update");

    // Actions (fixture home only).
    let op = json_of(&fx, &["open", "apt:bigeditor", "--dry-run"]);
    assert!(op["path"].as_str().unwrap().ends_with("/usr/bin"));
    let sc = json_of(&fx, &["shortcut", "add", "apt:bigeditor", "--target", "menu"]);
    assert!(Path::new(sc["path"].as_str().unwrap()).exists());
    json_of(&fx, &["shortcut", "remove", "apt:bigeditor", "--target", "menu"]);
    let (c, _, _) = run(&fx, &["shortcut", "add", "apt:bigeditor", "--target", "dock"]);
    assert_eq!(c, 5, "dock unavailable in fixtures is reported, not crashed");
    json_of(&fx, &["hide", "apt:bigeditor"]);
    json_of(&fx, &["hide", "apt:bigeditor", "--undo"]);

    // Schema, integrate, doctor, themes, tokens, trash, audit, completions, man.
    let s = json_of(&fx, &["schema", "--kind", "openapi"]);
    assert!(s["openapi"].as_str().unwrap().starts_with("3.1"));
    assert!(s["paths"]["/v1/apps"].is_object());
    let m = json_of(&fx, &["schema", "--kind", "mcp"]);
    assert!(m["tools"].as_array().unwrap().len() >= 17);
    assert!(json_of(&fx, &["schema", "--kind", "models"])["App"].is_object());
    let i = json_of(&fx, &["integrate", "generic"]);
    assert_eq!(i["config"]["mcpServers"]["spacelens"]["args"][0], "mcp");
    let (_, out, _) = run(&fx, &["doctor", "--json"]);
    let d: Value = serde_json::from_str(&out).unwrap();
    assert!(d["checks"].as_array().unwrap().len() > 8);
    let themes = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/themes");
    if themes.join("example.json").exists() {
        json_of(&fx, &["theme", "validate", themes.join("example.json").to_str().unwrap()]);
        json_of(&fx, &["theme", "import", themes.join("example.json").to_str().unwrap()]);
        assert!(!json_of(&fx, &["theme", "list"])["themes"].as_array().unwrap().is_empty());
    }
    let bad = fx.root.join("bad-theme.json");
    std::fs::write(&bad, r#"{"id":"X","tokens":{"dark":{"bg":"url(x)"}}}"#).unwrap();
    let (c, out, _) = run(&fx, &["theme", "validate", bad.to_str().unwrap(), "--json"]);
    assert_eq!(c, 4);
    assert!(out.contains("\"valid\":false") || out.contains("\"valid\": false"));
    let t = json_of(&fx, &["token", "create", "ci", "--scopes", "read"]);
    assert!(t["token"].as_str().unwrap().starts_with("slens_"));
    assert_eq!(json_of(&fx, &["token", "list"]).as_array().unwrap().len(), 1);
    let (c, _, _) = run(&fx, &["token", "create", "evil", "--scopes", "approve"]);
    assert_ne!(c, 0);
    run(&fx, &["token", "revoke", "ci"]);
    json_of(&fx, &["trash", "list"]);
    assert!(!json_of(&fx, &["audit"]).as_array().unwrap().is_empty());
    let (c, out, _) = run(&fx, &["completions", "bash"]);
    assert!(c == 0 && out.contains("_slens"));
    let (c, out, _) = run(&fx, &["manpage"]);
    assert!(c == 0 && out.contains(".TH"));
}

fn rest(sock: &Path, method: &str, path: &str, body: Option<Value>, hdr: &[(&str, &str)]) -> (u16, Value) {
    let b = body.map(|v| serde_json::to_vec(&v).unwrap());
    let r = slens_core::client::request(sock, method, path, b.as_deref(), hdr, Duration::from_secs(60)).unwrap();
    (r.status, serde_json::from_slice(&r.body).unwrap_or(Value::Null))
}

#[test]
fn daemon_rest_api() {
    let fx = fixture();
    let mut d = cmd(&fx).args(["daemon", "--no-tracker"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let t = Instant::now();
    while !slens_core::client::daemon_alive(&fx.sock) {
        assert!(t.elapsed() < Duration::from_secs(10), "daemon did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    let (c, v) = rest(&fx.sock, "GET", "/v1/status", None, &[]);
    assert_eq!(c, 200);
    assert_eq!(v["data"]["daemon_running"], true);
    let (c, v) = rest(&fx.sock, "GET", "/v1/apps?tag=gui-app&limit=2&fields=id", None, &[]);
    assert_eq!(c, 200);
    assert_eq!(v["meta"]["returned"], 2);
    let (c, _) = rest(&fx.sock, "GET", "/v1/apps/apt%3Abigeditor", None, &[]);
    assert_eq!(c, 200);
    let (c, _) = rest(&fx.sock, "GET", "/v1/apps/apt%3Anope", None, &[]);
    assert_eq!(c, 404);
    let (c, v) = rest(&fx.sock, "GET", "/openapi.json", None, &[]);
    assert_eq!(c, 200);
    assert!(v["openapi"].as_str().unwrap().starts_with("3.1"));
    let (c, p) = rest(&fx.sock, "POST", "/v1/plans", Some(json!({ "kind": "cleanup", "target_bytes": "1M" })), &[]);
    assert_eq!(c, 200, "{p}");
    let pid = p["id"].as_str().unwrap().to_string();
    // Default socket clients (AI/API) cannot approve or execute.
    let (c, _) = rest(&fx.sock, "POST", &format!("/v1/plans/{pid}/approve"), Some(json!({})), &[]);
    assert_eq!(c, 403);
    let (c, _) = rest(&fx.sock, "POST", &format!("/v1/plans/{pid}/execute"), Some(json!({})), &[]);
    assert_eq!(c, 403);
    let (c, _) = rest(&fx.sock, "PUT", "/v1/settings", Some(serde_json::to_value(slens_core::config::Config::default()).unwrap()), &[]);
    assert_eq!(c, 403);
    let (c, _) = rest(&fx.sock, "GET", "/v1/status", None, &[("Authorization", "Bearer slens_bogus")]);
    assert_eq!(c, 401);
    // The GUI key grants approval.
    let env = slens_core::env::Env::detect(slens_core::env::EnvOverrides {
        root: Some(fx.root.clone()),
        socket: Some(fx.sock.clone()),
        ..Default::default()
    });
    let key = slens_core::tokens::gui_key(&env).unwrap();
    let (c, v) = rest(&fx.sock, "POST", &format!("/v1/plans/{pid}/approve"), Some(json!({})), &[("X-Slens-Gui-Key", &key)]);
    assert_eq!(c, 200, "{v}");
    assert_eq!(v["status"], "approved");
    assert_eq!(v["approval"]["via"], "gui");
    let (c, v) = rest(&fx.sock, "POST", "/v1/refresh", Some(json!({ "scope": "apps", "wait": true })), &[]);
    assert_eq!(c, 200, "{v}");
    assert_eq!(v["finished"], true);
    // Tracker-free daemon RSS stays small.
    let status = std::fs::read_to_string(format!("/proc/{}/status", d.id())).unwrap();
    let rss_kb: u64 = status.lines().find(|l| l.starts_with("VmRSS")).and_then(|l| l.split_whitespace().nth(1)).unwrap().parse().unwrap();
    assert!(rss_kb < 25 * 1024, "daemon RSS {rss_kb} kB");
    d.kill().unwrap();
    let _ = d.wait();
}

struct Mcp {
    child: std::process::Child,
    out: BufReader<std::process::ChildStdout>,
    id: u64,
}

impl Mcp {
    fn start(fx: &Fx, scopes: &str) -> Mcp {
        let mut child = cmd(fx)
            .args(["mcp", "--scopes", scopes, "--client", "test"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let out = BufReader::new(child.stdout.take().unwrap());
        Mcp { child, out, id: 0 }
    }
    fn req(&mut self, method: &str, params: Value) -> Value {
        self.id += 1;
        let msg = json!({ "jsonrpc": "2.0", "id": self.id, "method": method, "params": params });
        let stdin = self.child.stdin.as_mut().unwrap();
        writeln!(stdin, "{msg}").unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        self.out.read_line(&mut line).unwrap();
        let v: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["id"], self.id);
        v
    }
    fn notify(&mut self, method: &str) {
        let stdin = self.child.stdin.as_mut().unwrap();
        writeln!(stdin, "{}", json!({ "jsonrpc": "2.0", "method": method })).unwrap();
    }
    fn tool(&mut self, name: &str, args: Value) -> Value {
        self.req("tools/call", json!({ "name": name, "arguments": args }))["result"].clone()
    }
}

#[test]
fn mcp_session() {
    let fx = fixture();
    let mut m = Mcp::start(&fx, "read,propose,execute");
    let init = m.req(
        "initialize",
        json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test-client", "version": "1" } }),
    );
    assert_eq!(init["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(init["result"]["serverInfo"]["name"], "spacelens");
    m.notify("notifications/initialized");
    let tools = m.req("tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    for want in [
        "get_overview",
        "get_status",
        "list_apps",
        "get_app",
        "search_apps",
        "top_space_users",
        "find_unused",
        "find_orphans",
        "list_reclaimable",
        "check_updates",
        "get_plan",
        "list_plans",
        "refresh",
        "create_cleanup_plan",
        "create_uninstall_plan",
        "create_update_plan",
        "execute_plan",
    ] {
        assert!(names.contains(&want), "missing tool {want}");
    }
    let t = Instant::now();
    let ov = m.tool("get_overview", json!({}));
    let ms = t.elapsed().as_millis();
    assert!(ms < 200, "get_overview took {ms} ms");
    assert!(ov["content"][0]["text"].as_str().unwrap().contains("# SpaceLens snapshot"));
    let top = m.tool("top_space_users", json!({ "limit": 3 }));
    assert_eq!(top["structuredContent"]["data"].as_array().unwrap().len(), 3);
    let plan = m.tool("create_cleanup_plan", json!({ "target_bytes": "1M", "strategy": "safe" }));
    assert_eq!(plan["isError"], false, "{plan}");
    let pid = plan["structuredContent"]["id"].as_str().unwrap().to_string();
    assert!(plan["structuredContent"]["next_step"].as_str().unwrap().contains("approve"));
    let ex = m.tool("execute_plan", json!({ "plan_id": pid }));
    assert_eq!(ex["isError"], true);
    assert!(ex["content"][0]["text"].as_str().unwrap().contains("approved"), "{ex}");
    let full = m.tool("create_uninstall_plan", json!({ "app_ids": ["apt:cowsay"], "full": true }));
    assert_eq!(full["isError"], false, "{full}");
    assert!(full["structuredContent"]["related_items"].as_array().unwrap().iter().any(|i| i["package"] == "libcow1"));
    let blocked = m.tool("create_uninstall_plan", json!({ "app_ids": ["apt:pop-desktop"] }));
    assert_eq!(blocked["isError"], true);
    assert_eq!(blocked["structuredContent"]["code"], 422);
    let res = m.req("resources/read", json!({ "uri": "slens://guide" }));
    assert!(res["result"]["contents"][0]["text"].is_string());
    let pr = m.req("prompts/get", json!({ "name": "free_up_space", "arguments": { "target": "20G" } }));
    assert!(pr["result"]["messages"][0]["content"]["text"].as_str().unwrap().contains("20G"));
    let unknown = m.req("nope/nope", json!({}));
    assert_eq!(unknown["error"]["code"], -32601);
    let disc = m.req("server/discover", json!({ "_meta": { "io.modelcontextprotocol/protocolVersion": "2026-07-28" } }));
    assert_eq!(disc["result"]["resultType"], "complete");
    drop(m.child.stdin.take());
    let _ = m.child.wait();

    // Default scopes: no execute tool at all.
    let mut m2 = Mcp::start(&fx, "read,propose");
    m2.req("initialize", json!({ "protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": { "name": "x", "version": "1" } }));
    let tools = m2.req("tools/list", json!({}));
    assert!(!tools["result"]["tools"].as_array().unwrap().iter().any(|t| t["name"] == "execute_plan"));
    let ex = m2.tool("execute_plan", json!({ "plan_id": pid }));
    assert_eq!(ex["isError"], true);
    assert_eq!(ex["structuredContent"]["code"], 403);
    drop(m2.child.stdin.take());
    let _ = m2.child.wait();
    let (c, _, _) = run(&fx, &["mcp", "--scopes", "read,approve"]);
    assert_ne!(c, 0, "approve scope refused for MCP");
}
