//! `slens` — SpaceLens command line: queries (cache-first), refresh, plans,
//! daemon, REST server, MCP server, integration helpers.

mod daemon;
mod dev_cmd;
mod doctor;
mod integrate;
mod mcp;
mod mcp_dev;
mod mcp_ram;
mod output;
mod ram_cmd;
mod tracker;

use anyhow::{Context, Result};
use clap::{Args, CommandFactory, Parser, Subcommand, ValueEnum};
use output::{APP_HEADERS, Out, app_rows, bytes, s};
use serde_json::{Value, json};
use slens_core::env::{Env, EnvOverrides};
use slens_core::executor::PkexecRunner;
use slens_core::planner::{CleanupRequest, SizeArg, UninstallRequest, UpdateRequest};
use slens_core::query::ListQuery;
use slens_core::service::{ApiError, Caller, CreatePlanRequest, RefreshPolicy, RefreshRequest, Service, TagRequest};
use slens_core::tokens::Scope;
use slens_core::util::human_bytes;
use std::io::IsTerminal;
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    name = "slens",
    version,
    about = "SpaceLens: see which apps use your disk, how long since you used them, and remove them safely.",
    long_about = "SpaceLens keeps a cache of installed apps (apt, flatpak, snap, AppImage, manual), their real disk usage, user data and last use.\nQueries read the cache instantly; only `slens refresh` rescans (incrementally).\nAI agents: read ~/.local/share/slens/snapshot.md or use `slens mcp`. See /usr/share/doc/spacelens/AI_GUIDE.md."
)]
struct Cli {
    #[command(flatten)]
    g: Global,
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Args, Clone)]
struct Global {
    /// JSON output (stable, for scripts and AI agents).
    #[arg(long, global = true)]
    json: bool,
    /// Pretty-print JSON even when piped.
    #[arg(long, global = true)]
    pretty: bool,
    /// Comma-separated fields to return (`compact`, `all` or names).
    #[arg(long, global = true)]
    fields: Option<String>,
    /// Page size.
    #[arg(long, global = true)]
    limit: Option<usize>,
    /// Cursor from a previous page (`meta.next_cursor`).
    #[arg(long, global = true)]
    cursor: Option<String>,
    #[arg(long, global = true)]
    no_color: bool,
    /// Refresh policy before answering: never (default), if_stale, always.
    #[arg(long, global = true, value_name = "POLICY")]
    refresh: Option<String>,
    /// System root for scanning (fixtures/tests).
    #[arg(long, global = true, env = "SLENS_ROOT")]
    root: Option<PathBuf>,
    /// Home directory override (fixtures/tests).
    #[arg(long, global = true, env = "SLENS_HOME", hide = true)]
    home: Option<PathBuf>,
    /// Data directory override (default ~/.local/share/slens).
    #[arg(long, global = true, env = "SLENS_DATA_DIR")]
    data_dir: Option<PathBuf>,
    /// Less output on stderr.
    #[arg(long, short, global = true)]
    quiet: bool,
}

#[derive(Subcommand)]
enum Cmd {
    /// Cache freshness, scan times, daemon and tracker state.
    Status,
    /// Live RAM use (apps, processes, units) and stop plans.
    Ram {
        #[command(subcommand)]
        cmd: Option<ram_cmd::RamCmd>,
    },
    /// Totals: disk, apps per source, reclaimable, orphans, unused.
    Summary,
    /// Print the AI snapshot (snapshot.md or snapshot.json).
    Snapshot {
        #[arg(long, default_value = "md")]
        format: String,
    },
    /// List apps with filters.
    List(ListArgs),
    /// Full details of one app (data paths, confidence, protection).
    Get { id: String },
    /// Search by id/name/summary.
    Search { q: String },
    /// Biggest apps.
    Top {
        #[arg(long, default_value = "total")]
        by: String,
        /// Hide libraries, runtimes and system packages.
        #[arg(long)]
        apps_only: bool,
    },
    /// Apps not used for N days.
    Unused {
        #[arg(long)]
        days: Option<u32>,
        /// Include apps whose last use is unknown.
        #[arg(long)]
        include_unknown: bool,
    },
    /// Auto-installed packages nothing depends on (what apt autoremove would remove).
    Orphans,
    /// Space that can be cleaned (caches, journal, old kernels, snap revisions, ...).
    Reclaimable,
    /// Available updates (cached; refresh with `slens refresh --scope updates`).
    Updates,
    /// Largest user data directories and who they belong to.
    Dirs,
    /// Manage your own tags (they survive rescans).
    Tag {
        #[command(subcommand)]
        cmd: TagCmd,
    },
    /// Rescan (incremental). The only command that scans.
    Refresh(RefreshArgs),
    /// Alias for `refresh`.
    Scan(RefreshArgs),
    /// Create, review, approve and apply plans.
    Plan {
        #[command(subcommand)]
        cmd: PlanCmd,
    },
    /// Uninstall completely (purge + autoremove). Always shows a preview first.
    Uninstall {
        ids: Vec<String>,
        /// Also remove user data: backup (undo-able) or delete (permanent).
        #[arg(long, value_name = "MODE", num_args = 0..=1, default_missing_value = "delete")]
        purge_data: Option<String>,
        /// Full uninstall: also list dependencies only this app pulled in and its data in
        /// ~/.config, ~/.local/share, ~/.cache, ~/.var/app, ~/snap. User data is off by default.
        #[arg(long)]
        full: bool,
        /// With --full: exact related item ids that are on (see the plan's related_items).
        #[arg(long, value_delimiter = ',', requires = "full")]
        select: Option<Vec<String>>,
        /// Only simulate.
        #[arg(long)]
        dry_run: bool,
    },
    /// Update one app (or `--all`).
    Update {
        ids: Vec<String>,
        #[arg(long)]
        all: bool,
        #[arg(long)]
        dry_run: bool,
    },
    /// Open the app's folder in the file manager.
    Open {
        id: String,
        #[arg(long)]
        dry_run: bool,
    },
    /// Add or remove a shortcut (desktop, dock, menu).
    Shortcut {
        #[arg(value_parser = ["add", "remove"])]
        action: String,
        id: String,
        #[arg(long, value_enum, default_value = "dock")]
        target: TargetArg,
    },
    /// Hide an app from the app menu (no root; `--undo` to show again).
    Hide {
        id: String,
        #[arg(long)]
        undo: bool,
    },
    /// Background service: keeps the cache fresh, tracks last use, serves REST on the socket.
    Daemon {
        #[arg(long)]
        no_tracker: bool,
    },
    /// MCP server on stdio for AI agents.
    Mcp {
        /// Scopes: read, propose, execute (execute must be enabled explicitly).
        #[arg(long, default_value = "read,propose")]
        scopes: String,
        /// Client name recorded in the audit log.
        #[arg(long, default_value = "agent")]
        client: String,
    },
    /// REST server only (no tracker/inotify). Unix socket by default.
    Serve {
        /// Also listen on TCP (localhost only); a bearer token is required.
        #[arg(long, value_name = "ADDR")]
        tcp: Option<String>,
    },
    /// Print JSON Schemas (models, OpenAPI, MCP tools).
    Schema {
        #[arg(long, value_parser = ["all", "openapi", "mcp", "models"], default_value = "all")]
        kind: String,
    },
    /// Print or write MCP configuration for an AI client.
    Integrate {
        #[arg(value_parser = ["claude-code", "claude-desktop", "cursor", "generic"])]
        client: String,
        /// Write the config file (a .bak copy is kept).
        #[arg(long)]
        write: bool,
        #[arg(long, default_value = "read,propose")]
        scopes: String,
    },
    /// Check the installation.
    Doctor,
    /// One-time setup: enable the user service, first scan, snapshot.
    Setup {
        #[arg(long)]
        no_service: bool,
    },
    /// Validate or import a theme JSON file.
    Theme {
        #[command(subcommand)]
        cmd: ThemeCmd,
    },
    /// API tokens for REST clients.
    Token {
        #[command(subcommand)]
        cmd: TokenCmd,
    },
    /// SpaceLens backups of removed user data (undo).
    Trash {
        #[command(subcommand)]
        cmd: TrashCmd,
    },
    /// Show the audit log.
    Audit {
        #[arg(long, default_value_t = 50)]
        n: usize,
    },
    /// Generate shell completions.
    #[command(hide = true)]
    Completions { shell: clap_complete::Shell },
    /// Generate the man page.
    #[command(hide = true)]
    Manpage,
    /// Build a fake system root for tests and demos (never touches the real system).
    #[command(hide = true)]
    DevFixture { dir: PathBuf },
    /// Dev projects: dependency and build folders (node_modules, target, .venv, build, ...).
    Dev {
        #[command(subcommand)]
        cmd: dev_cmd::DevCmd,
    },
    /// Delete this user's SpaceLens data, config and cache (before uninstalling).
    Reset {
        /// Do it without asking.
        #[arg(long)]
        yes: bool,
    },
}

