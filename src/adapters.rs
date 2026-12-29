//! Adapters: agent events in, session files out. They never fail or block.

use crate::approve;
use crate::session::{load_or_new, lock, now, save, session_path, set_cwd, str_of, truncate, STATUSES};
use crate::{fail, flag};
use serde_json::Value;
use std::fs;
use std::io::Read;
use std::process::ExitCode;

fn tool_summary(input: &Value) -> String {
    for k in ["command", "file_path", "path", "pattern", "url", "query", "description", "prompt"] {
        let s = str_of(input, k);
        if !s.is_empty() {
            let s = if k == "file_path" || k == "path" { crate::procfs::base(s) } else { s };
            return truncate(s, 70);
        }
    }
    String::new()
}

/// The tool input's main field in full (a command can span lines), capped.
fn tool_request(input: &Value) -> String {
    let text = ["command", "file_path", "path", "pattern", "url", "query", "description", "prompt"]
        .into_iter()
        .map(|k| str_of(input, k))
        .find(|s| !s.is_empty())
        .map_or_else(|| input.to_string(), str::to_string);
    match text.char_indices().nth(2000) {
        Some((cut, _)) => format!("{}\n… (cut: it goes on)", &text[..cut]),
        None => text,
    }
}

/// "Bash: cargo test", or just the tool name when its input says nothing short.
fn tool_detail(v: &Value) -> String {
    let tool = str_of(v, "tool_name");
    let sum = tool_summary(v.get("tool_input").unwrap_or(&Value::Null));
    if sum.is_empty() { tool.to_string() } else { format!("{tool}: {sum}") }
}

fn canonical<'a>(agent: &str, event: &'a str) -> &'a str {
    match (agent, event) {
        ("gemini", "BeforeAgent") => "UserPromptSubmit",
        ("gemini", "AfterAgent") => "Stop",
        ("gemini", "BeforeTool") => "PreToolUse",
        ("gemini", "AfterTool") => "PostToolUse",
        ("gemini", "PreCompress") => "PreCompact",
        _ => event,
    }
}

/// `agentd hook [--agent NAME]`: one hook event as JSON on stdin.
pub fn cmd_hook(agent: &str) {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let Ok(v) = serde_json::from_str::<Value>(&input) else { return };
    let id = str_of(&v, "session_id");
    let event = canonical(agent, str_of(&v, "hook_event_name"));

    if event == "SessionEnd" {
        if let Some(path) = session_path(id) {
            let _ = fs::remove_file(path);
        }
        return;
    }
    let lock = lock();
    let Some((_, mut s)) = load_or_new(id, agent, None) else { return };
    set_cwd(&mut s, str_of(&v, "cwd"));
    let transcript = str_of(&v, "transcript_path");
    if !transcript.is_empty() {
        s.transcript = transcript.to_string();
    }

    match event {
        "SessionStart" => {
            if str_of(&v, "source") != "compact" {
                s.set_status("idle");
                s.detail.clear();
            }
        }
        "UserPromptSubmit" => {
            s.set_status("working");
            s.prompt = truncate(str_of(&v, "prompt"), 120);
            s.detail = "Thinking".into();
        }
        "PreToolUse" => {
            s.set_status("working");
            s.detail = tool_detail(&v);
        }
        "PostToolUse" => s.set_status("working"),
        "PermissionRequest" => {
            s.set_status("blocked");
            s.detail = format!("Permission: {}", tool_detail(&v));
            s.request = tool_request(v.get("tool_input").unwrap_or(&Value::Null));
            s.asking_pid = if approve::answerable(id) { std::process::id() } else { 0 };
        }
        "Notification" => {
            let kind = str_of(&v, "notification_type");
            let msg = str_of(&v, "message");
            let needs_you = matches!(kind, "permission_prompt" | "elicitation_dialog" | "ToolPermission")
                || (kind.is_empty() && msg.to_lowercase().contains("permission"));
            // PermissionRequest already said which tool; keep that over the generic message
            if needs_you && s.status != "blocked" {
                s.set_status("blocked");
                if !msg.is_empty() {
                    s.detail = truncate(msg, 90);
                }
            }
        }
        "Stop" => {
            s.set_status("idle");
            let mut last = truncate(str_of(&v, "last_assistant_message"), 90);
            if last.is_empty() {
                last = truncate(str_of(&v, "prompt_response"), 90);
            }
            s.detail = if last.is_empty() { "Finished".into() } else { last };
        }
        "PreCompact" => s.detail = "Compacting context".into(),
        _ => return,
    }
    s.updated = now();
    let _ = save(&s);
    drop(lock);
    // the one hook that waits: Claude is blocked on the user anyway
    if s.asking_pid == std::process::id() {
        if let Some(answer) = approve::await_answer(id) {
            println!("{}", approve::decision_json(&answer));
        }
    }
}

/// `agentd codex-notify <json>`: Codex's `notify` program. Codex only reports
/// finished turns, so its sessions are always "idle".
pub fn cmd_codex_notify(arg: Option<&str>) {
    let Some(v) = arg.and_then(|a| serde_json::from_str::<Value>(a).ok()) else { return };
    if str_of(&v, "type") != "agent-turn-complete" {
        return;
    }
    let _lock = lock();
    let Some((_, mut s)) = load_or_new(str_of(&v, "thread-id"), "codex", None) else { return };
    set_cwd(&mut s, str_of(&v, "cwd"));
    if let Some(last) = v.get("input-messages").and_then(Value::as_array).and_then(|m| m.last()) {
        s.prompt = truncate(last.as_str().unwrap_or(""), 120);
    }
    let last = truncate(str_of(&v, "last-assistant-message"), 90);
    s.set_status("idle");
    s.detail = if last.is_empty() { "Finished".into() } else { last };
    s.updated = now();
    let _ = save(&s);
}

/// `agentd report`: the generic adapter for agents without a built-in one.
pub fn cmd_report(args: &[String]) -> ExitCode {
    let (Some(agent), Some(id), Some(status)) = (flag(args, "--agent"), flag(args, "--id"), flag(args, "--status"))
    else {
        eprintln!("usage: agentd report --agent NAME --id ID --status blocked|working|idle|end [--detail TEXT] [--prompt TEXT] [--cwd DIR] [--pid PID]");
        return ExitCode::from(2);
    };
    if status == "end" {
        if let Some(path) = session_path(id) {
            let _ = fs::remove_file(path);
        }
        return ExitCode::SUCCESS;
    }
    if !STATUSES.contains(&status) {
        eprintln!("agentd: unknown status {status:?}");
        return ExitCode::from(2);
    }
    let pid = flag(args, "--pid").and_then(|p| p.parse().ok());
    let _lock = lock();
    let Some((_, mut s)) = load_or_new(id, agent, pid) else {
        eprintln!("agentd: invalid id {id:?} (letters, digits, - and _ only)");
        return ExitCode::from(2);
    };
    s.agent = agent.to_string();
    set_cwd(&mut s, flag(args, "--cwd").unwrap_or(""));
    if s.cwd.is_empty() {
        if let Ok(cwd) = fs::read_link(format!("/proc/{}/cwd", s.pid)) {
            set_cwd(&mut s, &cwd.to_string_lossy());
        }
    }
    s.set_status(status);
    if let Some(d) = flag(args, "--detail") {
        s.detail = truncate(d, 90);
    }
    if let Some(p) = flag(args, "--prompt") {
        s.prompt = truncate(p, 120);
    }
    s.updated = now();
    match save(&s) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e.to_string()),
    }
}
