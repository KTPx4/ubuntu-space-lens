//! SpaceLens GUI backend. The webview never opens network ports: it calls the
//! `api` command, which forwards to the daemon's Unix socket (or, when no
//! daemon runs or the request opens a folder, dispatches the same axum router in-process).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde::Serialize;
use serde_json::{Value, json};
use slens_core::env::{Env, EnvOverrides};
use slens_core::executor::PkexecRunner;
use slens_core::server::{AppState, router};
use slens_core::service::Service;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};
use tower::ServiceExt;

struct Backend {
    env: Env,
    key: String,
    router: axum::Router,
    started: Instant,
}

#[derive(Serialize)]
struct Boot {
    version: String,
    daemon: bool,
    route: Option<String>,
    bench: Option<String>,
    home: String,
    /// Test hook: theme JSON to run through the import flow (SPACELENS_IMPORT_THEME=<file>).
    import_theme_text: Option<String>,
    /// Space-separated CSS feature flags (SPACELENS_FLAGS), used by benchmarks.
    flags: Option<String>,
}

fn timeout_for(method: &str, path: &str) -> Duration {
    if path.ends_with("/execute") {
        Duration::from_secs(1800)
    } else if method == "POST" && path.starts_with("/v1/refresh") {
        Duration::from_secs(900)
    } else {
        Duration::from_secs(60)
    }
}

fn parse_body(status: u16, body: &[u8]) -> Result<Value, Value> {
    let v: Value = serde_json::from_slice(body).unwrap_or_else(|_| json!({ "raw": String::from_utf8_lossy(body) }));
    if status >= 400 {
        let mut e = v;
        if e.get("code").is_none() {
            e = json!({ "code": status, "error": e });
        }
        Err(e)
    } else {
        Ok(v)
    }
}

/// Requests that start a desktop program run in this process, not the daemon (D-40): the GUI has
/// the live session (display, desktop, D-Bus); the daemon has the systemd user env and its cgroup.
fn in_process(method: &str, path: &str) -> bool {
    let p = path.split('?').next().unwrap_or_default();
    method == "POST" && p.starts_with("/v1/apps/") && p.ends_with("/open")
}

#[tauri::command]
async fn api(state: State<'_, Backend>, method: String, path: String, body: Option<Value>) -> Result<Value, Value> {
    let method = method.to_ascii_uppercase();
    if !["GET", "POST", "PUT", "DELETE"].contains(&method.as_str()) {
        return Err(json!({ "code": 400, "error": "bad method" }));
    }
    if !(path.starts_with("/v1/") || path == "/openapi.json") || path.contains(['\r', '\n', ' ']) {
        return Err(json!({ "code": 400, "error": "bad path" }));
    }
    let bytes = match &body {
        Some(Value::String(s)) => Some(s.clone().into_bytes()),
        Some(v) => Some(serde_json::to_vec(v).unwrap_or_default()),
        None => None,
    };
    let sock = state.env.socket.clone();
    let key = state.key.clone();
    let (m2, p2, b2) = (method.clone(), path.clone(), bytes.clone());
    let local = in_process(&method, &path);
    let via_socket = tokio::task::spawn_blocking(move || {
        if local || !sock.exists() {
            return None;
        }
        slens_core::client::request(
            &sock,
            &m2,
            &p2,
            b2.as_deref(),
            &[("X-Slens-Gui-Key", &key), ("X-Slens-Client", "gui")],
            timeout_for(&m2, &p2),
        )
        .ok()
    })
    .await
    .ok()
    .flatten();
    if let Some(r) = via_socket {
        return parse_body(r.status, &r.body);
    }
    // No daemon: same router, in-process.
    let req = axum::http::Request::builder()
        .method(method.as_str())
        .uri(&path)
        .header("x-slens-gui-key", &state.key)
        .header("x-slens-client", "gui")
        .header("content-type", "application/json")
        .body(axum::body::Body::from(bytes.unwrap_or_default()))
        .map_err(|e| json!({ "code": 400, "error": e.to_string() }))?;
    let resp = match state.router.clone().oneshot(req).await {
        Ok(r) => r,
        Err(never) => match never {},
    };
    let status = resp.status().as_u16();
    let body =
        axum::body::to_bytes(resp.into_body(), 64 * 1024 * 1024).await.map_err(|e| json!({ "code": 500, "error": e.to_string() }))?;
    parse_body(status, &body)
}

