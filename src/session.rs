//! The per-session state file every adapter writes and `watch` reads.

use crate::mux::Mux;
use crate::procfs::{base, find_agent_pid, proc_stat};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::fs;
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::sync::mpsc::Sender;
use std::time::{SystemTime, UNIX_EPOCH};

pub const STATUSES: &[&str] = &["blocked", "working", "idle"];

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug, Default)]
pub struct Session {
    pub id: String,
    pub agent: String,
    pub pid: u32,
    #[serde(default)]
    pub pid_start: u64,
    pub cwd: String,
    #[serde(default)]
    pub project: String,
    pub status: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub prompt: String,
    pub started: u64,
    pub updated: u64,
    /// when the current status began
    #[serde(default)]
    pub since: u64,
    /// seconds spent working / waiting on you, over finished stretches
    #[serde(default)]
    pub worked: u64,
    #[serde(default)]
    pub waited: u64,
    /// when you last went to its window
    #[serde(default)]
    pub visited: u64,
    #[serde(default)]
    pub transcript: String,
    /// the hook waiting for a Noctalia answer to a permission prompt (0: none)
    #[serde(default)]
    pub asking_pid: u32,
    /// what the permission prompt asks to run, in full
    #[serde(default)]
    pub request: String,
    // ── derived by snapshots; cleared before saving ──
    #[serde(default)]
    pub model: String,
    #[serde(default)]
    pub first_prompt: String,
    #[serde(default)]
    pub context_tokens: u64,
    #[serde(default)]
    pub mux: Option<Mux>,
    #[serde(default)]
    pub window_id: Option<u64>,
    #[serde(default)]
    pub focused: bool,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub repo: String,
    /// when the state file was last written, in ms
    #[serde(skip)]
    pub saved_ms: u64,
}

impl Session {
    pub fn set_status(&mut self, status: &str) {
        if status == self.status {
            return;
        }
        let spent = if self.since > 0 { now().saturating_sub(self.since) } else { 0 };
        match self.status.as_str() {
            "working" => self.worked += spent,
            "blocked" => self.waited += spent,
            _ => {}
        }
        self.since = now();
        self.status = status.to_string();
    }
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

pub fn home() -> PathBuf {
    PathBuf::from(std::env::var("HOME").unwrap_or_default())
}

pub fn state_dir() -> PathBuf {
    // never a shared /tmp path: anyone could plant sessions there for `stop` to kill
    let base = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(|| home().join(".cache"));
    base.join("agentd").join("sessions")
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

pub fn session_path(id: &str) -> Option<PathBuf> {
    // ids become file names: refuse anything that could escape the dir
    valid_id(id).then(|| state_dir().join(format!("{id}.json")))
}

pub fn load(path: &Path) -> Option<Session> {
    let mut s: Session = serde_json::from_str(&fs::read_to_string(path).ok()?).ok()?;
    let modified = fs::metadata(path).and_then(|m| m.modified()).ok();
    s.saved_ms = modified.and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| d.as_millis() as u64);
    Some(s)
}

pub fn save(s: &Session) -> std::io::Result<()> {
    let Some(path) = session_path(&s.id) else { return Ok(()) };
    fs::create_dir_all(path.parent().unwrap())?;
    let tmp = path.with_extension(format!("tmp.{}", std::process::id()));
    let mut stored = s.clone();
    stored.model.clear();
    stored.first_prompt.clear();
    stored.context_tokens = 0;
    stored.mux = None;
    stored.window_id = None;
    stored.focused = false;
    stored.branch.clear();
    stored.repo.clear();
    fs::write(&tmp, serde_json::to_vec(&stored)?)?;
    fs::rename(tmp, path)?;
    notify();
    Ok(())
}

/// End a session.
pub fn remove(path: &Path) {
    let _ = fs::remove_file(path);
    notify();
}

/// Why `watch` woke up.
#[derive(PartialEq)]
pub enum Wake {
    Sessions,
    Windows,
}

fn wake_path() -> PathBuf {
    state_dir().with_file_name("watch.sock")
}

/// Tell `watch` the session files changed. Never blocks: it polls them anyway.
fn notify() {
    let _ = UnixDatagram::unbound().and_then(|s| {
        s.set_nonblocking(true)?;
        s.send_to(&[0], wake_path())
    });
}

/// Pass on `notify()` from other agentd processes, on a thread.
pub fn listen(wake: Sender<Wake>) {
    let path = wake_path();
    let _ = fs::create_dir_all(state_dir());
    let _ = fs::remove_file(&path);
    let Ok(socket) = UnixDatagram::bind(path) else { return };
    std::thread::spawn(move || while socket.recv(&mut [0]).is_ok() && wake.send(Wake::Sessions).is_ok() {});
}

/// Held across a load-modify-save, so parallel hooks of one session don't
/// overwrite each other. Released on drop.
pub fn lock() -> Option<fs::File> {
    let dir = state_dir();
    fs::create_dir_all(&dir).ok()?;
    let f = fs::File::open(dir).ok()?;
    f.lock().ok()?;
    Some(f)
}

pub fn truncate(s: &str, n: usize) -> String {
    let line = s.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim();
    if line.chars().count() <= n {
        line.to_string()
    } else {
        format!("{}…", line.chars().take(n).collect::<String>())
    }
}

pub fn str_of<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn project_name(p: &str) -> String {
    let home = home();
    if !p.is_empty() && Path::new(p) == home {
        return "~".into();
    }
    base(p.trim_end_matches('/')).to_string()
}

/// The stored session for `id`, or a new one attached to the agent process.
pub fn load_or_new(id: &str, agent: &str, pid: Option<u32>) -> Option<(PathBuf, Session)> {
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
            since: now(),
            ..Default::default()
        }
    });
    Some((path, s))
}

pub fn set_cwd(s: &mut Session, cwd: &str) {
    if !cwd.is_empty() {
        s.cwd = cwd.to_string();
        s.project = project_name(cwd);
    }
}