#[derive(Clone, Copy, ValueEnum)]
enum TargetArg {
    Desktop,
    Dock,
    Menu,
}

#[derive(Args)]
struct ListArgs {
    #[arg(long)]
    q: Option<String>,
    /// Tags, all must match; `!tag` excludes.
    #[arg(long)]
    tag: Option<String>,
    #[arg(long)]
    source: Option<String>,
    #[arg(long)]
    min_size: Option<String>,
    #[arg(long)]
    unused_days: Option<u32>,
    #[arg(long)]
    include_unknown: bool,
    #[arg(long)]
    sort: Option<String>,
    #[arg(long)]
    order: Option<String>,
    #[arg(long)]
    apps_only: bool,
}

#[derive(Args, Clone)]
struct RefreshArgs {
    #[arg(long, default_value = "apps", value_parser = ["apps", "dirs", "updates", "dev", "all"])]
    scope: String,
    /// Wait until the scan finishes.
    #[arg(long)]
    wait: bool,
    /// Re-measure everything (ignore fingerprints).
    #[arg(long)]
    full: bool,
    /// Scan in this process even if the daemon runs (used by the daemon).
    #[arg(long, hide = true)]
    direct: bool,
    /// Emit progress as JSON lines on stdout (used by the daemon).
    #[arg(long, hide = true)]
    progress_json: bool,
}

#[derive(Subcommand)]
enum TagCmd {
    Add { id: String, tag: String },
    Rm { id: String, tag: String },
    List,
}

#[derive(Subcommand)]
enum PlanCmd {
    /// Create a plan: cleanup / uninstall / update.
    Create {
        #[command(subcommand)]
        kind: PlanKindCmd,
    },
    Show {
        id: String,
    },
    List {
        #[arg(long)]
        status: Option<String>,
    },
    /// Approve (interactive terminal only).
    Approve {
        id: String,
    },
    Reject {
        id: String,
    },
    /// Execute an approved plan.
    Apply {
        id: String,
        #[arg(long)]
        dry_run: bool,
    },
}

#[derive(Subcommand)]
enum PlanKindCmd {
    Cleanup {
        /// Bytes to free, e.g. 20G.
        #[arg(long)]
        target: Option<String>,
        #[arg(long, default_value = "safe", value_parser = ["safe", "balanced", "aggressive"])]
        strategy: String,
        /// Explicit app ids instead of automatic selection.
        #[arg(long, value_delimiter = ',')]
        apps: Vec<String>,
    },
    Uninstall {
        ids: Vec<String>,
        #[arg(long, default_value = "none", value_parser = ["none", "backup", "delete"])]
        purge_data: String,
        #[arg(long)]
        no_autoremove: bool,
        /// Full uninstall (see `slens uninstall --help`).
        #[arg(long)]
        full: bool,
        #[arg(long, value_delimiter = ',', requires = "full")]
        select: Option<Vec<String>>,
    },
    Update {
        ids: Vec<String>,
        #[arg(long)]
        all: bool,
    },
}

#[derive(Subcommand)]
enum ThemeCmd {
    Validate { file: PathBuf },
    Import { file: PathBuf },
    List,
}

#[derive(Subcommand)]
enum TokenCmd {
    Create {
        name: String,
        #[arg(long, default_value = "read,propose")]
        scopes: String,
        /// Days until expiry (0 = never).
        #[arg(long, default_value_t = 90)]
        days: u32,
    },
    List,
    Revoke {
        name: String,
    },
}

