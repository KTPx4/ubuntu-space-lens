//! `slens integrate <client>`: print or write MCP configuration.

use crate::Ctx;
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::path::PathBuf;

fn slens_bin() -> String {
    slens_core::slens_exe().to_string_lossy().into_owned()
}

fn server_entry(scopes: &str, client: &str) -> Value {
    json!({ "command": slens_bin(), "args": ["mcp", "--scopes", scopes, "--client", client] })
}

fn config_path(ctx: &Ctx, client: &str) -> Option<PathBuf> {
    let h = &ctx.env.home;
    match client {
        "claude-desktop" => Some(h.join(".config/Claude/claude_desktop_config.json")),
        "cursor" => Some(h.join(".cursor/mcp.json")),
        "claude-code" => Some(h.join(".claude.json")),
        _ => None,
    }
}

pub fn run(ctx: &Ctx, client: &str, write: bool, scopes: &str) -> Result<()> {
    let sc = slens_core::tokens::Scope::parse_list(scopes)?;
    if sc.contains(&slens_core::tokens::Scope::Approve) {
        anyhow::bail!("approve scope is never given to AI clients");
    }
    let entry = server_entry(scopes, client);
    let snippet = json!({ "mcpServers": { "spacelens": entry } });
    let notes = format!(
        "Snapshot for agents without MCP: {}\nAI guide: /usr/share/doc/spacelens/AI_GUIDE.md\nREST: unix socket {} (OpenAPI at /openapi.json)",
        ctx.env.snapshot_md().display(),
        ctx.env.socket.display()
    );
    if !write {
        if ctx.out.json {
            ctx.out.print_json(&json!({ "client": client, "config": snippet, "path": config_path(ctx, client), "notes": notes }));
            return Ok(());
        }
        match client {
            "claude-code" => {
                println!("# Add SpaceLens to Claude Code (user scope):");
                println!("claude mcp add --scope user spacelens -- {} mcp --scopes {scopes} --client claude-code\n", slens_bin());
                println!("# or put this in .mcp.json of a project:");
            }
            "claude-desktop" => println!("# Merge into ~/.config/Claude/claude_desktop_config.json:"),
            "cursor" => println!("# Merge into ~/.cursor/mcp.json:"),
            _ => println!("# Generic MCP stdio server definition:"),
        }
        println!("{}", serde_json::to_string_pretty(&snippet)?);
        println!("\n{notes}");
        println!("\nexecute_plan is off by default. To allow it add 'execute' to --scopes (plans still need human approval).");
        return Ok(());
    }
    let path = config_path(ctx, client).context("--write is supported for claude-code, claude-desktop and cursor")?;
    let mut cfg: Value = match std::fs::read_to_string(&path) {
        Ok(t) => {
            std::fs::write(path.with_extension("json.bak"), &t).context("write backup")?;
            serde_json::from_str(&t).with_context(|| format!("{} is not valid JSON", path.display()))?
        }
        Err(_) => json!({}),
    };
    if !cfg.is_object() {
        cfg = json!({});
    }
    if cfg.get("mcpServers").is_none_or(|v| !v.is_object()) {
        cfg["mcpServers"] = json!({});
    }
    cfg["mcpServers"]["spacelens"] = entry;
    if let Some(p) = path.parent() {
        std::fs::create_dir_all(p)?;
    }
    std::fs::write(&path, serde_json::to_string_pretty(&cfg)?)?;
    slens_core::audit::record(&ctx.env, "cli", "integrate", &json!({ "client": client, "path": path, "scopes": scopes }), "written");
    println!("wrote {} (backup: {}.bak if it existed)", path.display(), path.display());
    Ok(())
}
