//! Multiplexers and tabbed terminals: tmux panes, kitty and wezterm tabs.

use crate::procfs::{output, proc_env, run};
use crate::session::Session;
use crate::watch::{cached, Cache};
use serde::{Deserialize, Serialize};
use std::process::Command;
use std::time::Duration;

/// How to reach a session inside a terminal multiplexer or a tabbed terminal.
#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
pub struct Mux {
    pub kind: String,   // "tmux" | "kitty" | "wezterm"
    pub target: String, // tmux pane id ("%3") | kitty window id | wezterm pane id
    pub socket: String, // tmux socket path | kitty listen_on address | wezterm unix socket
}

fn digits(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())
}

/// Where a session lives inside tmux, kitty or wezterm, from the agent's environment.
pub fn detect_mux(pid: u32) -> Option<Mux> {
    let env = proc_env(pid);
    if let (Some(tmux), Some(pane)) = (env.get("TMUX"), env.get("TMUX_PANE")) {
        let socket = tmux.split(',').next().unwrap_or("").to_string();
        if !socket.is_empty() && pane.starts_with('%') {
            return Some(Mux { kind: "tmux".into(), target: pane.clone(), socket });
        }
    }
    if let (Some(win), Some(listen)) = (env.get("KITTY_WINDOW_ID"), env.get("KITTY_LISTEN_ON")) {
        if digits(win) {
            return Some(Mux { kind: "kitty".into(), target: win.clone(), socket: listen.clone() });
        }
    }
    if let (Some(pane), Some(sock)) = (env.get("WEZTERM_PANE"), env.get("WEZTERM_UNIX_SOCKET")) {
        if digits(pane) {
            return Some(Mux { kind: "wezterm".into(), target: pane.clone(), socket: sock.clone() });
        }
    }
    None
}

fn tmux(m: &Mux, args: &[&str]) -> Option<String> {
    let mut full = vec!["-S", m.socket.as_str()];
    full.extend_from_slice(args);
    run("tmux", &full)
}

fn kitty(m: &Mux, command: &str, args: &[&str]) -> Option<String> {
    let target = format!("id:{}", m.target);
    let mut full = vec!["@", "--to", m.socket.as_str(), command, "--match", &target];
    full.extend_from_slice(args);
    run("kitty", &full)
}

fn wezterm(m: &Mux, command: &str, args: &[&str]) -> Option<String> {
    let mut cmd = Command::new("wezterm");
    cmd.env("WEZTERM_UNIX_SOCKET", &m.socket).args(["cli", command, "--pane-id", &m.target]).args(args);
    output(&mut cmd).ok()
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
pub fn window_root(s: &Session, tmux_cache: &mut Cache<Option<u32>>) -> u32 {
    match &s.mux {
        Some(m) if m.kind == "tmux" => {
            let key = format!("{}|{}", m.socket, m.target);
            cached(tmux_cache, key, Duration::from_secs(3), || tmux_client(m).map(|(pid, _)| pid)).unwrap_or(s.pid)
        }
        _ => s.pid,
    }
}

/// Select the session's pane/tab inside its multiplexer; returns the pid whose
/// window should then get niri focus.
pub fn mux_select(s: &Session) -> u32 {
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
            let _ = kitty(m, "focus-window", &[]);
            s.pid
        }
        Some(m) if m.kind == "wezterm" => {
            let _ = wezterm(m, "activate-pane", &[]);
            s.pid
        }
        _ => s.pid,
    }
}

/// Type `text` into the session's pane/tab, as if pasted key by key.
pub fn mux_text(m: &Mux, text: &str) -> bool {
    match m.kind.as_str() {
        "tmux" => tmux(m, &["send-keys", "-t", &m.target, "-l", "--", text]),
        // kitty reads python escapes in send-text
        "kitty" => kitty(m, "send-text", &["--", &text.replace('\\', "\\\\")]),
        "wezterm" => wezterm(m, "send-text", &["--no-paste", "--", text]),
        _ => None,
    }
    .is_some()
}

/// Press one key, given as its byte: Esc (0x1b) or Enter (0x0d).
pub fn mux_key(m: &Mux, key: u8) -> bool {
    match m.kind.as_str() {
        "tmux" => tmux(m, &["send-keys", "-t", &m.target, "-H", &format!("{key:02x}")]),
        "kitty" => kitty(m, "send-text", &[&format!("\\x{key:02x}")]),
        "wezterm" => wezterm(m, "send-text", &["--no-paste", &char::from(key).to_string()]),
        _ => None,
    }
    .is_some()
}