#[derive(Subcommand)]
enum TrashCmd {
    List,
    Restore {
        name: String,
    },
    /// Delete backups older than N days (0 = all).
    Purge {
        #[arg(long, default_value_t = 0)]
        older_than: u32,
    },
}

pub(crate) struct Ctx {
    pub env: Env,
    pub out: Out,
    pub g: Global,
}

impl Ctx {
    fn svc(&self) -> Service {
        Service::new(self.env.clone())
    }
    fn caller(&self) -> Caller {
        Caller::new("cli", &[Scope::Read, Scope::Propose, Scope::Execute])
    }
    fn policy(&self) -> Result<RefreshPolicy> {
        match &self.g.refresh {
            None => Ok(RefreshPolicy::Never),
            Some(p) => RefreshPolicy::parse(p).context("--refresh must be never, if_stale or always"),
        }
    }
}

/// Exit codes: 0 ok, 1 error, 2 usage, 3 not found, 4 refused (protected/forbidden), 5 conflict (not approved).
fn exit_code(e: &ApiError) -> i32 {
    match e.code {
        404 => 3,
        403 | 422 => 4,
        409 => 5,
        400 => 2,
        _ => 1,
    }
}

fn main() {
    let cli = Cli::parse();
    let env =
        Env::detect(EnvOverrides { root: cli.g.root.clone(), home: cli.g.home.clone(), data_dir: cli.g.data_dir.clone(), socket: None });
    let ctx = Ctx { env, out: Out::new(cli.g.json, cli.g.no_color, cli.g.pretty), g: cli.g.clone() };
    let code = match run(&ctx, cli.cmd) {
        Ok(c) => c,
        Err(e) => {
            if let Some(api) = e.downcast_ref::<ApiError>() {
                if ctx.out.json {
                    ctx.out.print_json(&serde_json::to_value(api).unwrap_or(Value::Null));
                } else {
                    eprintln!("slens: {api}");
                }
                exit_code(api)
            } else {
                if ctx.out.json {
                    ctx.out.print_json(&json!({ "code": 500, "error": format!("{e:#}") }));
                } else {
                    eprintln!("slens: {e:#}");
                }
                1
            }
        }
    };
    std::process::exit(code);
}

fn api<T>(r: Result<T, ApiError>) -> Result<T> {
    r.map_err(anyhow::Error::new)
}

fn warn_meta(ctx: &Ctx, meta: &Value) {
    if ctx.g.quiet || ctx.out.json {
        return;
    }
    if let Some(w) = meta.get("warning").and_then(Value::as_str) {
        eprintln!("{}", ctx.out.warn(&format!("note: {w}")));
    }
    if let Some(c) = meta.get("next_cursor").and_then(Value::as_str) {
        eprintln!("{}", ctx.out.dim(&format!("more: --cursor {c} (total {})", meta.get("total").and_then(Value::as_u64).unwrap_or(0))));
    }
}

fn print_apps(ctx: &Ctx, env: &Value) {
    if ctx.out.json {
        ctx.out.print_json(env);
        return;
    }
    let items = env.get("data").and_then(Value::as_array).cloned().unwrap_or_default();
    ctx.out.table(APP_HEADERS, &app_rows(&items), &[2, 3, 4]);
    warn_meta(ctx, &env["meta"]);
}

fn list_query(ctx: &Ctx) -> ListQuery {
    ListQuery { limit: ctx.g.limit, cursor: ctx.g.cursor.clone(), fields: ctx.g.fields.clone(), ..Default::default() }
}

