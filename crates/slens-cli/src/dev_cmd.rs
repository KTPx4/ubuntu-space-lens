//! `slens dev ...`: dev projects and their dependency/build folders.

use crate::output::{ago, bytes, s};
use crate::{Ctx, RefreshArgs, api, interactive_plan};
use anyhow::Result;
use clap::Subcommand;
use serde_json::Value;
use slens_core::dev::DevCleanRequest;
use slens_core::service::{Caller, CreatePlanRequest, Service};
use slens_core::service_dev::DevQuery;

#[derive(Subcommand)]
pub enum DevCmd {
    /// Projects with dependency/build folders, biggest first (from cache).
    List {
        /// Only this stack: node, nextjs, angular, nuxt, rust, maven, gradle, spring-boot, python, dotnet, php, flutter, cpp, ...
        #[arg(long)]
        stack: Option<String>,
        /// Text in the path.
        #[arg(long)]
        q: Option<String>,
        /// Minimum total, e.g. 500M.
        #[arg(long)]
        min_size: Option<String>,
        /// total, default, name, modified, path.
        #[arg(long, default_value = "total")]
        sort: String,
        /// Hide projects modified in the last 24 h or open in a process.
        #[arg(long)]
        hide_active: bool,
    },
    /// One project and its folders (project id, artifact id or path).
    Show { id: String },
    /// Rescan dev projects (read-only walk of the dev roots).
    Scan {
        #[arg(long)]
        wait: bool,
    },
    /// Delete folders through a plan: preview, approval in a terminal, then run.
    Clean {
        /// Projects (ids or paths): their folders that are selected by default.
        ids: Vec<String>,
        /// Exact artifact ids instead (comma-separated; may include medium-confidence ones).
        #[arg(long, value_delimiter = ',')]
        artifacts: Option<Vec<String>>,
        /// Only check and simulate.
        #[arg(long)]
        dry_run: bool,
    },
    /// Open the project folder in the file manager.
    Open {
        id: String,
        #[arg(long)]
        dry_run: bool,
    },
}

/// A path argument (`.`, `../x`) becomes the canonical path the scan stored.
fn resolve(id: &str) -> String {
    if id.starts_with("dp_") || id.starts_with("da_") {
        return id.to_string();
    }
    std::fs::canonicalize(id).ok().and_then(|p| p.to_str().map(str::to_string)).unwrap_or_else(|| id.to_string())
}

fn mark(a: &Value) -> &'static str {
    if a["default_selected"].as_bool().unwrap_or(false) {
        "x"
    } else if a["deletable"].as_bool().unwrap_or(false) {
        " "
    } else {
        "-"
    }
}

fn print_project(ctx: &Ctx, p: &Value) {
    println!("{}  {}", ctx.out.bold(&s(p, "path")), ctx.out.dim(&s(p, "id")));
    let active = if p["active"].as_bool().unwrap_or(false) {
        let users = s(p, "in_use_by");
        ctx.out.warn(&if users.is_empty() { "active (modified in the last 24 h)".to_string() } else { format!("active (open in {users})") })
    } else {
        "not active".into()
    };
    println!(
        "type {} · total {} · selected by default {} · modified {} · {active}",
        s(p, "types"),
        bytes(p, "total_bytes"),
        bytes(p, "default_bytes"),
        ago(p, "last_modified")
    );
    let rows: Vec<Vec<String>> = p["artifacts"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|a| {
            vec![
                format!("[{}]", mark(a)),
                s(a, "name"),
                s(a, "kind"),
                bytes(a, "bytes"),
                s(a, "confidence"),
                if a["deletable"].as_bool().unwrap_or(false) {
                    s(a, "regen")
                } else {
                    format!("not deletable: {}", s(a, "blocked_detail"))
                },
                s(a, "id"),
            ]
        })
        .collect();
    ctx.out.table(&["", "FOLDER", "KIND", "SIZE", "CONF", "NOTE", "ID"], &rows, &[3]);
}

pub fn run(ctx: &Ctx, svc: &Service, caller: &Caller, cmd: DevCmd) -> Result<i32> {
    match cmd {
        DevCmd::List { stack, q, min_size, sort, hide_active } => {
            let query = DevQuery {
                q,
                stack,
                min_size,
                sort: Some(sort),
                hide_active: Some(hide_active),
                limit: ctx.g.limit,
                refresh: ctx.g.refresh.clone(),
                ..Default::default()
            };
            let v = serde_json::to_value(api(svc.dev_projects(&query, caller))?)?;
            if ctx.out.json {
                ctx.out.print_json(&v);
                return Ok(0);
            }
            let d = &v["data"];
            let rows: Vec<Vec<String>> = d["projects"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|p| {
                    let arts: Vec<String> = p["artifacts"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|a| format!("{}{}", s(a, "name"), if mark(a) == "x" { "" } else { "*" }))
                        .collect();
                    vec![
                        s(p, "path").replace(ctx.env.home.to_string_lossy().as_ref(), "~"),
                        s(p, "project_type"),
                        bytes(p, "total_bytes"),
                        bytes(p, "default_bytes"),
                        ago(p, "last_modified"),
                        if p["active"].as_bool().unwrap_or(false) { "yes".into() } else { String::new() },
                        arts.join(" "),
                    ]
                })
                .collect();
            ctx.out.table(&["PROJECT", "TYPE", "TOTAL", "DEFAULT", "MODIFIED", "ACTIVE", "FOLDERS"], &rows, &[2, 3]);
            println!(
                "{} projects · {} in dev folders · {} selected by default (* = not selected by default)",
                d["projects_total"],
                bytes(d, "total_bytes"),
                bytes(d, "default_bytes")
            );
            if let Some(w) = v["meta"]["warning"].as_str()
                && !ctx.g.quiet
            {
                eprintln!("{}", ctx.out.warn(&format!("note: {w}")));
            }
            Ok(0)
        }
        DevCmd::Show { id } => {
            let v = serde_json::to_value(api(svc.dev_project(&resolve(&id), caller))?)?;
            if ctx.out.json {
                ctx.out.print_json(&v);
            } else {
                print_project(ctx, &v["data"]);
            }
            Ok(0)
        }
        DevCmd::Scan { wait } => {
            crate::refresh(ctx, svc, caller, RefreshArgs { scope: "dev".into(), wait, full: false, direct: false, progress_json: false })
        }
        DevCmd::Clean { ids, artifacts, dry_run } => {
            if ids.is_empty() && artifacts.as_ref().is_none_or(|a| a.is_empty()) {
                anyhow::bail!("give project ids/paths or --artifacts da_…,da_… (see `slens dev list` / `slens dev show <id>`)");
            }
            let req = DevCleanRequest {
                project_ids: (!ids.is_empty()).then(|| ids.iter().map(|i| resolve(i)).collect()),
                artifact_ids: artifacts,
            };
            interactive_plan(ctx, svc, caller, &CreatePlanRequest::DevClean(req), dry_run)
        }
        DevCmd::Open { id, dry_run } => {
            let v = api(svc.dev_open(&resolve(&id), dry_run, caller))?;
            if ctx.out.json {
                ctx.out.print_json(&v)
            } else {
                println!("{}", s(&v, "path"))
            }
            Ok(0)
        }
    }
}
