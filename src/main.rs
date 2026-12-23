//! agentd: tracks coding-agent sessions and maps them to niri windows.
//!
//! Claude Code calls `agentd hook` on its lifecycle events (installed with
//! `agentd install-hooks`); each call updates one JSON file per session under
//! $XDG_RUNTIME_DIR/agentd/sessions. `agentd watch` streams a snapshot line
//! whenever anything changes (the Noctalia plugin reads it), and `agentd focus`
//! jumps to a session's terminal window.
//!
//! Statuses (herdr-style): blocked (needs you) > done (finished, not yet seen)
//! > working > idle. A "done" session turns idle once its window is focused.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const HOOK_EVENTS: &[(&str, bool)] = &[
    // (event, takes a tool matcher)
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

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
struct Session {
    id: String,
    agent: String,
    pid: u32,
    #[serde(default)]
    pid_start: u64,
    cwd: String,
    #[serde(default)]
    project: String,
    status: String,
    #[serde(default)]
    detail: String,
    #[serde(default)]
    prompt: String,
    started: u64,
    updated: u64,
    // filled in by snapshots, never persisted meaningfully
    #[serde(default)]
    window_id: Option<u64>,
    #[serde(default)]
    focused: bool,
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn state_dir() -> PathBuf {
    let base = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/tmp/agentd-{}", uid())));
    base.join("agentd").join("sessions")
}

fn uid() -> u32 {
    fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("Uid:"))
                .and_then(|l| l.split_whitespace().nth(1).map(|v| v.parse().unwrap_or(0)))
        })
        .unwrap_or(0)
}

fn session_path(id: &str) -> Option<PathBuf> {
    // session ids are uuids; refuse anything that could escape the dir
    if id.is_empty() || id.len() > 128 || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return None;
    }
    Some(state_dir().join(format!("{id}.json")))
}

fn load(path: &Path) -> Option<Session> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

fn save(s: &Session) -> std::io::Result<()> {
    let Some(path) = session_path(&s.id) else { return Ok(()) };
    fs::create_dir_all(path.parent().unwrap())?;
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut stored = s.clone();
    stored.window_id = None;
    stored.focused = false;
    fs::write(&tmp, serde_json::to_vec(&stored)?)?;
    fs::rename(tmp, path)
}

// ── /proc helpers ────────────────────────────────────────────────────────────

/// (ppid, starttime) from /proc/<pid>/stat; comm may contain spaces/parens.
fn proc_stat(pid: u32) -> Option<(u32, u64)> {
    let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    let rest = &stat[stat.rfind(')')? + 2..];
    let f: Vec<&str> = rest.split_whitespace().collect();
    // after "comm) ": state(0) ppid(1) ... starttime is field 22 overall => index 19
    Some((f.get(1)?.parse().ok()?, f.get(19)?.parse().ok()?))
}

fn proc_comm(pid: u32) -> String {
    fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default().trim().to_string()
}

fn proc_argv0(pid: u32) -> String {
    let raw = fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
    let first = raw.split(|b| *b == 0).next().unwrap_or(&[]);
    let s = String::from_utf8_lossy(first).to_string();
    s.rsplit('/').next().unwrap_or("").to_string()
}

fn alive(pid: u32, start: u64) -> bool {
    match proc_stat(pid) {
        Some((_, st)) => start == 0 || st == start,
        None => false,
    }
}

/// Walk up from our parent to the agent process (comm/argv0 mentions "claude").
fn find_agent_pid() -> u32 {
    let mut pid = std::os::unix::process::parent_id();
    let fallback = pid;
    for _ in 0..8 {
        if pid <= 1 {
            break;
        }
        let comm = proc_comm(pid);
        if comm.contains("claude") || proc_argv0(pid).contains("claude") {
            return pid;
        }
        match proc_stat(pid) {
            Some((ppid, _)) => pid = ppid,
            None => break,
        }
    }
    fallback
}

fn ancestors(pid: u32) -> Vec<u32> {
    let mut out = vec![];
    let mut p = pid;
    for _ in 0..32 {
        if p <= 1 {
            break;
        }
        out.push(p);
        match proc_stat(p) {
            Some((pp, _)) => p = pp,
            None => break,
        }
    }
    out
}