fn run(ctx: &Ctx, cmd: Cmd) -> Result<i32> {
    let svc = ctx.svc();
    let caller = ctx.caller();
    match cmd {
        Cmd::Status => {
            let st = api(svc.status())?;
            let v = serde_json::to_value(&st)?;
            if ctx.out.json {
                ctx.out.print_json(&v);
            } else {
                let d = &v["data"];
                let m = &v["meta"];
                println!("{} {}", ctx.out.bold("SpaceLens"), s(d, "version"));
                println!(
                    "cache:    {} (as of {}, {})",
                    if m["stale"].as_bool().unwrap_or(true) { ctx.out.warn("STALE") } else { ctx.out.good("fresh") },
                    s(m, "as_of"),
                    output::ago(m, "as_of")
                );
                for r in m["stale_reasons"].as_array().into_iter().flatten() {
                    println!("          - {}", r.as_str().unwrap_or(""));
                }
                println!(
                    "daemon:   {}{}",
                    if d["daemon_running"].as_bool().unwrap_or(false) { ctx.out.good("running") } else { ctx.out.warn("not running") },
                    if d["scanning"].as_bool().unwrap_or(false) { " (scanning)" } else { "" }
                );
                println!(
                    "tracker:  {} since {}",
                    if d["tracker"]["enabled"].as_bool().unwrap_or(false) { "on" } else { "off" },
                    s(&d["tracker"], "tracking_since")
                );
                println!(
                    "apps:     {}",
                    d["counts"]
                        .as_object()
                        .map(|o| o.iter().map(|(k, v)| format!("{k} {v}")).collect::<Vec<_>>().join(", "))
                        .unwrap_or_default()
                );
                println!(
                    "disk /:   {} used of {} ({}%), {} free",
                    bytes(&d["disk"], "used_bytes"),
                    bytes(&d["disk"], "total_bytes"),
                    d["disk"]["used_percent"],
                    bytes(&d["disk"], "avail_bytes")
                );
                println!("db:       {}", s(d, "db_path"));
                println!("snapshot: {}", s(d, "snapshot_path"));
            }
            Ok(0)
        }
        Cmd::Summary => {
            let r = api(svc.summary(ctx.policy()?, &caller))?;
            let v = serde_json::to_value(&r)?;
            if ctx.out.json {
                ctx.out.print_json(&v);
            } else {
                let d = &v["data"];
                println!(
                    "Disk /: {} used, {} free ({}%)",
                    bytes(&d["disk"], "used_bytes"),
                    bytes(&d["disk"], "avail_bytes"),
                    d["disk"]["used_percent"]
                );
                for (k, c) in d["counts"].as_object().into_iter().flatten() {
                    println!("  {k:<9} {c:>5} apps  {:>10}", human_bytes(d["bytes_by_source"][k].as_u64().unwrap_or(0)));
                }
                println!("User data {}, caches {}", bytes(d, "user_data_bytes"), bytes(d, "cache_bytes"));
                println!(
                    "Reclaimable {} · orphans {} ({}) · unused {} apps ({}) · updates {}",
                    bytes(d, "reclaimable_bytes"),
                    d["orphans"],
                    bytes(d, "orphan_bytes"),
                    d["unused"],
                    bytes(d, "unused_bytes"),
                    d["updates"]
                );
                warn_meta(ctx, &v["meta"]);
            }
            Ok(0)
        }
        Cmd::Snapshot { format } => {
            let v = api(svc.overview(&format, &caller))?;
            if format == "json" {
                ctx.out.print_json(&v["data"]);
            } else if ctx.out.json {
                ctx.out.print_json(&v);
            } else {
                print!("{}", v["data"]["snapshot"].as_str().unwrap_or(""));
            }
            Ok(0)
        }
        Cmd::List(a) => {
            let q = ListQuery {
                q: a.q,
                tag: a.tag,
                source: a.source,
                min_size: a.min_size,
                unused_days: a.unused_days,
                include_unknown: Some(a.include_unknown),
                sort: a.sort,
                order: a.order,
                apps_only: Some(a.apps_only),
                ..list_query(ctx)
            };
            let r = api(svc.list(&q, ctx.policy()?, &caller))?;
            print_apps(ctx, &serde_json::to_value(&r)?);
            Ok(0)
        }
        Cmd::Get { id } => {
            let r = api(svc.get(&id, ctx.g.fields.as_deref(), &caller))?;
            let v = serde_json::to_value(&r)?;
            if ctx.out.json {
                ctx.out.print_json(&v);
            } else {
                print_app_detail(ctx, &v["data"]);
                warn_meta(ctx, &v["meta"]);
            }
            Ok(0)
        }
        Cmd::Search { q } => {
            let r = api(svc.search(&q, ctx.g.limit, ctx.g.fields.as_deref(), &caller))?;
            print_apps(ctx, &serde_json::to_value(&r)?);
            Ok(0)
        }
        Cmd::Top { by, apps_only } => {
            let r = api(svc.top(&by, ctx.g.limit, apps_only, ctx.g.fields.as_deref(), &caller))?;
            print_apps(ctx, &serde_json::to_value(&r)?);
            Ok(0)
        }
        Cmd::Unused { days, include_unknown } => {
            let r = api(svc.unused(days, ctx.g.limit, include_unknown, ctx.g.fields.as_deref(), &caller))?;
            print_apps(ctx, &serde_json::to_value(&r)?);
            Ok(0)
        }
        Cmd::Orphans => {
            let r = api(svc.orphans(ctx.g.limit, ctx.g.fields.as_deref(), &caller))?;
            print_apps(ctx, &serde_json::to_value(&r)?);
            Ok(0)
        }
        Cmd::Reclaimable => {
            let r = api(svc.reclaimable(&caller))?;
            let v = serde_json::to_value(&r)?;
            if ctx.out.json {
                ctx.out.print_json(&v);
            } else {
                let items = v["data"]["items"].as_array().cloned().unwrap_or_default();
                let rows: Vec<Vec<String>> = items
                    .iter()
                    .map(|i| {
                        vec![
                            s(i, "id"),
                            s(i, "title"),
                            format!("{}{}", bytes(i, "bytes"), if i["estimate"].as_bool().unwrap_or(false) { "~" } else { "" }),
                            s(i, "risk"),
                            if i["requires_root"].as_bool().unwrap_or(false) { "root".into() } else { "user".into() },
                        ]
                    })
                    .collect();
                ctx.out.table(&["ID", "WHAT", "BYTES", "RISK", "NEEDS"], &rows, &[2]);
                println!("Total: {}", s(&v["data"], "total_human"));
                warn_meta(ctx, &v["meta"]);
            }
            Ok(0)
        }
        Cmd::Updates => {
            let r = api(svc.updates(&caller))?;
            let v = serde_json::to_value(&r)?;
            if ctx.out.json {
                ctx.out.print_json(&v);
            } else {
                let items = v["data"]["updates"].as_array().cloned().unwrap_or_default();
                let lim = ctx.g.limit.unwrap_or(50);
                let rows: Vec<Vec<String>> =
                    items.iter().take(lim).map(|u| vec![s(u, "app_id"), s(u, "current_version"), s(u, "new_version")]).collect();
                ctx.out.table(&["ID", "CURRENT", "NEW"], &rows, &[]);
                println!("{} update(s), checked {}", items.len(), s(&v["data"], "checked_at"));
                warn_meta(ctx, &v["meta"]);
            }
            Ok(0)
        }
        Cmd::Dirs => {
            let r = api(svc.user_dirs(ctx.g.limit.unwrap_or(30), &caller))?;
            let v = serde_json::to_value(&r)?;
            if ctx.out.json {
                ctx.out.print_json(&v);
            } else {
                let items = v["data"].as_array().cloned().unwrap_or_default();
                let home = ctx.env.home.to_string_lossy().into_owned();
                let rows: Vec<Vec<String>> = items
                    .iter()
                    .map(|d| vec![s(d, "path").replace(&home, "~"), bytes(d, "bytes"), s(d, "kind"), s(d, "app_id"), s(d, "confidence")])
                    .collect();
                ctx.out.table(&["PATH", "BYTES", "KIND", "APP", "CONF"], &rows, &[1]);
            }
            Ok(0)
        }
        Cmd::Tag { cmd } => {
            let v = match cmd {
                TagCmd::Add { id, tag } => api(svc.tag(&id, &TagRequest { tag, action: Some("add".into()) }, &caller))?,
                TagCmd::Rm { id, tag } => api(svc.tag(&id, &TagRequest { tag, action: Some("rm".into()) }, &caller))?,
                TagCmd::List => api(svc.tags_list(&caller))?,
            };
            if ctx.out.json {
                ctx.out.print_json(&v);
            } else if let Some(c) = v.get("counts").and_then(Value::as_object) {
                for (k, n) in c {
                    println!("{k:<20} {n}");
                }
            } else {
                println!("{}", if v["changed"].as_bool().unwrap_or(false) { "ok" } else { "no change" });
            }
            Ok(0)
        }
        Cmd::Refresh(a) | Cmd::Scan(a) => refresh(ctx, &svc, &caller, a),
        Cmd::Dev { cmd } => dev_cmd::run(ctx, &svc, &caller, cmd),
        Cmd::Ram { cmd } => ram_cmd::run(ctx, &svc, &caller, cmd),
        Cmd::Plan { cmd } => plan_cmd(ctx, &svc, &caller, cmd),
        Cmd::Uninstall { ids, purge_data, full, select, dry_run } => {
            let mut u = UninstallRequest { app_ids: ids, purge_data, autoremove: Some(true), ..Default::default() };
            if full {
                u.full = Some(true);
                u.select = select;
                if u.select.is_none() && !dry_run && !ctx.out.json && std::io::stdin().is_terminal() {
                    u.select = Some(pick_related(ctx, &svc, &caller, &u)?);
                }
            }
            interactive_plan(ctx, &svc, &caller, &CreatePlanRequest::Uninstall(u), dry_run)
        }
        Cmd::Update { ids, all, dry_run } => {
            let req = CreatePlanRequest::Update(UpdateRequest { app_ids: Some(ids), all: Some(all) });
            interactive_plan(ctx, &svc, &caller, &req, dry_run)
        }
        Cmd::Open { id, dry_run } => {
            let v = api(svc.open(&id, dry_run, &caller))?;
            if ctx.out.json {
                ctx.out.print_json(&v)
            } else {
                println!("{}", s(&v, "path"))
            }
            Ok(0)
        }
        Cmd::Shortcut { action, id, target } => {
            let t = match target {
                TargetArg::Desktop => slens_core::actions::ShortcutTarget::Desktop,
                TargetArg::Dock => slens_core::actions::ShortcutTarget::Dock,
                TargetArg::Menu => slens_core::actions::ShortcutTarget::Menu,
            };
            let v = api(svc.shortcut(&id, &slens_core::service::ShortcutRequest { action, target: t }, &caller))?;
            if ctx.out.json {
                ctx.out.print_json(&v)
            } else {
                println!("ok: {}", s(&v, "path"))
            }
            Ok(0)
        }
        Cmd::Hide { id, undo } => {
            let v = api(svc.hide(&id, !undo, &caller))?;
            if ctx.out.json {
                ctx.out.print_json(&v)
            } else {
                println!("ok: {}", s(&v, "override"))
            }
            Ok(0)
        }
        Cmd::Daemon { no_tracker } => daemon::run(ctx.env.clone(), !no_tracker).map(|_| 0),
        Cmd::Mcp { scopes, client } => {
            let scopes = Scope::parse_list(&scopes)?;
            if scopes.contains(&Scope::Approve) {
                anyhow::bail!("the approve scope is never available to MCP clients; approval is human-only");
            }
            mcp::run(ctx.env.clone(), scopes, client).map(|_| 0)
        }
        Cmd::Serve { tcp } => daemon::serve_only(ctx.env.clone(), tcp).map(|_| 0),
        Cmd::Schema { kind } => {
            let v = schema(&kind);
            ctx.out.print_json(&v);
            Ok(0)
        }
        Cmd::Integrate { client, write, scopes } => integrate::run(ctx, &client, write, &scopes).map(|_| 0),
        Cmd::Doctor => doctor::run(ctx),
        Cmd::Setup { no_service } => doctor::setup(ctx, no_service),
        Cmd::Theme { cmd } => theme_cmd(ctx, &svc, &caller, cmd),
        Cmd::Token { cmd } => token_cmd(ctx, cmd),
        Cmd::Trash { cmd } => trash_cmd(ctx, cmd),
        Cmd::Audit { n } => {
            let v = svc.audit(n);
            if ctx.out.json {
                ctx.out.print_json(&v);
            } else {
                for e in v.as_array().into_iter().flatten() {
                    println!("{} {:<16} {:<14} {}", s(e, "ts"), s(e, "actor"), s(e, "action"), s(e, "outcome"));
                }
            }
            Ok(0)
        }
        Cmd::Completions { shell } => {
            let mut cmd = Cli::command();
            clap_complete::generate(shell, &mut cmd, "slens", &mut std::io::stdout());
            Ok(0)
        }
        Cmd::Manpage => {
            clap_mangen::Man::new(Cli::command()).render(&mut std::io::stdout())?;
            Ok(0)
        }
        Cmd::Reset { yes } => {
            let dirs = [ctx.env.data_dir.clone(), ctx.env.config_dir.clone(), ctx.env.cache_dir.clone()];
            let existing: Vec<&PathBuf> = dirs.iter().filter(|d| d.exists()).collect();
            if existing.is_empty() {
                println!("nothing to remove");
                return Ok(0);
            }
            for d in &existing {
                println!("will delete {}", d.display());
            }
            if slens_core::client::daemon_alive(&ctx.env.socket) {
                anyhow::bail!("the daemon is running; stop it first: systemctl --user disable --now slens.service");
            }
            if !yes {
                use std::io::Write;
                if !std::io::stdin().is_terminal() {
                    anyhow::bail!("pass --yes to confirm");
                }
                print!("Type 'delete' to confirm: ");
                std::io::stdout().flush()?;
                let mut l = String::new();
                std::io::stdin().read_line(&mut l)?;
                if l.trim() != "delete" {
                    anyhow::bail!("not confirmed");
                }
            }
            for d in existing {
                // Only our own directories (they all end in "slens" or are inside the data dir).
                if d.file_name().is_some_and(|n| n == "slens" || n == "config") {
                    std::fs::remove_dir_all(d)?;
                }
            }
            println!("SpaceLens user data removed");
            Ok(0)
        }
        Cmd::DevFixture { dir } => {
            if dir.exists() && std::fs::read_dir(&dir)?.next().is_some() {
                anyhow::bail!("{} is not empty", dir.display());
            }
            slens_core::testkit::build_fixture(&dir)?;
            println!("fixture root created at {}", dir.display());
            Ok(0)
        }
    }
}

