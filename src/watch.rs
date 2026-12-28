//! Snapshots: live sessions with their window, multiplexer, transcript and git
//! info, and `agentd watch`, which streams one per change.

use crate::approve;
use crate::git::{branch, locate, repo, Here, Repo};
use crate::mux::{detect_mux, window_root, Mux};
use crate::niri::{by_pid, follow, niri_windows, Followed};
use crate::procfs::{alive, ancestors, terminal_cwd};
use crate::session::{home, load, lock, now, priority, save, session_path, state_dir, Session};
use crate::transcript::{transcript_usage, UsageCache};
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::{Duration, Instant, SystemTime};

pub type Cache<V> = HashMap<String, (Instant, V)>;

/// `make()`'s value for `key`, reused for `ttl`.
pub fn cached<V: Clone>(cache: &mut Cache<V>, key: String, ttl: Duration, make: impl FnOnce() -> V) -> V {
    if let Some((at, v)) = cache.get(&key) {
        if at.elapsed() < ttl {
            return v.clone();
        }
    }
    let v = make();
    cache.insert(key, (Instant::now(), v.clone()));
    v
}

/// (worktree, branch, common git dir)
type Place = (String, String, PathBuf);

const GIT_TTL: Duration = Duration::from_secs(3);

/// State carried between snapshots by `watch` (fresh for one-shot commands).
#[derive(Default)]
pub struct Ctx {
    tmux: Cache<Option<u32>>,
    usage: UsageCache,
    /// by (pid, pid_start): a process's environment never changes
    mux: HashMap<(u32, u64), Option<Mux>>,
    places: Cache<Option<Place>>,
    /// every repository a session ran in; `watch` keeps them in `repos_path()`
    repos: BTreeSet<PathBuf>,
    repo: Cache<Option<Repo>>,
    /// where the last focused window is: nothing is focused while the launcher is open
    here: Option<Here>,
    /// session files as of the state dir's mtime
    stored: Option<(Option<SystemTime>, Vec<Session>)>,
    niri: Option<Followed>,
}

/// The session files, re-read only when the state dir changed: adapters
/// write by rename, which always touches it.
fn stored(ctx: &mut Ctx) -> &[Session] {
    let dir = state_dir();
    let mtime = fs::metadata(&dir).and_then(|m| m.modified()).ok();
    if ctx.stored.as_ref().map(|(m, _)| *m) != Some(mtime) {
        let mut sessions = vec![];
        for e in fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = e.path();
            if path.extension().and_then(|x| x.to_str()) == Some("json") {
                sessions.extend(load(&path));
            }
        }
        ctx.stored = Some((mtime, sessions));
    }
    &ctx.stored.as_ref().unwrap().1
}

fn place(places: &mut Cache<Option<Place>>, cwd: &str) -> Option<Place> {
    cached(places, cwd.into(), GIT_TTL, || {
        let p = locate(Path::new(cwd))?;
        let worktree = p.worktree.canonicalize().unwrap_or(p.worktree);
        Some((worktree.to_string_lossy().into(), branch(&p.git), p.common))
    })
}

/// Live sessions (dead ones are pruned) with mux, window, transcript and git info.
/// With `mark_seen`, a "done" session whose window is focused becomes idle.
pub fn collect(ctx: &mut Ctx, mark_seen: bool) -> Vec<Session> {
    let mut out = vec![];
    for s in stored(ctx) {
        if alive(s.pid, s.pid_start) {
            out.push(s.clone());
        } else if let Some(path) = session_path(&s.id) {
            let _ = fs::remove_file(path);
        }
    }
    if !out.is_empty() {
        let followed = ctx.niri.as_ref().and_then(|f| f.lock().unwrap().as_ref().map(by_pid));
        let wins = followed.unwrap_or_else(niri_windows);
        let mut mux = HashMap::new();
        for s in out.iter_mut() {
            let key = (s.pid, s.pid_start);
            s.mux = ctx.mux.remove(&key).unwrap_or_else(|| detect_mux(s.pid));
            mux.insert(key, s.mux.clone());
            let root = window_root(s, &mut ctx.tmux);
            if let Some(w) = ancestors(root).iter().find_map(|p| wins.get(p)) {
                // a terminal pid with several windows: prefer the focused one
                let w = w.iter().find(|w| w.focused).unwrap_or(&w[0]);
                s.window_id = Some(w.id);
                s.focused = w.focused;
            }
            if !s.transcript.is_empty() {
                if let Some(u) = transcript_usage(&s.transcript, &mut ctx.usage) {
                    s.context_tokens = u.tokens;
                    s.model = u.model;
                    // Esc fires no hook; the transcript records it after our last update
                    if u.interrupted && matches!(s.status.as_str(), "working" | "blocked") && u.mtime_ms > s.saved_ms {
                        mark_idle(s, Some("Interrupted"));
                    }
                }
            }
            if mark_seen && s.status == "done" && s.focused {
                mark_idle(s, None);
            }
            // a hook Claude cancelled (answered in the terminal) leaves its pid behind
            if s.asking_pid != 0 && !(s.status == "blocked" && alive(s.asking_pid, 0)) {
                s.asking_pid = 0;
            }
            if !s.cwd.is_empty() {
                if let Some((worktree, branch, common)) = place(&mut ctx.places, &s.cwd) {
                    s.worktree = worktree;
                    s.branch = branch;
                    ctx.repos.insert(common);
                }
            }
        }
        ctx.mux = mux;
    }
    out.sort_by(|a, b| priority(&a.status).cmp(&priority(&b.status)).then(b.updated.cmp(&a.updated)));
    out
}

