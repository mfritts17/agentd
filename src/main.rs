//! agentd: tracks coding-agent sessions and maps them to niri windows.
//!
//! Agents report through adapters that all write the same per-session JSON file
//! under $XDG_RUNTIME_DIR/agentd/sessions:
//!   - Claude Code and Gemini CLI hooks call `agentd hook [--agent gemini]`
//!   - Codex's `notify` program calls `agentd codex-notify <json>`
//!   - anything else can call `agentd report --agent X --id Y --status Z`
//! `agentd watch` streams a snapshot line whenever anything changes (the Noctalia
//! plugin reads it), and `agentd focus` jumps to a session's window, selecting
//! its tmux pane or kitty tab first.
//!
//! Statuses (herdr-style): blocked (needs you) > done (finished, not yet seen)
//! > working > idle. A "done" session turns idle once its window is focused.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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

const STATUSES: &[&str] = &["blocked", "done", "working", "idle"];
const CODEX_NOTIFY_LINE: &str = "notify = [\"agentd\", \"codex-notify\"]";

/// How to reach a session inside a terminal multiplexer or a tabbed terminal.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
struct Mux {
    kind: String,   // "tmux" | "kitty"
    target: String, // tmux pane id ("%3") | kitty window id
    socket: String, // tmux socket path | kitty listen_on address
}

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
    /// when the current working stretch began (0 when not working)
    #[serde(default)]
    working_since: u64,
    #[serde(default)]
    transcript: String,
    // ── derived by snapshots; cleared before saving ──
    #[serde(default)]
    model: String,
    #[serde(default)]
    context_tokens: u64,
    #[serde(default)]
    mux: Option<Mux>,
    #[serde(default)]
    window_id: Option<u64>,
    #[serde(default)]
    focused: bool,
}

impl Session {
    fn set_status(&mut self, status: &str) {
        if status == "working" && self.status != "working" {
            self.working_since = now();
        } else if status != "working" {
            self.working_since = 0;
        }
        self.status = status.to_string();
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default())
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

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn session_path(id: &str) -> Option<PathBuf> {
    // ids become file names: refuse anything that could escape the dir
    valid_id(id).then(|| state_dir().join(format!("{id}.json")))
}

fn load(path: &Path) -> Option<Session> {
    serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
}

fn save(s: &Session) -> std::io::Result<()> {
    let Some(path) = session_path(&s.id) else { return Ok(()) };
    fs::create_dir_all(path.parent().unwrap())?;
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut stored = s.clone();
    stored.model.clear();
    stored.context_tokens = 0;
    stored.mux = None;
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
    // after "comm) ": state(0) ppid(1) ... starttime (field 22 overall) is index 19
    Some((f.get(1)?.parse().ok()?, f.get(19)?.parse().ok()?))
}

fn proc_comm(pid: u32) -> String {
    fs::read_to_string(format!("/proc/{pid}/comm")).unwrap_or_default().trim().to_string()
}

fn proc_args(pid: u32) -> Vec<String> {
    fs::read(format!("/proc/{pid}/cmdline"))
        .unwrap_or_default()
        .split(|b| *b == 0)
        .filter(|a| !a.is_empty())
        .map(|a| String::from_utf8_lossy(a).to_string())
        .collect()
}

fn proc_env(pid: u32) -> HashMap<String, String> {
    fs::read(format!("/proc/{pid}/environ"))
        .unwrap_or_default()
        .split(|b| *b == 0)
        .filter_map(|kv| {
            let kv = String::from_utf8_lossy(kv);
            let (k, v) = kv.split_once('=')?;
            Some((k.to_string(), v.to_string()))
        })
        .collect()
}

fn alive(pid: u32, start: u64) -> bool {
    match proc_stat(pid) {
        Some((_, st)) => start == 0 || st == start,
        None => false,
    }
}

fn base(s: &str) -> &str {
    s.rsplit('/').next().unwrap_or(s)
}

/// Is `pid` the agent called `name`? Matches the process name, or the program
/// or script it runs (node-based CLIs show up as `node .../bin/gemini`).
fn is_agent(pid: u32, name: &str) -> bool {
    let args = proc_args(pid);
    if args.iter().any(|a| a.contains("agentd")) {
        return false; // the hook's own `sh -c "agentd hook --agent gemini"`
    }
    proc_comm(pid).contains(name) || args.iter().take(2).any(|a| base(a).contains(name))
}

/// Walk up from our parent to the agent process; fall back to the parent.
fn find_agent_pid(name: &str) -> u32 {
    let parent = std::os::unix::process::parent_id();
    ancestors(parent).into_iter().take(8).find(|p| is_agent(*p, name)).unwrap_or(parent)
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

fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let out = Command::new(cmd).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).to_string())
}

