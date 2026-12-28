//! `install-hooks` / `uninstall-hooks` for Claude Code, Gemini CLI and Codex.

use crate::fail;
use crate::flag;
use crate::session::{home, str_of};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

/// Claude Code hook events: (event, takes a tool matcher)
const CLAUDE_EVENTS: &[(&str, bool)] = &[
    ("SessionStart", false),
    ("SessionEnd", false),
    ("UserPromptSubmit", false),
    ("PreToolUse", true),
    ("PostToolUse", true),
    ("PermissionRequest", true),
    ("Notification", false),
    ("Stop", false),
    ("PreCompact", false),
];

/// Gemini CLI hook events; canonical() maps them onto the Claude names.
const GEMINI_EVENTS: &[(&str, bool)] = &[
    ("SessionStart", false),
    ("SessionEnd", false),
    ("BeforeAgent", false),
    ("AfterAgent", false),
    ("BeforeTool", true),
    ("AfterTool", true),
    ("Notification", false),
    ("PreCompress", false),
];

const CODEX_NOTIFY_LINE: &str = "notify = [\"agentd\", \"codex-notify\"]";

fn backup_and_read(path: &Path, default: &str) -> String {
    let raw = fs::read_to_string(path).unwrap_or_else(|_| default.into());
    let _ = fs::write(path.with_extension(format!("{}.bak-agentd", path.extension().and_then(|e| e.to_str()).unwrap_or(""))), &raw);
    raw
}

fn is_ours(group: &Value) -> bool {
    group
        .get("hooks")
        .and_then(Value::as_array)
        .map(|hs| hs.iter().any(|h| str_of(h, "command").contains("agentd hook")))
        .unwrap_or(false)
}

/// Add or remove our hooks in a Claude Code / Gemini CLI settings.json.
fn json_hooks(path: &Path, events: &[(&str, bool)], install: bool, command: &str) -> ExitCode {
    let raw = backup_and_read(path, "{}");
    let mut settings: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => return fail(format!("{} is not valid JSON ({e}); not touching it", path.display())),
    };
    let Some(root) = settings.as_object_mut() else { return fail(format!("{} is not a JSON object", path.display())) };
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let Some(hooks) = hooks.as_object_mut() else { return fail("\"hooks\" in settings.json is not an object".into()) };
    for (event, matcher) in events {
        let list = hooks.entry(*event).or_insert_with(|| json!([]));
        let Some(arr) = list.as_array_mut() else { continue };
        arr.retain(|g| !is_ours(g));
        if install {
            // PermissionRequest may wait for an answer from Noctalia (approve.rs)
            let timeout = if *event == "PermissionRequest" { 600 } else { 5 };
            let mut group = json!({"hooks": [{"type": "command", "command": command, "timeout": timeout}]});
            if *matcher {
                group["matcher"] = json!("*");
            }
            arr.push(group);
        }
    }
    hooks.retain(|_, v| v.as_array().map(|a| !a.is_empty()).unwrap_or(true));
    if hooks.is_empty() {
        root.remove("hooks");
    }
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Err(e) = fs::write(path, serde_json::to_string_pretty(&settings).unwrap() + "\n") {
        return fail(format!("writing {}: {e}", path.display()));
    }
    println!("{} agentd hooks {} {}", if install { "installed" } else { "removed" }, if install { "in" } else { "from" }, path.display());
    ExitCode::SUCCESS
}

/// Codex: a top-level `notify = [...]` line at the start of config.toml.
fn codex_notify(install: bool) -> ExitCode {
    let path = std::env::var_os("CODEX_HOME").map(PathBuf::from).unwrap_or_else(|| home().join(".codex")).join("config.toml");
    let raw = backup_and_read(&path, "");
    let ours = |l: &str| l.trim() == CODEX_NOTIFY_LINE;
    let other_notify = raw.lines().any(|l| l.trim_start().starts_with("notify") && !ours(l));
    let kept: Vec<&str> = raw.lines().filter(|l| !ours(l)).collect();
    let mut text = kept.join("\n");
    if !text.is_empty() {
        text.push('\n');
    }
    if install {
        if other_notify {
            return fail(format!("{} already sets notify; point it at `agentd codex-notify` yourself", path.display()));
        }
        // top-level keys must come before the first [table]
        text = format!("{CODEX_NOTIFY_LINE}\n{text}");
    }
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    if let Err(e) = fs::write(&path, text) {
        return fail(format!("writing {}: {e}", path.display()));
    }
    println!("{} agentd notify {} {}", if install { "installed" } else { "removed" }, if install { "in" } else { "from" }, path.display());
    ExitCode::SUCCESS
}

pub fn cmd_hooks(install: bool, args: &[String]) -> ExitCode {
    let agent = flag(args, "--agent").unwrap_or("claude");
    let command = args.iter().find(|a| !a.starts_with("--") && Some(a.as_str()) != flag(args, "--agent")).map(String::as_str);
    match agent {
        "claude" => {
            let dir = std::env::var_os("CLAUDE_CONFIG_DIR").map(PathBuf::from).unwrap_or_else(|| home().join(".claude"));
            json_hooks(&dir.join("settings.json"), CLAUDE_EVENTS, install, command.unwrap_or("agentd hook"))
        }
        "gemini" => json_hooks(
            &home().join(".gemini").join("settings.json"),
            GEMINI_EVENTS,
            install,
            command.unwrap_or("agentd hook --agent gemini"),
        ),
        "codex" => codex_notify(install),
        other => fail(format!("no built-in adapter for {other:?}; use `agentd report` (see the README)")),
    }
}