// ── hook ─────────────────────────────────────────────────────────────────────

fn truncate(s: &str, n: usize) -> String {
    let line = s.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    if line.chars().count() <= n {
        line.to_string()
    } else {
        format!("{}…", line.chars().take(n).collect::<String>())
    }
}

fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn tool_summary(input: &Value) -> String {
    for k in ["command", "file_path", "path", "pattern", "url", "query", "description", "prompt"] {
        let s = str_of(input, k);
        if !s.is_empty() {
            let s = if k == "file_path" || k == "path" { s.rsplit('/').next().unwrap_or(s) } else { s };
            return truncate(s, 70);
        }
    }
    String::new()
}

fn basename(p: &str) -> String {
    let home = std::env::var("HOME").unwrap_or_default();
    if !home.is_empty() && p.trim_end_matches('/') == home.trim_end_matches('/') {
        return "~".into();
    }
    p.trim_end_matches('/').rsplit('/').next().unwrap_or(p).to_string()
}

fn cmd_hook() {
    let mut input = String::new();
    let _ = std::io::stdin().read_to_string(&mut input);
    let Ok(v) = serde_json::from_str::<Value>(&input) else { return };
    let id = str_of(&v, "session_id");
    let Some(path) = session_path(id) else { return };
    let event = str_of(&v, "hook_event_name");

    if event == "SessionEnd" {
        let _ = fs::remove_file(path);
        return;
    }

    let t = now();
    let mut s = load(&path).unwrap_or_else(|| {
        let pid = find_agent_pid();
        Session {
            id: id.to_string(),
            agent: "claude".into(),
            pid,
            pid_start: proc_stat(pid).map(|(_, st)| st).unwrap_or(0),
            status: "idle".into(),
            started: t,
            ..Default::default()
        }
    });
    let cwd = str_of(&v, "cwd");
    if !cwd.is_empty() {
        s.cwd = cwd.to_string();
        s.project = basename(cwd);
    }

    match event {
        "SessionStart" => {
            if str_of(&v, "source") != "compact" {
                s.status = "idle".into();
                s.detail.clear();
            }
        }
        "UserPromptSubmit" => {
            s.status = "working".into();
            s.prompt = truncate(str_of(&v, "prompt"), 120);
            s.detail = "Thinking".into();
        }
        "PreToolUse" => {
            s.status = "working".into();
            let tool = str_of(&v, "tool_name");
            let sum = tool_summary(v.get("tool_input").unwrap_or(&Value::Null));
            s.detail = if sum.is_empty() { tool.to_string() } else { format!("{tool}: {sum}") };
        }
        "PostToolUse" => {
            s.status = "working".into();
        }
        "PermissionRequest" => {
            s.status = "blocked".into();
            s.detail = format!("Permission: {}", str_of(&v, "tool_name"));
        }
        "Notification" => {
            let kind = str_of(&v, "notification_type");
            let msg = str_of(&v, "message");
            let needs_you = matches!(kind, "permission_prompt" | "elicitation_dialog")
                || (kind.is_empty() && msg.to_lowercase().contains("permission"));
            if needs_you {
                s.status = "blocked".into();
                if !msg.is_empty() {
                    s.detail = truncate(msg, 90);
                }
            }
        }
        "Stop" => {
            s.status = "done".into();
            let last = truncate(str_of(&v, "last_assistant_message"), 90);
            s.detail = if last.is_empty() { "Finished".into() } else { last };
        }
        "PreCompact" => {
            s.detail = "Compacting context".into();
        }
        _ => return,
    }
    s.updated = t;
    let _ = save(&s);
}

// ── niri IPC ─────────────────────────────────────────────────────────────────

struct Win {
    id: u64,
    focused: bool,
}

fn niri_request(req: &Value) -> Option<Value> {
    let sock = std::env::var_os("NIRI_SOCKET")?;
    let mut stream = UnixStream::connect(sock).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    stream.write_all(format!("{req}\n").as_bytes()).ok()?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).ok()?;
    serde_json::from_str(&line).ok()
}