// ── session updates (shared by every adapter) ────────────────────────────────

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
            let s = if k == "file_path" || k == "path" { base(s) } else { s };
            return truncate(s, 70);
        }
    }
    String::new()
}

fn project_name(p: &str) -> String {
    let home = home();
    if !p.is_empty() && Path::new(p) == home {
        return "~".into();
    }
    base(p.trim_end_matches('/')).to_string()
}

/// The stored session for `id`, or a new one attached to the agent process.
fn load_or_new(id: &str, agent: &str, pid: Option<u32>) -> Option<(PathBuf, Session)> {
    let path = session_path(id)?;
    let s = load(&path).unwrap_or_else(|| {
        let pid = pid.unwrap_or_else(|| find_agent_pid(agent));
        Session {
            id: id.to_string(),
            agent: agent.to_string(),
            pid,
            pid_start: proc_stat(pid).map(|(_, st)| st).unwrap_or(0),
            status: "idle".into(),
            started: now(),
            ..Default::default()
        }
    });
    Some((path, s))
}

fn set_cwd(s: &mut Session, cwd: &str) {
    if !cwd.is_empty() {
        s.cwd = cwd.to_string();
        s.project = project_name(cwd);
    }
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
fn cmd_hook(agent: &str) {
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
            let tool = str_of(&v, "tool_name");
            let sum = tool_summary(v.get("tool_input").unwrap_or(&Value::Null));
            s.detail = if sum.is_empty() { tool.to_string() } else { format!("{tool}: {sum}") };
        }
        "PostToolUse" => s.set_status("working"),
        "PermissionRequest" => {
            s.set_status("blocked");
            s.detail = format!("Permission: {}", str_of(&v, "tool_name"));
        }
        "Notification" => {
            let kind = str_of(&v, "notification_type");
            let msg = str_of(&v, "message");
            let needs_you = matches!(kind, "permission_prompt" | "elicitation_dialog" | "ToolPermission")
                || (kind.is_empty() && msg.to_lowercase().contains("permission"));
            if needs_you {
                s.set_status("blocked");
                if !msg.is_empty() {
                    s.detail = truncate(msg, 90);
                }
            }
        }
        "Stop" => {
            s.set_status("done");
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
}

/// `agentd codex-notify <json>`: Codex's `notify` program. Codex only reports
/// finished turns, so its sessions go straight to "done".
fn cmd_codex_notify(arg: Option<&str>) {
    let Some(v) = arg.and_then(|a| serde_json::from_str::<Value>(a).ok()) else { return };
    if str_of(&v, "type") != "agent-turn-complete" {
        return;
    }
    let Some((_, mut s)) = load_or_new(str_of(&v, "thread-id"), "codex", None) else { return };
    set_cwd(&mut s, str_of(&v, "cwd"));
    if let Some(last) = v.get("input-messages").and_then(Value::as_array).and_then(|m| m.last()) {
        s.prompt = truncate(last.as_str().unwrap_or(""), 120);
    }
    let last = truncate(str_of(&v, "last-assistant-message"), 90);
    s.set_status("done");
    s.detail = if last.is_empty() { "Finished".into() } else { last };
    s.updated = now();
    let _ = save(&s);
}

fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

/// `agentd report`: the generic adapter for agents without a built-in one.
fn cmd_report(args: &[String]) -> ExitCode {
    let (Some(agent), Some(id), Some(status)) = (flag(args, "--agent"), flag(args, "--id"), flag(args, "--status"))
    else {
        eprintln!("usage: agentd report --agent NAME --id ID --status blocked|done|working|idle|end [--detail TEXT] [--prompt TEXT] [--cwd DIR] [--pid PID]");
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
        Err(e) => {
            eprintln!("agentd: {e}");
            ExitCode::FAILURE
        }
    }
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

// ── multiplexers: tmux panes, kitty tabs ─────────────────────────────────────

/// Where a session lives inside tmux or kitty, from the agent's environment.
fn detect_mux(pid: u32) -> Option<Mux> {
    let env = proc_env(pid);
    if let (Some(tmux), Some(pane)) = (env.get("TMUX"), env.get("TMUX_PANE")) {
        let socket = tmux.split(',').next().unwrap_or("").to_string();
        if !socket.is_empty() && pane.starts_with('%') {
            return Some(Mux { kind: "tmux".into(), target: pane.clone(), socket });
        }
    }
    if let (Some(win), Some(listen)) = (env.get("KITTY_WINDOW_ID"), env.get("KITTY_LISTEN_ON")) {
        if win.chars().all(|c| c.is_ascii_digit()) {
            return Some(Mux { kind: "kitty".into(), target: win.clone(), socket: listen.clone() });
        }
    }
    None
}

fn tmux(m: &Mux, args: &[&str]) -> Option<String> {
    let mut full = vec!["-S", m.socket.as_str()];
    full.extend_from_slice(args);
    run("tmux", &full)
}

/// The tmux client to show a pane on: (client pid, client tty). Prefers a
/// client already attached to the pane's session, else the most recently active.
fn tmux_client(m: &Mux) -> Option<(u32, String)> {
    let session = tmux(m, &["display-message", "-p", "-t", &m.target, "#{session_name}"])?;
    let session = session.trim();
    let clients = tmux(m, &["list-clients", "-F", "#{client_activity} #{client_pid} #{client_tty} #{session_name}"])?;
    let mut rows: Vec<(u64, u32, String, String)> = clients
        .lines()
        .filter_map(|l| {
            let mut f = l.splitn(4, ' ');
            Some((f.next()?.parse().ok()?, f.next()?.parse().ok()?, f.next()?.to_string(), f.next()?.to_string()))
        })
        .collect();
    rows.sort_by(|a, b| (b.3 == session).cmp(&(a.3 == session)).then(b.0.cmp(&a.0)));
    rows.into_iter().next().map(|r| (r.1, r.2))
}

/// The process whose niri window shows this session: the agent itself, or for
/// tmux the terminal running the attached client.
fn window_root(s: &Session, tmux_cache: &mut HashMap<String, (Instant, Option<u32>)>) -> u32 {
    match &s.mux {
        Some(m) if m.kind == "tmux" => {
            let key = format!("{}|{}", m.socket, m.target);
            if let Some((at, pid)) = tmux_cache.get(&key) {
                if at.elapsed() < Duration::from_secs(3) {
                    return pid.unwrap_or(s.pid);
                }
            }
            let pid = tmux_client(m).map(|(pid, _)| pid);
            tmux_cache.insert(key, (Instant::now(), pid));
            pid.unwrap_or(s.pid)
        }
        _ => s.pid,
    }
}

/// Select the session's pane/tab inside its multiplexer; returns the pid whose
/// window should then get niri focus.
fn mux_select(s: &Session) -> u32 {
    match &s.mux {
        Some(m) if m.kind == "tmux" => {
            let _ = tmux(m, &["select-window", "-t", &m.target, ";", "select-pane", "-t", &m.target]);
            match tmux_client(m) {
                Some((pid, tty)) => {
                    let _ = tmux(m, &["switch-client", "-c", &tty, "-t", &m.target]);
                    pid
                }
                None => s.pid,
            }
        }
        Some(m) if m.kind == "kitty" => {
            let _ = run("kitty", &["@", "--to", &m.socket, "focus-window", "--match", &format!("id:{}", m.target)]);
            s.pid
        }
        _ => s.pid,
    }
}

// ── transcripts: context size and model (Claude Code) ────────────────────────

type UsageCache = HashMap<String, ((u64, u64), Option<(u64, String)>)>;

/// Context tokens and model of the last main-thread assistant turn.
fn transcript_usage(path: &str, cache: &mut UsageCache) -> Option<(u64, String)> {
    let meta = fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_millis() as u64;
    let key = (meta.len(), mtime);
    if let Some((k, v)) = cache.get(path) {
        if *k == key {
            return v.clone();
        }
    }
    let mut f = fs::File::open(path).ok()?;
    let tail = 512 * 1024;
    f.seek(SeekFrom::Start(meta.len().saturating_sub(tail))).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    let found = text.lines().rev().find_map(|line| {
        if !line.contains("\"usage\"") {
            return None;
        }
        let v: Value = serde_json::from_str(line).ok()?;
        if str_of(&v, "type") != "assistant" || v.get("isSidechain").and_then(Value::as_bool) == Some(true) {
            return None;
        }
        let u = v.pointer("/message/usage")?;
        let n = |k: &str| u.get(k).and_then(Value::as_u64).unwrap_or(0);
        let tokens = n("input_tokens") + n("cache_creation_input_tokens") + n("cache_read_input_tokens");
        let model = v.pointer("/message/model").and_then(Value::as_str).unwrap_or("").to_string();
        Some((tokens, model))
    });
    cache.insert(path.to_string(), (key, found.clone()));
    found
}

// ── snapshots ────────────────────────────────────────────────────────────────

fn priority(status: &str) -> usize {
    STATUSES.iter().position(|s| *s == status).unwrap_or(STATUSES.len())
}

/// State carried between snapshots by `watch` (fresh for one-shot commands).
#[derive(Default)]
struct Ctx {
    tmux: HashMap<String, (Instant, Option<u32>)>,
    usage: UsageCache,
}

/// Live sessions (dead ones are pruned) with mux, window and transcript info.
/// With `mark_seen`, a "done" session whose window is focused becomes idle.
fn collect(ctx: &mut Ctx, mark_seen: bool) -> Vec<Session> {
    let mut out = vec![];
    let Ok(entries) = fs::read_dir(state_dir()) else { return out };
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
            s.mux = detect_mux(s.pid);
            let root = window_root(s, &mut ctx.tmux);
            if let Some(w) = ancestors(root).iter().find_map(|p| wins.get(p)) {
                // a terminal pid with several windows: prefer the focused one
                let w = w.iter().find(|w| w.focused).unwrap_or(&w[0]);
                s.window_id = Some(w.id);
                s.focused = w.focused;
            }
            if !s.transcript.is_empty() {
                if let Some((tokens, model)) = transcript_usage(&s.transcript, &mut ctx.usage) {
                    s.context_tokens = tokens;
                    s.model = model;
                }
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
    let Some(path) = session_path(&s.id) else { return };
    if let Some(mut cur) = load(&path) {
        if cur.status == "done" && cur.updated == s.updated {
            cur.set_status("idle");
            let _ = save(&cur);
            s.status = "idle".into();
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

fn find_session(id: &str) -> Option<Session> {
    collect(&mut Ctx::default(), false).into_iter().find(|s| s.id == id || s.id.starts_with(id))
}

fn cmd_list(as_json: bool) {
    let sessions = collect(&mut Ctx::default(), false);
    if as_json {
        println!("{}", snapshot_json(&sessions));
        return;
    }
    if sessions.is_empty() {
        println!("no agent sessions");
    }
    for s in &sessions {
        println!(
            "{:<8} {:<7} {:<20} {:<6} {}",
            s.status,
            s.agent,
            s.project,
            s.window_id.map(|w| w.to_string()).unwrap_or_else(|| "-".into()),
            s.detail
        );
    }
}

/// Ring the terminal bell on the agent's tty. An unfocused terminal turns the
/// bell into an urgency request, which niri shows as an urgent window.
fn ring_bell(s: &Session) {
    // the nearest process on a terminal: an agent spawned by a wrapper (e.g.
    // `claude remote-control`) may have a socket for stdin while its parent
    // sits on the pty
    let Some(tty) = ancestors(s.pid).into_iter().take(4).find_map(|p| {
        let t = fs::read_link(format!("/proc/{p}/fd/0")).ok()?;
        t.to_string_lossy().starts_with("/dev/pts/").then_some(t)
    }) else {
        return;
    };
    if let Ok(mut f) = fs::OpenOptions::new().write(true).open(tty) {
        let _ = f.write_all(b"\x07");
    }
}

fn cmd_watch(interval_ms: u64, bell: bool) -> ExitCode {
    let mut out = std::io::stdout().lock();
    let mut ctx = Ctx::default();
    let mut last = String::new();
    let mut last_emit = Instant::now() - Duration::from_secs(3600);
    let mut previous: Option<HashMap<String, String>> = None;
    loop {
        let sessions = collect(&mut ctx, true);
        if bell {
            if let Some(prev) = &previous {
                for s in &sessions {
                    if s.status == "blocked" && !s.focused && prev.get(&s.id).map(String::as_str) != Some("blocked") {
                        ring_bell(s);
                    }
                }
            }
        }
        previous = Some(sessions.iter().map(|s| (s.id.clone(), s.status.clone())).collect());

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

fn fail(msg: String) -> ExitCode {
    eprintln!("agentd: {msg}");
    ExitCode::FAILURE
}

fn cmd_focus(id: &str) -> ExitCode {
    let Some(mut s) = find_session(id) else { return fail(format!("no session {id}")) };
    let root = mux_select(&s);
    let wins = niri_windows();
    let Some(w) = ancestors(root).iter().find_map(|p| wins.get(p)).map(|w| w[0].id) else {
        return fail(format!("session {} has no niri window", s.id));
    };
    if !niri_focus(w) {
        return fail(format!("niri refused to focus window {w}"));
    }
    if s.status == "done" {
        mark_idle(&mut s);
    }
    ExitCode::SUCCESS
}

/// Interrupt the agent's current turn by sending Esc to its pane/tab. Needs
/// tmux or kitty: a plain terminal offers no way to type into it.
fn cmd_interrupt(id: &str) -> ExitCode {
    let Some(s) = find_session(id) else { return fail(format!("no session {id}")) };
    let ok = match &s.mux {
        Some(m) if m.kind == "tmux" => tmux(m, &["send-keys", "-t", &m.target, "Escape"]).is_some(),
        Some(m) if m.kind == "kitty" => run(
            "kitty",
            &["@", "--to", &m.socket, "send-text", "--match", &format!("id:{}", m.target), "\\x1b"],
        )
        .is_some(),
        _ => return fail("interrupt needs the session to run in tmux or kitty (with remote control)".into()),
    };
    if ok { ExitCode::SUCCESS } else { fail("could not send Esc to the session".into()) }
}

/// End the session: SIGTERM to the agent process.
fn cmd_stop(id: &str) -> ExitCode {
    let Some(s) = find_session(id) else { return fail(format!("no session {id}")) };
    if !alive(s.pid, s.pid_start) {
        return fail("session already gone".into());
    }
    match run("kill", &["-TERM", &s.pid.to_string()]) {
        Some(_) => ExitCode::SUCCESS,
        None => fail(format!("could not signal pid {}", s.pid)),
    }
}

// ── hook installation ────────────────────────────────────────────────────────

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

fn cmd_hooks(install: bool, args: &[String]) -> ExitCode {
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

const USAGE: &str = "usage: agentd <command>
  hook [--agent gemini]          handle a Claude Code / Gemini CLI hook event (JSON on stdin)
  codex-notify <json>            handle a Codex `notify` event
  report --agent A --id I --status S [--detail D] [--prompt P] [--cwd C] [--pid N]
                                 report a session for any other agent (status end removes it)
  list [--json]                  print live agent sessions
  watch [interval_ms] [--bell]   stream a JSON snapshot line on every change;
                                 --bell rings an unfocused agent's terminal when it needs you
  focus <id>                     focus the session's tmux pane / kitty tab and niri window
  interrupt <id>                 send Esc to the session (tmux or kitty only)
  stop <id>                      end the session (SIGTERM)
  install-hooks [--agent claude|gemini|codex] [cmd]
  uninstall-hooks [--agent claude|gemini|codex]";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let arg = |i: usize| args.get(i).map(String::as_str);
    let rest = if args.is_empty() { &args[..] } else { &args[1..] };
    let id_cmd = |f: fn(&str) -> ExitCode| match arg(1) {
        Some(id) => f(id),
        None => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    };
    match arg(0) {
        Some("hook") => {
            // never fail: a broken hook must not get in the agent's way
            cmd_hook(flag(rest, "--agent").unwrap_or("claude"));
            ExitCode::SUCCESS
        }
        Some("codex-notify") => {
            cmd_codex_notify(args.last().map(String::as_str).filter(|_| args.len() > 1));
            ExitCode::SUCCESS
        }
        Some("report") => cmd_report(rest),
        Some("list") => {
            cmd_list(rest.iter().any(|a| a == "--json"));
            ExitCode::SUCCESS
        }
        Some("watch") => {
            let interval = rest.iter().find_map(|a| a.parse().ok()).unwrap_or(500u64).max(100);
            cmd_watch(interval, rest.iter().any(|a| a == "--bell"))
        }
        Some("focus") => id_cmd(cmd_focus),
        Some("interrupt") => id_cmd(cmd_interrupt),
        Some("stop") => id_cmd(cmd_stop),
        Some("install-hooks") => cmd_hooks(true, rest),
        Some("uninstall-hooks") => cmd_hooks(false, rest),
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}
