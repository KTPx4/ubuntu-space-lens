//! RAM view through the CLI, MCP and the daemon's REST API. The only process
//! ever stopped is a `sleep` started by this test.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn slens(envs: &[(&str, &Path)]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_slens"));
    c.env("NO_COLOR", "1").env_remove("SLENS_ROOT").stdin(Stdio::null());
    for (k, v) in envs {
        c.env(k, v);
    }
    c
}

fn rest(sock: &Path, method: &str, path: &str, body: Option<Value>, hdr: &[(&str, &str)]) -> (u16, Value) {
    let b = body.map(|v| serde_json::to_vec(&v).unwrap());
    let r = slens_core::client::request(sock, method, path, b.as_deref(), hdr, Duration::from_secs(60)).unwrap();
    (r.status, serde_json::from_slice(&r.body).unwrap_or(Value::Null))
}

#[test]
fn ram_on_a_fixture_cli_mcp_openapi() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("root");
    slens_core::testkit::build_fixture(&root).unwrap();
    let sock = dir.path().join("none.sock");
    let envs = [("SLENS_ROOT", root.as_path()), ("SLENS_SOCKET", sock.as_path())];
    let o = slens(&envs).args(["ram", "totals", "--json"]).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(v["data"]["totals"]["total_bytes"].is_u64());
    assert_eq!(v["meta"]["stale"], false);
    // Stop plans need the live system: refused on a fixture (exit 2 = bad request).
    let o = slens(&envs).args(["ram", "stop", "--pid", "1", "--json"]).output().unwrap();
    assert_eq!(o.status.code(), Some(2), "{}", String::from_utf8_lossy(&o.stdout));
    let o = slens(&envs).args(["schema", "--kind", "openapi"]).output().unwrap();
    let api: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert!(api["paths"]["/v1/ram"]["get"].is_object());
    assert!(api["paths"]["/v1/ram/stop"]["post"].is_object());
    assert!(api["components"]["schemas"]["RamSample"].is_object());
    // MCP: tools are listed by scope and callable.
    let mut child =
        slens(&envs).args(["mcp", "--scopes", "read", "--client", "test"]).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let mut ask = |id: u64, method: &str, params: Value| -> Value {
        let stdin = child.stdin.as_mut().unwrap();
        writeln!(stdin, "{}", json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })).unwrap();
        stdin.flush().unwrap();
        let mut line = String::new();
        out.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };
    ask(1, "initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "t", "version": "1" } }));
    let tools = ask(2, "tools/list", json!({}));
    let names: Vec<&str> = tools["result"]["tools"].as_array().unwrap().iter().filter_map(|t| t["name"].as_str()).collect();
    assert!(names.contains(&"get_ram"));
    assert!(!names.contains(&"create_stop_plan"), "propose tool hidden without the propose scope");
    let r = ask(3, "tools/call", json!({ "name": "get_ram", "arguments": { "view": "totals" } }));
    assert_ne!(r["result"]["isError"], true, "{r}");
    let r = ask(4, "tools/call", json!({ "name": "create_stop_plan", "arguments": { "pids": [1] } }));
    assert!(r["result"]["isError"] == true || r["error"].is_object(), "{r}");
    drop(child.stdin.take());
    let _ = child.wait();
}

/// Live system (the build container): the daemon samples real `/proc`, a
/// stop plan for this test's own `sleep` is approved with the GUI key and run.
#[test]
fn ram_rest_stop_own_child_via_daemon() {
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let sock = dir.path().join("slens.sock");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let envs = [("SLENS_DATA_DIR", data.as_path()), ("SLENS_SOCKET", sock.as_path()), ("SLENS_HOME", home.as_path())];
    let mut d = slens(&envs).args(["daemon", "--no-tracker"]).stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
    let t = Instant::now();
    while !slens_core::client::daemon_alive(&sock) {
        assert!(t.elapsed() < Duration::from_secs(15), "daemon did not start");
        std::thread::sleep(Duration::from_millis(50));
    }
    let mut child = Command::new("sleep").arg("60").spawn().unwrap();
    let pid = child.id();
    std::thread::sleep(Duration::from_millis(100));
    let (c, v) = rest(&sock, "GET", "/v1/ram?view=processes&limit=500", None, &[]);
    assert_eq!(c, 200, "{v}");
    let ps = v["data"]["processes"].as_array().unwrap();
    let me = ps.iter().find(|p| p["pid"] == pid).unwrap_or_else(|| panic!("sleep {pid} not listed"));
    assert_eq!(me["protected"], false, "{me}");
    // The daemon (SpaceLens itself) is protected.
    let dp = ps.iter().find(|p| p["pid"] == d.id()).unwrap();
    assert_eq!(dp["protected"], true);
    assert!(v["data"]["totals"]["used_bytes"].as_u64().unwrap() > 0);
    let (c, e) = rest(&sock, "POST", "/v1/ram/stop", Some(json!({ "pids": [d.id()] })), &[]);
    assert_eq!(c, 422, "{e}");
    let (c, p) = rest(&sock, "POST", "/v1/ram/stop", Some(json!({ "pids": [pid] })), &[]);
    assert_eq!(c, 200, "{p}");
    assert_eq!(p["kind"], "stop");
    let id = p["id"].as_str().unwrap().to_string();
    // AI/API clients cannot approve or execute; the GUI key can.
    let (c, _) = rest(&sock, "POST", &format!("/v1/plans/{id}/approve"), Some(json!({})), &[]);
    assert_eq!(c, 403);
    let env = slens_core::env::Env::detect(slens_core::env::EnvOverrides {
        data_dir: Some(data.clone()),
        socket: Some(sock.clone()),
        home: Some(home.clone()),
        ..Default::default()
    });
    let key = slens_core::tokens::gui_key(&env).unwrap();
    let gui = [("X-Slens-Gui-Key", key.as_str())];
    let (c, v) = rest(&sock, "POST", &format!("/v1/plans/{id}/approve"), Some(json!({})), &gui);
    assert_eq!(c, 200, "{v}");
    assert!(child.try_wait().unwrap().is_none(), "nothing runs before execute");
    let (c, v) = rest(&sock, "POST", &format!("/v1/plans/{id}/execute"), Some(json!({})), &gui);
    assert_eq!(c, 200, "{v}");
    assert_eq!(v["status"], "done", "{v}");
    use std::os::unix::process::ExitStatusExt;
    assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGTERM));
    d.kill().unwrap();
    let _ = d.wait();
}