fn print_app_detail(ctx: &Ctx, a: &Value) {
    println!("{}  {}", ctx.out.bold(&s(a, "display_name")), ctx.out.dim(&s(a, "id")));
    println!("{}", s(a, "summary"));
    println!("version   {}   source {}   kind {}", s(a, "version"), s(a, "source"), s(a, "kind"));
    println!(
        "size      files {} · data {} · cache {} · total {}",
        bytes(a, "size_on_disk"),
        bytes(a, "user_data_size"),
        bytes(a, "cache_size"),
        s(a, "total_human")
    );
    println!("installed {} ({})", s(a, "installed_at"), s(a, "installed_at_source"));
    println!("last used {} ({}) — {}", s(a, "last_used_at"), s(a, "last_used_source"), s(a, "last_used_note"));
    println!("tags      {}", s(a, "tags"));
    if a["protected"].as_bool().unwrap_or(false) {
        println!("{}", ctx.out.warn(&format!("PROTECTED: {}", s(a, "protected_reason"))));
    }
    if a["update_available"].as_bool().unwrap_or(false) {
        println!("update    → {}", s(a, "new_version"));
    }
    if let Some(l) = a.get("location").and_then(Value::as_str) {
        println!("location  {l}");
    }
    let paths = a["data_paths"].as_array().cloned().unwrap_or_default();
    if !paths.is_empty() {
        println!("data paths:");
        for p in paths {
            println!(
                "  {:>10}  {:<6} {:<8} {}  {}",
                bytes(&p, "bytes"),
                s(&p, "confidence"),
                s(&p, "kind"),
                s(&p, "path"),
                ctx.out.dim(&s(&p, "reason"))
            );
        }
    }
}