#[tauri::command]
fn boot(state: State<'_, Backend>) -> Boot {
    let arg = |name: &str| -> Option<String> {
        std::env::args()
            .find_map(|a| a.strip_prefix(&format!("--{name}=")).map(str::to_string))
            .or_else(|| std::env::var(format!("SPACELENS_{}", name.to_ascii_uppercase())).ok())
    };
    Boot {
        version: slens_core::VERSION.into(),
        daemon: slens_core::client::daemon_alive(&state.env.socket),
        route: arg("route"),
        bench: arg("bench"),
        home: state.env.home.to_string_lossy().into_owned(),
        import_theme_text: arg("import_theme").and_then(|p| std::fs::read_to_string(p).ok()).filter(|t| t.len() <= 64 * 1024),
        flags: arg("flags"),
    }
}

/// The current wallpaper, downscaled and pre-blurred (X11/Mutter cannot blur
/// what is behind a window, so the app paints this as its own background).
#[tauri::command]
async fn wallpaper(state: State<'_, Backend>) -> Result<Option<String>, String> {
    let cache = state.env.cache_dir.clone();
    tokio::task::spawn_blocking(move || blurred_wallpaper(&cache)).await.map_err(|e| e.to_string())
}

fn gsettings(schema: &str, key: &str) -> Option<String> {
    let o = std::process::Command::new("gsettings").args(["get", schema, key]).output().ok()?;
    o.status.success().then(|| String::from_utf8_lossy(&o.stdout).trim().trim_matches('\'').to_string())
}

/// Decode `%XX` escapes of a file URI path (UTF-8 aware).
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn wallpaper_path() -> Option<std::path::PathBuf> {
    if let Some(p) = std::env::var_os("SPACELENS_WALLPAPER") {
        return Some(p.into());
    }
    let dark = gsettings("org.gnome.desktop.interface", "color-scheme").is_some_and(|v| v.contains("dark"));
    let uri = if dark { gsettings("org.gnome.desktop.background", "picture-uri-dark") } else { None }
        .filter(|u| !u.is_empty())
        .or_else(|| gsettings("org.gnome.desktop.background", "picture-uri"))?;
    Some(std::path::PathBuf::from(percent_decode(uri.strip_prefix("file://")?)))
}

fn blurred_wallpaper(cache: &std::path::Path) -> Option<String> {
    match try_wallpaper(cache) {
        Ok(v) => Some(v),
        Err(e) => {
            eprintln!("spacelens-gui: wallpaper background unavailable: {e}");
            None
        }
    }
}

