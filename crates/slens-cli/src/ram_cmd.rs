//! `slens ram …`: live RAM use and stop plans.

use crate::output::{bytes, s};
use crate::{Ctx, api, approve_tty, print_plan};
use anyhow::Result;
use clap::Subcommand;
use serde_json::Value;
use slens_core::executor::PkexecRunner;
use slens_core::ram::RamQuery;
use slens_core::ram::stop::StopRequest;
use slens_core::service::{Caller, Service};
use slens_core::util::human_bytes;
use std::io::IsTerminal;

#[derive(Subcommand)]
pub enum RamCmd {
    /// Apps and services grouped, largest first (default).
    Apps,
    /// Processes, largest first.
    Ps {
        /// Only this group (id from `slens ram`).
        #[arg(long)]
        group: Option<String>,
    },
    /// systemd units with their cgroup memory.
    Units,
    /// Only the totals (used, available, swap, pressure).
    Totals,
    /// Plan to stop apps, processes or units. Asks for approval on a terminal.
    Stop {
        /// Group id from `slens ram` (repeatable).
        #[arg(long = "group", value_name = "ID")]
        groups: Vec<String>,
        /// Process id from `slens ram ps` (repeatable).
        #[arg(long = "pid", value_name = "PID")]
        pids: Vec<u32>,
        /// Unit name from `slens ram units` (repeatable).
        #[arg(long = "unit", value_name = "UNIT")]
        units: Vec<String>,
        /// SIGKILL instead of SIGTERM (after a stop left processes running).
        #[arg(long)]
        force: bool,
        /// Check the targets and show what would happen; sends nothing.
        #[arg(long)]
        dry_run: bool,
    },
}

fn pct(v: &Value) -> String {
    v.as_f64().map(|c| format!("{c:.1}")).unwrap_or_else(|| "-".into())
}

fn totals_line(ctx: &Ctx, t: &Value) {
    let p = t["pressure"]["level"].as_str().unwrap_or("n/a");
    let pr = match p {
        "high" | "medium" => ctx.out.warn(p),
        _ => p.to_string(),
    };
    println!(
        "{} {} used of {} ({}%) · available {} · swap {} of {} · pressure {}",
        ctx.out.bold("RAM"),
        bytes(t, "used_bytes"),
        bytes(t, "total_bytes"),
        t["used_percent"],
        bytes(t, "available_bytes"),
        bytes(t, "swap_used_bytes"),
        bytes(t, "swap_total_bytes"),
        pr
    );
}

fn other(ctx: &Ctx, d: &Value, k: &str) {
    if let Some(o) = d.get(k).filter(|o| o.is_object()) {
        println!("{}", ctx.out.dim(&format!("… {} more, {} together", o["count"], bytes(o, "bytes"))));
    }
}

fn protected_mark(v: &Value) -> String {
    if v["protected"].as_bool().unwrap_or(false) { "protected".into() } else { s(v, "stop_via") }
}

pub fn run(ctx: &Ctx, svc: &Service, caller: &Caller, cmd: Option<RamCmd>) -> Result<i32> {
    let cmd = cmd.unwrap_or(RamCmd::Apps);
    let view = match &cmd {
        RamCmd::Apps => "groups",
        RamCmd::Ps { .. } => "processes",
        RamCmd::Units => "units",
        RamCmd::Totals => "totals",
        RamCmd::Stop { groups, pids, units, force, dry_run } => {
            let req = StopRequest { groups: groups.clone(), pids: pids.clone(), units: units.clone(), force: *force };
            return stop(ctx, svc, caller, &req, *dry_run);
        }
    };
    let group = if let RamCmd::Ps { group } = &cmd { group.clone() } else { None };
    let q = RamQuery { view: Some(view.into()), limit: Some(ctx.g.limit.unwrap_or(25)), group };
    let v = serde_json::to_value(api(svc.ram(&q, caller))?)?;
    if ctx.out.json {
        ctx.out.print_json(&v);
        return Ok(0);
    }
    let d = &v["data"];
    totals_line(ctx, &d["totals"]);
    let list = |k: &str| d[k].as_array().cloned().unwrap_or_default();
    match view {
        "groups" => {
            let rows: Vec<Vec<String>> = list("groups")
                .iter()
                .map(|g| {
                    vec![s(g, "id"), s(g, "name"), s(g, "processes"), bytes(g, "rss_bytes"), pct(&g["cpu_percent"]), protected_mark(g)]
                })
                .collect();
            ctx.out.table(&["ID", "NAME", "PROCS", "RSS~", "CPU%", "STOP"], &rows, &[2, 3, 4]);
            other(ctx, d, "groups_other");
            for sg in list("suggestions") {
                println!("{}", ctx.out.warn(&format!("hint: {}", s(&sg, "text"))));
            }
        }
        "processes" => {
            let rows: Vec<Vec<String>> = list("processes")
                .iter()
                .map(|p| {
                    vec![
                        s(p, "pid"),
                        s(p, "name"),
                        bytes(p, "rss_bytes"),
                        pct(&p["cpu_percent"]),
                        s(p, "group"),
                        if p["protected"].as_bool().unwrap_or(false) { "protected".into() } else { String::new() },
                    ]
                })
                .collect();
            ctx.out.table(&["PID", "NAME", "RSS~", "CPU%", "GROUP", ""], &rows, &[0, 2, 3]);
            other(ctx, d, "processes_other");
        }
        "units" => {
            let rows: Vec<Vec<String>> = list("units")
                .iter()
                .map(|u| {
                    vec![
                        s(u, "name"),
                        s(u, "manager"),
                        s(u, "processes"),
                        bytes(u, "memory_bytes"),
                        if u["protected"].as_bool().unwrap_or(false) { "protected".into() } else { String::new() },
                    ]
                })
                .collect();
            ctx.out.table(&["UNIT", "MANAGER", "PROCS", "MEMORY", ""], &rows, &[2, 3]);
            other(ctx, d, "units_other");
        }
        _ => {}
    }
    if !ctx.g.quiet && view != "totals" {
        eprintln!("{}", ctx.out.dim("RSS~ is approximate (shared pages count in each process). Unit memory includes page cache."));
    }
    Ok(0)
}

fn stop(ctx: &Ctx, svc: &Service, caller: &Caller, req: &StopRequest, dry_run: bool) -> Result<i32> {
    let plan = api(svc.ram_stop_plan(req, caller))?;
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
                "Plan {id} created (about {} RAM). Approve it in the GUI or with `slens plan approve {id}` in a terminal, then `slens plan apply {id}` within 5 minutes.",
                human_bytes(plan.est_bytes)
            );
        }
        return Ok(0);
    }
    approve_tty(ctx, svc, &id)?;
    let r = api(svc.plan_execute(&id, false, caller, &PkexecRunner::default()))?;
    print_plan(ctx, &serde_json::to_value(&r)?);
    Ok(if r.status == slens_core::model::PlanStatus::Done { 0 } else { 1 })
}