fn refresh(ctx: &Ctx, svc: &Service, caller: &Caller, a: RefreshArgs) -> Result<i32> {
    if a.direct {
        let cfg = slens_core::config::Config::load(&ctx.env);
        let scope = slens_core::scan::Scope::parse(&a.scope).context("bad scope")?;
        let json_progress = a.progress_json;
        let quiet = ctx.g.quiet;
        let p = move |p: &slens_core::model::Progress| {
            if json_progress {
                println!("{}", serde_json::to_string(p).unwrap_or_default());
            } else if !quiet {
                eprintln!("[{}] {}/{} {}", p.phase, p.done, p.total, p.message);
            }
        };
        let rep = slens_core::scan::run(&ctx.env, &cfg, &slens_core::scan::ScanOptions { scope, full: a.full, progress: &p })?;
        if json_progress {
            println!("{}", json!({ "phase": "report", "report": rep }));
        } else if ctx.out.json {
            ctx.out.print_json(&serde_json::to_value(&rep)?);
        } else if !quiet {
            eprintln!("done in {} ms ({} apps, {} measured, {} reused)", rep.duration_ms, rep.apps, rep.measured, rep.reused);
        }
        return Ok(0);
    }
    // Without a daemon, `--wait` scans here with progress on stderr.
    if a.wait && !slens_core::client::daemon_alive(&ctx.env.socket) {
        let mut args = a.clone();
        args.direct = true;
        return refresh(ctx, svc, caller, args);
    }
    let v = api(svc.refresh(&RefreshRequest { scope: Some(a.scope), wait: Some(a.wait), full: Some(a.full) }, caller, false))?;
    if ctx.out.json {
        ctx.out.print_json(&v);
    } else if !ctx.g.quiet {
        println!(
            "{}",
            v.get("message").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| {
                if v["finished"].as_bool().unwrap_or(false) { "refresh finished".into() } else { "refresh started".into() }
            })
        );
    }
    Ok(0)
}

fn print_plan(ctx: &Ctx, p: &Value) {
    if ctx.out.json {
        ctx.out.print_json(p);
        return;
    }
    println!("{}  {}", ctx.out.bold(&s(p, "title")), ctx.out.dim(&s(p, "id")));
    println!(
        "status {} · risk {} · frees ~{} · created by {} · root {}",
        s(p, "status"),
        s(p, "risk"),
        bytes(p, "est_bytes"),
        s(p, "created_by"),
        if p["requires_root"].as_bool().unwrap_or(false) { "yes (one password prompt)" } else { "no" }
    );
    for st in p["steps"].as_array().into_iter().flatten() {
        println!(
            "  {}. {} [{}{}] ~{}",
            st["id"],
            s(st, "title"),
            s(st, "risk"),
            if st["reversible"].as_bool().unwrap_or(false) { ", undo-able" } else { "" },
            bytes(st, "est_bytes")
        );
        let c = s(st, "cascade");
        if !c.is_empty() {
            println!("     {}", ctx.out.warn(&format!("also removes: {c}")));
        }
        let ar = s(st, "autoremove");
        if !ar.is_empty() {
            println!("     autoremove: {ar}");
        }
        for pth in st["paths"].as_array().into_iter().flatten().take(10) {
            println!("     {} {} ({})", bytes(pth, "bytes"), s(pth, "path"), s(pth, "confidence"));
        }
        for n in st["notes"].as_array().into_iter().flatten() {
            if let Some(n) = n.as_str().filter(|n| !n.is_empty()) {
                println!("     {}", ctx.out.dim(n));
            }
        }
    }
    print_related(ctx, p);
    let irr = p["irreversible"].as_array().cloned().unwrap_or_default();
    if !irr.is_empty() {
        println!("{}", ctx.out.warn("Cannot be undone:"));
        for i in irr {
            println!("  - {}", i.as_str().unwrap_or(""));
        }
    }
    for w in p["warnings"].as_array().into_iter().flatten() {
        println!("{}", ctx.out.warn(&format!("warning: {}", w.as_str().unwrap_or(""))));
    }
    if let Some(r) = p.get("result").filter(|r| !r.is_null()) {
        println!(
            "result: {} · freed measured {} · free space change {}",
            if r["ok"].as_bool().unwrap_or(false) { ctx.out.good("ok") } else { ctx.out.bad("failed") },
            bytes(r, "freed_bytes_measured"),
            r["freed_bytes_df"]
                .as_i64()
                .map(|b| if b >= 0 { human_bytes(b as u64) } else { format!("-{}", human_bytes((-b) as u64)) })
                .unwrap_or_default()
        );
        for sr in r["steps"].as_array().into_iter().flatten() {
            println!(
                "  {}. {} {} ({})",
                sr["id"],
                if sr["ok"].as_bool().unwrap_or(false) { "ok" } else { "FAILED" },
                s(sr, "message"),
                bytes(sr, "freed_bytes")
            );
        }
    }
}