fn try_wallpaper(cache: &std::path::Path) -> Result<String, String> {
    use base64::Engine;
    let path = wallpaper_path().ok_or("no wallpaper configured (gsettings)")?;
    let md = std::fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if md.len() > 64 * 1024 * 1024 {
        return Err("wallpaper file larger than 64 MiB".into());
    }
    let mtime = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs()).unwrap_or(0);
    let tag = &slens_core::util::sha256_hex(format!("{}:{mtime}", path.display()).as_bytes())[..16];
    let cached = cache.join(format!("wallpaper-{tag}.jpg"));
    let bytes = match std::fs::read(&cached) {
        Ok(b) => b,
        Err(_) => {
            let img = image::open(&path).map_err(|e| format!("decode {}: {e}", path.display()))?;
            let small = image::imageops::thumbnail(&img, 640, 360);
            let blurred = image::imageops::blur(&small, 10.0);
            let mut out = std::io::Cursor::new(Vec::new());
            image::DynamicImage::ImageRgba8(blurred)
                .to_rgb8()
                .write_to(&mut out, image::ImageFormat::Jpeg)
                .map_err(|e| format!("encode: {e}"))?;
            let b = out.into_inner();
            let _ = std::fs::create_dir_all(cache);
            let _ = std::fs::write(&cached, &b);
            b
        }
    };
    Ok(format!("data:image/jpeg;base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
}

/// Called by the frontend once the first screen is rendered from cache.
#[tauri::command]
fn ready(app: AppHandle, state: State<'_, Backend>, stage: String, rects: Option<Value>) {
    let ms = state.started.elapsed().as_millis();
    eprintln!("spacelens-gui: ready stage={stage} ms={ms}");
    if let Ok(f) = std::env::var("SPACELENS_READY_FILE") {
        let geo = app.get_webview_window("main").and_then(|w| {
            let p = w.outer_position().ok()?;
            let s = w.outer_size().ok()?;
            let ip = w.inner_position().ok()?;
            Some(json!({ "x": p.x, "y": p.y, "w": s.width, "h": s.height, "inner_x": ip.x, "inner_y": ip.y, "scale": w.scale_factor().unwrap_or(1.0) }))
        });
        let _ = std::fs::write(f, json!({ "stage": stage, "ms": ms, "geometry": geo, "rects": rects }).to_string());
    }
}

#[tauri::command]
fn bench_report(report: Value) {
    eprintln!("spacelens-gui: bench {report}");
    if let Ok(f) = std::env::var("SPACELENS_BENCH_OUT") {
        let _ = std::fs::write(f, report.to_string());
    }
}

/// Export a theme JSON to ~/Downloads (the webview cannot trigger downloads).
#[tauri::command]
fn export_theme(state: State<'_, Backend>, id: String, json_text: String) -> Result<String, String> {
    slens_core::theme::validate(&json_text).map_err(|e| e.join("; "))?;
    let safe: String = id.chars().filter(|c| c.is_ascii_alphanumeric() || *c == '-').take(40).collect();
    let dir = state.env.home.join("Downloads");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let p = dir.join(format!("spacelens-theme-{safe}.json"));
    std::fs::write(&p, json_text).map_err(|e| e.to_string())?;
    Ok(p.to_string_lossy().into_owned())
}

/// Saves the "API prompt" markdown to ~/Downloads/spacelens-api-prompt.md.
#[tauri::command]
fn export_prompt(state: State<'_, Backend>, text: String) -> Result<String, String> {
    if text.len() > 256 * 1024 {
        return Err("prompt larger than 256 KiB".into());
    }
    let dir = state.env.home.join("Downloads");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let p = dir.join("spacelens-api-prompt.md");
    std::fs::write(&p, text).map_err(|e| e.to_string())?;
    Ok(p.to_string_lossy().into_owned())
}

fn forward_events(app: AppHandle, env: Env, key: String) {
    std::thread::spawn(move || {
        loop {
            if slens_core::client::daemon_alive(&env.socket) {
                let a = app.clone();
                let _ = slens_core::client::sse(&env.socket, "/v1/events", &[("X-Slens-Gui-Key", &key)], |data| {
                    if let Ok(v) = serde_json::from_str::<Value>(data) {
                        let _ = a.emit("scan-progress", v);
                    }
                    true
                });
            }
            std::thread::sleep(Duration::from_secs(3));
        }
    });
}

fn main() {
    let started = Instant::now();
    // WebKitGTK's DMABUF renderer costs ~0.7 s at startup on X11 here (and shows
    // blank windows on some drivers). Default it off; users can set it to 0.
    if std::env::var_os("WEBKIT_DISABLE_DMABUF_RENDERER").is_none() {
        // SAFETY: called first in main, before any other thread exists.
        unsafe { std::env::set_var("WEBKIT_DISABLE_DMABUF_RENDERER", "1") };
    }
    let env = Env::detect(EnvOverrides::default());
    let _ = env.ensure_dirs();
    let key = slens_core::tokens::gui_key(&env).unwrap_or_default();
    if !slens_core::client::daemon_alive(&env.socket) {
        // Best effort: start the user service; the GUI works without it.
        let _ = std::process::Command::new("systemctl").args(["--user", "start", "--no-block", "slens.service"]).spawn();
    }
    let svc = Service::new(env.clone());
    let r = router(AppState { svc, events: None, require_token: false, runner: Arc::new(PkexecRunner::default()) });
    let (env2, key2) = (env.clone(), key.clone());
    let result = tauri::Builder::default()
        .manage(Backend { env, key, router: r, started })
        .invoke_handler(tauri::generate_handler![api, boot, wallpaper, ready, bench_report, export_theme, export_prompt])
        .setup(move |app| {
            forward_events(app.handle().clone(), env2.clone(), key2.clone());
            Ok(())
        })
        .run(tauri::generate_context!());
    if let Err(e) = result {
        eprintln!("spacelens-gui: {e}");
        std::process::exit(1);
    }
}