/// pid -> windows owned by that pid
fn niri_windows() -> HashMap<u32, Vec<Win>> {
    let mut map: HashMap<u32, Vec<Win>> = HashMap::new();
    let Some(reply) = niri_request(&json!("Windows")) else { return map };
    if let Some(list) = reply.pointer("/Ok/Windows").and_then(Value::as_array) {
        for w in list {
            let (Some(id), Some(pid)) = (w.get("id").and_then(Value::as_u64), w.get("pid").and_then(Value::as_u64)) else {
                continue;
            };
            let focused = w.get("is_focused").and_then(Value::as_bool).unwrap_or(false);
            map.entry(pid as u32).or_default().push(Win { id, focused });
        }
    }
    map
}

fn niri_focus(window: u64) -> bool {
    niri_request(&json!({"Action": {"FocusWindow": {"id": window}}}))
        .map(|r| r.get("Ok").is_some())
        .unwrap_or(false)
}

// ── snapshots ────────────────────────────────────────────────────────────────

fn priority(status: &str) -> u8 {
    match status {
        "blocked" => 0,
        "done" => 1,
        "working" => 2,
        _ => 3,
    }
}

/// Live sessions (dead ones are pruned) with window info attached. When
/// `mark_seen` is set, a "done" session whose window is focused becomes idle.
fn collect(mark_seen: bool) -> Vec<Session> {
    let dir = state_dir();
    let mut out = vec![];
    let Ok(entries) = fs::read_dir(&dir) else { return out };
    for e in entries.flatten() {
        let path = e.path();
        if path.extension().and_then(|x| x.to_str()) != Some("json") {
            continue;
        }
        let Some(s) = load(&path) else { continue };
        if !alive(s.pid, s.pid_start) {
            let _ = fs::remove_file(&path);
            continue;
        }
        out.push(s);
    }
    if !out.is_empty() {
        let wins = niri_windows();
        for s in out.iter_mut() {
            if let Some(w) = ancestors(s.pid).iter().find_map(|p| wins.get(p)) {
                // a terminal pid with several windows: prefer the focused one
                let w = w.iter().find(|w| w.focused).unwrap_or(&w[0]);
                s.window_id = Some(w.id);
                s.focused = w.focused;
            }
            if mark_seen && s.status == "done" && s.focused {
                mark_idle(s);
            }
        }
    }
    out.sort_by(|a, b| priority(&a.status).cmp(&priority(&b.status)).then(b.updated.cmp(&a.updated)));
    out
}

/// done -> idle, re-reading first so a hook write that just landed wins.
fn mark_idle(s: &mut Session) {
    if let Some(path) = session_path(&s.id) {
        if let Some(cur) = load(&path) {
            if cur.status == "done" && cur.updated == s.updated {
                let mut next = cur;
                next.status = "idle".into();
                let _ = save(&next);
                s.status = "idle".into();
            }
        }
    }
}

fn snapshot_json(sessions: &[Session]) -> Value {
    let count = |st: &str| sessions.iter().filter(|s| s.status == st).count();
    json!({
        "sessions": sessions,
        "counts": {
            "blocked": count("blocked"),
            "done": count("done"),
            "working": count("working"),
            "idle": count("idle"),
        },
        "total": sessions.len(),
        "now": now(),
    })
}

fn cmd_list(as_json: bool) {
    let sessions = collect(false);
    if as_json {
        println!("{}", snapshot_json(&sessions));
        return;
    }
    if sessions.is_empty() {
        println!("no agent sessions");
    }
    for s in &sessions {
        println!(
            "{:<8} {:<20} {:<6} {}",
            s.status,
            s.project,
            s.window_id.map(|w| w.to_string()).unwrap_or_else(|| "-".into()),
            s.detail
        );
    }
}

fn cmd_watch(interval_ms: u64) -> ExitCode {
    let mut out = std::io::stdout().lock();
    let mut last = String::new();
    let mut last_emit = Instant::now() - Duration::from_secs(3600);
    loop {
        let sessions = collect(true);
        let mut snap = snapshot_json(&sessions);
        // compare without the clock so only real changes emit
        snap.as_object_mut().unwrap().remove("now");
        let key = snap.to_string();
        if key != last || last_emit.elapsed() >= Duration::from_secs(5) {
            snap["now"] = json!(now());
            // a closed pipe (noctalia reloaded) ends us instead of orphaning
            if writeln!(out, "{snap}").and_then(|_| out.flush()).is_err() {
                return ExitCode::SUCCESS;
            }
            last = key;
            last_emit = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(interval_ms));
    }
}