fn confirm_tty(ctx: &Ctx, p: &Value) -> Result<bool> {
    use std::io::Write;
    if !(std::io::stdin().is_terminal() && std::io::stdout().is_terminal()) {
        anyhow::bail!("approval needs an interactive terminal (or the GUI). AI agents must ask the user to approve.");
    }
    let id = s(p, "id");
    let code = &id[id.len().saturating_sub(4)..];
    let strong = p["strong_confirm_required"].as_bool().unwrap_or(false);
    if strong {
        println!("{}", ctx.out.warn(&format!("This plan removes {} extra packages.", p["cascade_count"])));
    }
    print!("Type {} to approve{}: ", ctx.out.bold(code), if strong { " (strong confirmation)" } else { "" });
    std::io::stdout().flush()?;
    let mut line = String::new();
    std::io::stdin().read_line(&mut line)?;
    Ok(line.trim() == code)
}

fn approve_tty(ctx: &Ctx, svc: &Service, id: &str) -> Result<Value> {
    let p = serde_json::to_value(api(svc.plan_get(id))?)?;
    print_plan(ctx, &p);
    if !confirm_tty(ctx, &p)? {
        anyhow::bail!("not approved");
    }
    let strong = p["strong_confirm_required"].as_bool().unwrap_or(false);
    let approver = Caller::new("cli-tty", &[Scope::Approve]);
    Ok(serde_json::to_value(api(svc.plan_approve(id, "cli-tty", strong, &approver))?)?)
}

fn print_related(ctx: &Ctx, p: &Value) {
    let items = p["related_items"].as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        return;
    }
    println!("Related items ([x] = in this plan):");
    for (i, it) in items.iter().enumerate() {
        let mark = if it["selected"].as_bool().unwrap_or(false) { "x" } else { " " };
        let lock = if it["selectable"].as_bool().unwrap_or(true) { "" } else { " (fixed)" };
        let line = format!("  {:>2}. [{mark}] {:<12} {:>9}  {}{lock}", i + 1, s(it, "kind"), bytes(it, "bytes"), s(it, "label"));
        println!("{}", if it["user_data"].as_bool().unwrap_or(false) { line } else { ctx.out.dim(&line) });
    }
}

/// Ask on a terminal which related items to include; returns the ids that are on.
fn pick_related(ctx: &Ctx, svc: &Service, caller: &Caller, base: &UninstallRequest) -> Result<Vec<String>> {
    use std::io::Write;
    let mut req = base.clone();
    loop {
        let plan = api(svc.plan_create(&CreatePlanRequest::Uninstall(req.clone()), caller))?;
        let v = serde_json::to_value(&plan)?;
        print_related(ctx, &v);
        let items = plan.related_items.clone();
        let on: Vec<String> = items.iter().filter(|i| i.selected).map(|i| i.id.clone()).collect();
        print!("Toggle numbers (e.g. 2,3), Enter to continue: ");
        std::io::stdout().flush().ok();
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        let nums: Vec<usize> = line.split(',').filter_map(|x| x.trim().parse().ok()).collect();
        if nums.is_empty() {
            return Ok(on);
        }
        let mut next = on;
        for n in nums {
            if let Some(it) = items.get(n.wrapping_sub(1)).filter(|i| i.selectable) {
                match next.iter().position(|x| *x == it.id) {
                    Some(pos) => {
                        next.remove(pos);
                    }
                    None => next.push(it.id.clone()),
                }
            }
        }
        req.select = Some(next);
    }
}

fn interactive_plan(ctx: &Ctx, svc: &Service, caller: &Caller, req: &CreatePlanRequest, dry_run: bool) -> Result<i32> {
    let plan = api(svc.plan_create(req, caller))?;
    let id = plan.id.clone();
    if dry_run {
        let r = api(svc.plan_execute(&id, true, caller, &PkexecRunner::default()))?;
        print_plan(ctx, &serde_json::to_value(&r)?);
        return Ok(0);
    }
    let pv = serde_json::to_value(&plan)?;
    if ctx.out.json || !std::io::stdin().is_terminal() {
        print_plan(ctx, &pv);
        if !ctx.out.json {
            eprintln!(
                "Plan {id} created. Approve it in the GUI or with `slens plan approve {id}` in a terminal, then `slens plan apply {id}`."
            );
        }
        return Ok(0);
    }
    approve_tty(ctx, svc, &id)?;
    let r = api(svc.plan_execute(&id, false, caller, &PkexecRunner::default()))?;
    print_plan(ctx, &serde_json::to_value(&r)?);
    Ok(if r.status == slens_core::model::PlanStatus::Done { 0 } else { 1 })
}

