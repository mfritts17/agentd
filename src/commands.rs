//! One-shot commands on sessions: list, focus, interrupt, send, stop.

use crate::fail;
use crate::mux::{mux_key, mux_select, mux_text, Mux};
use crate::niri::{niri_focus, niri_windows};
use crate::procfs::{alive, ancestors, run};
use crate::watch::{collect, find_session, mark_idle, repos, snapshot_json, Ctx};
use std::process::ExitCode;
use std::time::Duration;

const ESC: u8 = 0x1b;
const ENTER: u8 = 0x0d;

pub fn cmd_list(as_json: bool) {
    let mut ctx = Ctx::default();
    let sessions = collect(&mut ctx, false);
    if as_json {
        println!("{}", snapshot_json(&sessions, &repos(&mut ctx)));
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

pub fn cmd_focus(id: &str) -> ExitCode {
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
        mark_idle(&mut s, None);
    }
    ExitCode::SUCCESS
}

/// The session's pane/tab, for commands that type into it.
fn typed(id: &str) -> Result<Mux, ExitCode> {
    let s = find_session(id).ok_or_else(|| fail(format!("no session {id}")))?;
    s.mux.ok_or_else(|| fail("the session must run in tmux, kitty (with remote control) or wezterm".into()))
}

/// Interrupt the agent's current turn by sending Esc to its pane/tab. Needs
/// tmux, kitty or wezterm: a plain terminal offers no way to type into it.
pub fn cmd_interrupt(id: &str) -> ExitCode {
    let m = match typed(id) {
        Ok(m) => m,
        Err(code) => return code,
    };
    if mux_key(&m, ESC) { ExitCode::SUCCESS } else { fail("could not send Esc to the session".into()) }
}

/// Type `text` into the session and press Enter. With no text, Enter alone
/// accepts a permission prompt's default answer (Yes).
pub fn cmd_send(id: &str, text: &str) -> ExitCode {
    let m = match typed(id) {
        Ok(m) => m,
        Err(code) => return code,
    };
    if !text.is_empty() {
        if !mux_text(&m, text) {
            return fail("could not type into the session".into());
        }
        // an Enter arriving with the text is read as part of a paste, not a submit
        std::thread::sleep(Duration::from_millis(100));
    }
    if mux_key(&m, ENTER) { ExitCode::SUCCESS } else { fail("could not send Enter to the session".into()) }
}

/// End the session: SIGTERM to the agent process.
pub fn cmd_stop(id: &str) -> ExitCode {
    let Some(s) = find_session(id) else { return fail(format!("no session {id}")) };
    if !alive(s.pid, s.pid_start) {
        return fail("session already gone".into());
    }
    match run("kill", &["-TERM", &s.pid.to_string()]) {
        Some(_) => ExitCode::SUCCESS,
        None => fail(format!("could not signal pid {}", s.pid)),
    }
}