fn cmd_focus(id: &str) -> ExitCode {
    let Some(s) = collect(false).into_iter().find(|s| s.id == id || s.id.starts_with(id)) else {
        eprintln!("agentd: no session {id}");
        return ExitCode::FAILURE;
    };
    let Some(w) = s.window_id else {
        eprintln!("agentd: session {} has no niri window", s.id);
        return ExitCode::FAILURE;
    };
    if !niri_focus(w) {
        eprintln!("agentd: niri refused to focus window {w}");
        return ExitCode::FAILURE;
    }
    let mut s = s;
    if s.status == "done" {
        mark_idle(&mut s);
    }
    ExitCode::SUCCESS
}

// ── hook installation ────────────────────────────────────────────────────────

fn settings_path() -> PathBuf {
    let dir = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".claude"));
    dir.join("settings.json")
}

fn is_ours(group: &Value) -> bool {
    group
        .get("hooks")
        .and_then(Value::as_array)
        .map(|hs| hs.iter().any(|h| str_of(h, "command").contains("agentd hook")))
        .unwrap_or(false)
}

fn cmd_hooks(install: bool, command: &str) -> ExitCode {
    let path = settings_path();
    let raw = fs::read_to_string(&path).unwrap_or_else(|_| "{}".into());
    let mut settings: Value = match serde_json::from_str(&raw) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("agentd: {} is not valid JSON ({e}); not touching it", path.display());
            return ExitCode::FAILURE;
        }
    };
    let _ = fs::write(path.with_extension("json.bak-agentd"), &raw);
    let root = settings.as_object_mut().unwrap();
    let hooks = root.entry("hooks").or_insert_with(|| json!({}));
    let Some(hooks) = hooks.as_object_mut() else {
        eprintln!("agentd: \"hooks\" in settings.json is not an object");
        return ExitCode::FAILURE;
    };
    for (event, matcher) in HOOK_EVENTS {
        let list = hooks.entry(*event).or_insert_with(|| json!([]));
        let Some(arr) = list.as_array_mut() else { continue };
        arr.retain(|g| !is_ours(g));
        if install {
            let mut group = json!({"hooks": [{"type": "command", "command": command, "timeout": 5}]});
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
    if let Err(e) = fs::write(&path, serde_json::to_string_pretty(&settings).unwrap() + "\n") {
        eprintln!("agentd: writing {}: {e}", path.display());
        return ExitCode::FAILURE;
    }
    println!(
        "{} agentd hooks {} {}",
        if install { "installed" } else { "removed" },
        if install { "in" } else { "from" },
        path.display()
    );
    ExitCode::SUCCESS
}

const USAGE: &str = "usage: agentd <command>
  hook                 handle a Claude Code hook event (JSON on stdin)
  list [--json]        print live agent sessions
  watch [interval_ms]  stream a JSON snapshot line on every change
  focus <session-id>   focus the session's niri window
  install-hooks [cmd]  add hooks to ~/.claude/settings.json (cmd default: \"agentd hook\")
  uninstall-hooks      remove them again";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str);
    match arg(0) {
        Some("hook") => {
            cmd_hook(); // never fail: a broken hook must not get in Claude's way
            ExitCode::SUCCESS
        }
        Some("list") => {
            cmd_list(arg(1) == Some("--json"));
            ExitCode::SUCCESS
        }
        Some("watch") => cmd_watch(arg(1).and_then(|v| v.parse().ok()).unwrap_or(500).max(100)),
        Some("focus") => match arg(1) {
            Some(id) => cmd_focus(id),
            None => {
                eprintln!("{USAGE}");
                ExitCode::FAILURE
            }
        },
        Some("install-hooks") => cmd_hooks(true, arg(1).unwrap_or("agentd hook")),
        Some("uninstall-hooks") => cmd_hooks(false, ""),
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}
