//! Permission prompts answered from Noctalia, like a polkit agent: the
//! PermissionRequest hook waits for `agentd decide` and hands Claude the answer,
//! while Claude also asks in its terminal and takes whichever comes first. The
//! hook only waits while `watch` runs (so a dialog can show) and the agent's
//! window isn't focused; focusing it ends the wait.

use crate::fail;
use crate::procfs::alive;
use crate::session::{load, lock, save, session_path, state_dir};
use crate::watch::find_session;
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

/// Below the hook timeout `install-hooks` sets for PermissionRequest (600 s).
const MAX_WAIT: Duration = Duration::from_secs(590);

fn watcher_path() -> PathBuf {
    state_dir().with_file_name("watch.json")
}

fn decision_path(id: &str) -> Option<PathBuf> {
    session_path(id).map(|p| p.with_extension("decision"))
}

/// Written by `watch` whenever the set of focused sessions changes.
pub fn publish(focused: &[&str]) {
    let me = std::process::id();
    let start = crate::procfs::proc_stat(me).map(|(_, st)| st).unwrap_or(0);
    let path = watcher_path();
    let tmp = path.with_extension(format!("tmp.{me}"));
    let body = json!({"pid": me, "pid_start": start, "focused": focused});
    if fs::write(&tmp, body.to_string()).is_ok() {
        let _ = fs::rename(tmp, path);
    }
}

pub fn unpublish() {
    let _ = fs::remove_file(watcher_path());
}

/// A running `watch` can show the request, and the agent's window isn't focused.
pub fn answerable(id: &str) -> bool {
    let Some(w) = fs::read_to_string(watcher_path()).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else {
        return false;
    };
    let n = |k: &str| w.get(k).and_then(Value::as_u64).unwrap_or(0);
    let focused = w.get("focused").and_then(Value::as_array).is_some_and(|f| f.iter().any(|v| v == id));
    alive(n("pid") as u32, n("pid_start")) && !focused
}

fn finish(id: &str, answer: Option<&str>) {
    let _lock = lock();
    let Some(mut s) = session_path(id).and_then(|p| load(&p)) else { return };
    if s.asking_pid != std::process::id() {
        return;
    }
    s.asking_pid = 0;
    if let Some(a) = answer {
        s.set_status("working");
        s.detail = if a == "allow" { "Allowed from Noctalia" } else { "Denied from Noctalia" }.into();
    }
    let _ = save(&s);
}

/// Wait for an answer to session `id`'s permission prompt, which the hook
/// marked with its pid; None leaves it to the terminal.
pub fn await_answer(id: &str) -> Option<String> {
    let path = decision_path(id)?;
    let _ = fs::remove_file(&path);
    let deadline = Instant::now() + MAX_WAIT;
    let answer = loop {
        if let Ok(a) = fs::read_to_string(&path) {
            let _ = fs::remove_file(&path);
            break Some(a);
        }
        let still_blocked = session_path(id).and_then(|p| load(&p)).is_some_and(|s| s.status == "blocked");
        if !still_blocked || !answerable(id) || Instant::now() > deadline {
            break None;
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    let answer = answer.filter(|a| a == "allow" || a == "deny");
    finish(id, answer.as_deref());
    answer
}

/// The hook's stdout for an answer.
pub fn decision_json(answer: &str) -> Value {
    let mut decision = json!({"behavior": answer});
    if answer == "deny" {
        decision["message"] = json!("The user denied this from the Noctalia permission dialog.");
    }
    json!({"hookSpecificOutput": {"hookEventName": "PermissionRequest", "decision": decision}})
}

/// `agentd decide <id> allow|deny`: answer a waiting permission prompt.
pub fn cmd_decide(id: &str, answer: &str) -> ExitCode {
    if answer != "allow" && answer != "deny" {
        eprintln!("usage: agentd decide <id> allow|deny");
        return ExitCode::from(2);
    }
    let Some(s) = find_session(id) else { return fail(format!("no session {id}")) };
    let Some(path) = decision_path(&s.id).filter(|_| s.asking_pid != 0) else {
        return fail("no permission prompt is waiting for an answer".into());
    };
    let tmp = path.with_extension("decision.tmp");
    match fs::write(&tmp, answer).and_then(|_| fs::rename(&tmp, &path)) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => fail(e.to_string()),
    }
}
