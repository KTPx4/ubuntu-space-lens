//! `slens dev`, the dev MCP tools and the dev REST routes against a fixture root.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

struct Fx {
    _dir: tempfile::TempDir,
    root: PathBuf,
    sock: PathBuf,
    home: PathBuf,
}

fn write(p: &Path, n: usize) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, vec![1u8; n]).unwrap();
}

fn fixture() -> Fx {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    slens_core::testkit::build_fixture(&root).unwrap();
    let home = std::fs::canonicalize(root.join("home/user")).unwrap();
    write(&home.join("code/web/package.json"), 10);
    write(&home.join("code/web/package-lock.json"), 10);
    write(&home.join("code/web/node_modules/a/index.js"), 120_000);
    write(&home.join("code/web/dist/app.js"), 20_000);
    write(&home.join("code/rs/Cargo.toml"), 10);
    write(&home.join("code/rs/target/debug/app"), 80_000);
    let sock = dir.path().join("slens.sock");
    let fx = Fx { _dir: dir, root, sock, home };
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

fn artifact(l: &Value, name: &str) -> Value {
    l["data"]["projects"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|p| p["artifacts"].as_array().unwrap().clone())
        .find(|a| a["name"] == name)
        .unwrap()
}

#[test]
fn dev_cli_commands() {
    let fx = fixture();
    let l = json_of(&fx, &["dev", "list"]);
    assert_eq!(l["data"]["projects_total"], 2, "{l}");
    assert_eq!(l["meta"]["stale"], false);
    let web = l["data"]["projects"][0].clone();
    assert!(web["path"].as_str().unwrap().ends_with("code/web"));
    assert_eq!(web["active"], true, "just created = recent");
    assert_eq!(artifact(&l, "dist")["confidence"], "medium");
    assert_eq!(json_of(&fx, &["dev", "list", "--stack", "rust"])["data"]["projects"].as_array().unwrap().len(), 1);
    let (c, out, _) = run(&fx, &["dev", "list"]);
    assert!(c == 0 && out.contains("PROJECT") && out.contains("~/code/web"), "{out}");

    let path = fx.home.join("code/web").to_string_lossy().into_owned();
    let one = json_of(&fx, &["dev", "show", &path]);
    assert_eq!(one["data"]["id"], web["id"]);
    assert!(one["data"]["artifacts"][0]["paths"].is_array());
    let (c, out, _) = run(&fx, &["dev", "show", web["id"].as_str().unwrap()]);
    assert!(c == 0 && out.contains("node_modules") && out.contains("npm install"), "{out}");

    // Active project: nothing selected by default (usage error, exit 2).
    let (c, _, err) = run(&fx, &["dev", "clean", web["id"].as_str().unwrap(), "--json"]);
    assert_eq!(c, 2, "{err}");
    // Explicit folder: a plan; not executable before a human approves it.
    let nm = artifact(&l, "node_modules")["id"].as_str().unwrap().to_string();
    let p = json_of(&fx, &["dev", "clean", "--artifacts", &nm]);
    assert_eq!(p["kind"], "dev_clean");
    assert_eq!(p["steps"][0]["action"], "delete_dev_artifacts");
    let (c, _, _) = run(&fx, &["plan", "apply", p["id"].as_str().unwrap(), "--json"]);
    assert_eq!(c, 5, "not approved");
    let dry = json_of(&fx, &["dev", "clean", "--artifacts", &nm, "--dry-run"]);
    assert!(dry["result"]["steps"][0]["message"].as_str().unwrap().contains("dry-run"), "{dry}");
    assert!(fx.home.join("code/web/node_modules").exists());

    let o = json_of(&fx, &["dev", "open", web["id"].as_str().unwrap(), "--dry-run"]);
    assert_eq!(o["opened"], false);
    assert!(json_of(&fx, &["refresh", "--scope", "dev", "--wait"])["dev_projects"].as_u64().is_some());
    let s = json_of(&fx, &["schema", "--kind", "openapi"]);
    assert!(s["paths"]["/v1/dev/projects"].is_object() && s["components"]["schemas"]["DevProject"].is_object());
    let (c, _, _) = run(&fx, &["dev", "show", "dp_000000000000"]);
    assert_eq!(c, 3);
}

fn rest(sock: &Path, method: &str, path: &str, body: Option<Value>, hdr: &[(&str, &str)]) -> (u16, Value) {
    let b = body.map(|v| serde_json::to_vec(&v).unwrap());
    let r = slens_core::client::request(sock, method, path, b.as_deref(), hdr, Duration::from_secs(60)).unwrap();
    (r.status, serde_json::from_slice(&r.body).unwrap_or(Value::Null))
}

#[test]
fn dev_rest_and_mcp() {
    let fx = fixture();
    let mut d = cmd(&fx).args(["daemon", "--no-tracker"]).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let t = Instant::now();
    while !slens_core::client::daemon_alive(&fx.sock) {
        assert!(t.elapsed() < Duration::from_secs(10), "daemon did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    let (c, l) = rest(&fx.sock, "GET", "/v1/dev/projects?sort=name&limit=1", None, &[]);
    assert_eq!(c, 200, "{l}");
    assert_eq!(l["meta"]["total"], 2);
    assert_eq!(l["meta"]["returned"], 1);
    let (c, _) = rest(&fx.sock, "GET", "/v1/dev/projects?sort=nope", None, &[]);
    assert_eq!(c, 400);
    let (c, all) = rest(&fx.sock, "GET", "/v1/dev/projects", None, &[]);
    assert_eq!(c, 200);
    let nm = artifact(&all, "node_modules")["id"].as_str().unwrap().to_string();
    let (c, one) = rest(&fx.sock, "GET", &format!("/v1/dev/projects/{nm}"), None, &[]);
    assert_eq!(c, 200);
    assert!(one["data"]["path"].as_str().unwrap().ends_with("code/web"));
    let (c, o) = rest(&fx.sock, "POST", &format!("/v1/dev/projects/{nm}/open?dry_run=true"), Some(json!({})), &[]);
    assert_eq!(c, 200, "{o}");
    assert!(o["path"].as_str().unwrap().ends_with("code/web/node_modules"));

    let (c, p) = rest(&fx.sock, "POST", "/v1/plans", Some(json!({ "kind": "dev_clean", "artifact_ids": [nm] })), &[]);
    assert_eq!(c, 200, "{p}");
    let pid = p["id"].as_str().unwrap().to_string();
    let (c, _) = rest(&fx.sock, "POST", &format!("/v1/plans/{pid}/approve"), Some(json!({})), &[]);
    assert_eq!(c, 403, "socket clients cannot approve");
    let env = slens_core::env::Env::detect(slens_core::env::EnvOverrides {
        root: Some(fx.root.clone()),
        socket: Some(fx.sock.clone()),
        ..Default::default()
    });
    let key = slens_core::tokens::gui_key(&env).unwrap();
    let gui = [("X-Slens-Gui-Key", key.as_str())];
    let (c, v) = rest(&fx.sock, "POST", &format!("/v1/plans/{pid}/approve"), Some(json!({})), &gui);
    assert_eq!(c, 200, "{v}");
    let (c, v) = rest(&fx.sock, "POST", &format!("/v1/plans/{pid}/execute"), Some(json!({})), &gui);
    assert_eq!(c, 200, "{v}");
    assert_eq!(v["status"], "done", "{v}");
    assert!(v["result"]["freed_bytes_measured"].as_u64().unwrap() >= 120_000, "{v}");
    assert!(!fx.home.join("code/web/node_modules").exists());
    assert!(fx.home.join("code/web/dist/app.js").exists() && fx.home.join("code/rs/target").exists());
    d.kill().unwrap();
    let _ = d.wait();

    // MCP: read + propose tools; no execute without the scope.
    let mut child = cmd(&fx)
        .args(["mcp", "--scopes", "read,propose", "--client", "t"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut id = 0;
    let mut req = |method: &str, params: Value| -> Value {
        id += 1;
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(stdin, "{}", json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })).unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        serde_json::from_str::<Value>(&line).unwrap()["result"].clone()
    };
    req("initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } }));
    let tools = req("tools/list", json!({}));
    let names: Vec<String> = tools["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap().to_string()).collect();
    assert!(names.contains(&"list_dev_projects".to_string()) && names.contains(&"create_dev_clean_plan".to_string()));
    let l = req("tools/call", json!({ "name": "list_dev_projects", "arguments": { "stack": "rust" } }));
    assert_eq!(l["isError"], false, "{l}");
    let rs = &l["structuredContent"]["data"]["projects"][0];
    assert!(rs["path"].as_str().unwrap().ends_with("code/rs"));
    let target = rs["artifacts"][0]["id"].as_str().unwrap().to_string();
    let p = req("tools/call", json!({ "name": "create_dev_clean_plan", "arguments": { "artifact_ids": [target] } }));
    assert_eq!(p["isError"], false, "{p}");
    assert!(p["structuredContent"]["next_step"].as_str().unwrap().contains("approve"));
    let bad = req("tools/call", json!({ "name": "create_dev_clean_plan", "arguments": {} }));
    assert_eq!(bad["isError"], true);
    drop(child.stdin.take());
    let _ = child.wait();
}