/// Follow the focused window: its agent's folder, else the one its terminal is in.
fn update_here(ctx: &mut Ctx, sessions: &[Session]) {
    let focused = ctx.niri.as_ref().and_then(|f| f.lock().unwrap().as_ref()?.values().find(|w| w.1).map(|w| w.0));
    let Some(pid) = focused else { return };
    let agent = sessions.iter().find(|s| s.focused && !s.cwd.is_empty()).map(|s| s.cwd.clone());
    let cwd = agent.or_else(|| terminal_cwd(pid).map(|p| p.to_string_lossy().into()));
    ctx.here = cwd.and_then(|cwd| {
        let (worktree, branch, common) = place(&mut ctx.places, &cwd)?;
        let repo = cached(&mut ctx.repo, common.to_string_lossy().into(), GIT_TTL, || repo(&common))?;
        Some(Here { worktree, branch, repo })
    });
}

fn repos_path() -> PathBuf {
    home().join(".local/state/agentd/repos")
}

/// Common git dirs, one per line: `/worktree` and `/wt` still know them after a reboot.
fn load_repos() -> BTreeSet<PathBuf> {
    fs::read_to_string(repos_path()).unwrap_or_default().lines().map(PathBuf::from).collect()
}

fn save_repos(repos: &BTreeSet<PathBuf>) {
    let path = repos_path();
    let text: String = repos.iter().map(|r| format!("{}\n", r.display())).collect();
    let tmp = path.with_extension("tmp");
    let _ = fs::create_dir_all(path.parent().unwrap());
    let _ = fs::write(&tmp, text).and_then(|_| fs::rename(&tmp, &path));
}

/// The repositories sessions have run in, with their worktrees.
pub fn repos(ctx: &mut Ctx) -> Vec<Repo> {
    let mut out = vec![];
    let cache = &mut ctx.repo;
    ctx.repos.retain(|common| {
        let found = cached(cache, common.to_string_lossy().into(), GIT_TTL, || repo(common));
        out.extend(found.clone());
        found.is_some()
    });
    out.sort_by(|a, b| a.name.cmp(&b.name).then(a.root.cmp(&b.root)));
    out
}

/// -> idle, re-reading first so an adapter write that just landed wins.
pub fn mark_idle(s: &mut Session, detail: Option<&str>) {
    let Some(path) = session_path(&s.id) else { return };
    let _lock = lock();
    let Some(mut cur) = load(&path) else { return };
    if cur.status != s.status || cur.updated != s.updated {
        return;
    }
    for t in [&mut cur, &mut *s] {
        t.set_status("idle");
        if let Some(d) = detail {
            t.detail = d.to_string();
        }
    }
    let _ = save(&cur);
}

pub fn snapshot_json(sessions: &[Session], repos: &[Repo]) -> Value {
    let count = |st: &str| sessions.iter().filter(|s| s.status == st).count();
    json!({
        "sessions": sessions,
        "repos": repos,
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

pub fn find_session(id: &str) -> Option<Session> {
    collect(&mut Ctx::default(), false).into_iter().find(|s| s.id == id || s.id.starts_with(id))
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

pub fn cmd_watch(interval_ms: u64, bell: bool) -> ExitCode {
    let mut out = std::io::stdout().lock();
    let (wake, woken) = channel();
    let mut known = load_repos();
    let mut ctx = Ctx { niri: Some(follow(wake)), repos: known.clone(), ..Default::default() };
    let interval = Duration::from_millis(interval_ms);
    let mut last = String::new();
    let mut last_emit = Instant::now() - Duration::from_secs(3600);
    let mut previous: Option<HashMap<String, String>> = None;
    let mut focused: Option<Vec<String>> = None;
    loop {
        let sessions = collect(&mut ctx, true);
        let now_focused: Vec<String> = sessions.iter().filter(|s| s.focused).map(|s| s.id.clone()).collect();
        if focused.as_ref() != Some(&now_focused) {
            approve::publish(&now_focused.iter().map(String::as_str).collect::<Vec<_>>());
            focused = Some(now_focused);
        }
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

        let mut snap = snapshot_json(&sessions, &repos(&mut ctx));
        update_here(&mut ctx, &sessions);
        snap["here"] = json!(ctx.here);
        if ctx.repos != known {
            known = ctx.repos.clone();
            save_repos(&known);
        }
        // compare without the clock so only real changes emit
        snap.as_object_mut().unwrap().remove("now");
        let key = snap.to_string();
        if key != last || last_emit.elapsed() >= Duration::from_secs(5) {
            snap["now"] = json!(now());
            // a closed pipe (noctalia reloaded) ends us instead of orphaning
            if writeln!(out, "{snap}").and_then(|_| out.flush()).is_err() {
                approve::unpublish();
                return ExitCode::SUCCESS;
            }
            last = key;
            last_emit = Instant::now();
        }
        // a rebuild replaced our binary: exit so the plugin starts the new one
        if fs::read_link("/proc/self/exe").is_ok_and(|p| p.to_string_lossy().ends_with(" (deleted)")) {
            approve::unpublish();
            return ExitCode::SUCCESS;
        }
        // niri events wake us early; without niri, poll
        if let Err(RecvTimeoutError::Disconnected) = woken.recv_timeout(interval) {
            std::thread::sleep(interval);
        }
        while woken.try_recv().is_ok() {}
    }
}