fn plan_cmd(ctx: &Ctx, svc: &Service, caller: &Caller, cmd: PlanCmd) -> Result<i32> {
    match cmd {
        PlanCmd::Create { kind } => {
            let req = match kind {
                PlanKindCmd::Cleanup { target, strategy, apps } => CreatePlanRequest::Cleanup(CleanupRequest {
                    target_bytes: target.map(SizeArg::Text),
                    app_ids: if apps.is_empty() { None } else { Some(apps) },
                    strategy: Some(strategy),
                    reclaim_ids: None,
                }),
                PlanKindCmd::Uninstall { ids, purge_data, no_autoremove, full, select } => CreatePlanRequest::Uninstall(UninstallRequest {
                    app_ids: ids,
                    purge_data: Some(purge_data),
                    autoremove: Some(!no_autoremove),
                    full: Some(full),
                    select,
                }),
                PlanKindCmd::Update { ids, all } => CreatePlanRequest::Update(UpdateRequest { app_ids: Some(ids), all: Some(all) }),
            };
            let p = api(svc.plan_create(&req, caller))?;
            print_plan(ctx, &serde_json::to_value(&p)?);
            Ok(0)
        }
        PlanCmd::Show { id } => {
            print_plan(ctx, &serde_json::to_value(api(svc.plan_get(&id))?)?);
            Ok(0)
        }
        PlanCmd::List { status } => {
            let v = api(svc.plan_list(ctx.g.limit.unwrap_or(30), status.as_deref()))?;
            if ctx.out.json {
                ctx.out.print_json(&json!(v));
            } else {
                let rows: Vec<Vec<String>> = v
                    .iter()
                    .map(|p| {
                        vec![
                            s(p, "id"),
                            s(p, "status"),
                            s(p, "title"),
                            s(p, "est_human"),
                            s(p, "risk"),
                            s(p, "created_by"),
                            output::ago(p, "created_at"),
                        ]
                    })
                    .collect();
                ctx.out.table(&["ID", "STATUS", "TITLE", "FREES", "RISK", "BY", "CREATED"], &rows, &[3]);
            }
            Ok(0)
        }
        PlanCmd::Approve { id } => {
            let p = approve_tty(ctx, svc, &id)?;
            println!("{} {}", ctx.out.good("approved"), s(&p, "id"));
            Ok(0)
        }
        PlanCmd::Reject { id } => {
            if !std::io::stdin().is_terminal() {
                anyhow::bail!("reject needs an interactive terminal or the GUI");
            }
            let p = api(svc.plan_reject(&id, &Caller::new("cli-tty", &[Scope::Approve])))?;
            println!("rejected {}", p.id);
            Ok(0)
        }
        PlanCmd::Apply { id, dry_run } => {
            let r = api(svc.plan_execute(&id, dry_run, caller, &PkexecRunner::default()))?;
            print_plan(ctx, &serde_json::to_value(&r)?);
            Ok(if dry_run || r.status == slens_core::model::PlanStatus::Done { 0 } else { 1 })
        }
    }
}

fn theme_cmd(ctx: &Ctx, svc: &Service, caller: &Caller, cmd: ThemeCmd) -> Result<i32> {
    match cmd {
        ThemeCmd::Validate { file } => {
            let t = std::fs::read_to_string(&file).with_context(|| format!("read {}", file.display()))?;
            match slens_core::theme::validate(&t) {
                Ok(th) => {
                    if ctx.out.json {
                        ctx.out.print_json(&json!({ "valid": true, "theme": th }))
                    } else {
                        println!("valid: {} ({})", th.name, th.id)
                    }
                    Ok(0)
                }
                Err(errs) => {
                    if ctx.out.json {
                        ctx.out.print_json(&json!({ "valid": false, "errors": errs }));
                    } else {
                        eprintln!("invalid theme:");
                        for e in errs {
                            eprintln!("  - {e}");
                        }
                    }
                    Ok(4)
                }
            }
        }
        ThemeCmd::Import { file } => {
            let t = std::fs::read_to_string(&file).with_context(|| format!("read {}", file.display()))?;
            let th = api(svc.theme_import(&t, caller))?;
            if ctx.out.json {
                ctx.out.print_json(&json!(th))
            } else {
                println!("imported {} into {}", th.id, ctx.env.themes_dir().display())
            }
            Ok(0)
        }
        ThemeCmd::List => {
            ctx.out.print_json(&svc.themes());
            Ok(0)
        }
    }
}

fn token_cmd(ctx: &Ctx, cmd: TokenCmd) -> Result<i32> {
    match cmd {
        TokenCmd::Create { name, scopes, days } => {
            let sc = Scope::parse_list(&scopes)?;
            if sc.contains(&Scope::Approve) {
                anyhow::bail!("approve scope cannot be given to tokens; approval is GUI/terminal only");
            }
            let secret = slens_core::tokens::create(&ctx.env, &name, sc, days)?;
            if ctx.out.json {
                ctx.out.print_json(&json!({ "name": name, "token": secret }))
            } else {
                println!("{secret}\n(shown once; stored hashed in {})", ctx.env.tokens_file().display())
            }
            Ok(0)
        }
        TokenCmd::List => {
            let f = slens_core::tokens::load(&ctx.env);
            let v: Vec<Value> = f.tokens.iter().map(|t| json!({ "name": t.name, "scopes": t.scopes, "created_at": slens_core::model::ts_opt::to_rfc3339(t.created_at), "expires_at": if t.expires_at == 0 { Value::Null } else { json!(slens_core::model::ts_opt::to_rfc3339(t.expires_at)) } })).collect();
            ctx.out.print_json(&json!(v));
            Ok(0)
        }
        TokenCmd::Revoke { name } => {
            let ok = slens_core::tokens::revoke(&ctx.env, &name)?;
            println!("{}", if ok { "revoked" } else { "no such token" });
            Ok(if ok { 0 } else { 3 })
        }
    }
}

fn trash_cmd(ctx: &Ctx, cmd: TrashCmd) -> Result<i32> {
    match cmd {
        TrashCmd::List => {
            ctx.out.print_json(&ctx.svc().backups());
            Ok(0)
        }
        TrashCmd::Restore { name } => {
            let n = slens_core::executor::restore_backup(&ctx.env, &name)?;
            slens_core::audit::record(&ctx.env, "cli", "trash_restore", &json!({ "name": name }), &format!("restored {n}"));
            println!("restored {n} item(s)");
            Ok(0)
        }
        TrashCmd::Purge { older_than } => {
            let b = slens_core::executor::purge_backups(&ctx.env, older_than);
            slens_core::audit::record(&ctx.env, "cli", "trash_purge", &json!({ "older_than": older_than }), &format!("freed {b}"));
            println!("freed {}", human_bytes(b));
            Ok(0)
        }
    }
}

pub fn schema(kind: &str) -> Value {
    let openapi: Value = serde_json::from_str(&slens_core::server::openapi_json()).unwrap_or(Value::Null);
    match kind {
        "openapi" => openapi,
        "mcp" => json!({ "tools": mcp::tool_defs() }),
        "models" => openapi["components"]["schemas"].clone(),
        _ => json!({ "models": openapi["components"]["schemas"], "mcp_tools": mcp::tool_defs(), "openapi": openapi }),
    }
}
