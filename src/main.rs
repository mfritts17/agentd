//! agentd: tracks coding-agent sessions and maps them to niri windows.
//!
//! Agents report through adapters that all write the same per-session JSON file
//! under $XDG_RUNTIME_DIR/agentd/sessions:
//!   - Claude Code and Gemini CLI hooks call `agentd hook [--agent gemini]`
//!   - Codex's `notify` program calls `agentd codex-notify <json>`
//!   - anything else can call `agentd report --agent X --id Y --status Z`
//! `agentd watch` streams a snapshot line whenever anything changes (the Noctalia
//! plugin reads it), and `agentd focus` jumps to a session's window, selecting
//! its tmux pane or kitty/wezterm tab first.
//!
//! Statuses (herdr-style): blocked (needs you) > done (finished, not yet seen)
//! > working > idle. A "done" session turns idle once its window is focused.

mod adapters;
mod approve;
mod commands;
mod git;
mod install;
mod mux;
mod niri;
mod procfs;
mod session;
mod transcript;
mod watch;

use std::process::ExitCode;

pub fn flag<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

pub fn fail(msg: String) -> ExitCode {
    eprintln!("agentd: {msg}");
    ExitCode::FAILURE
}

const USAGE: &str = "usage: agentd <command>
  hook [--agent gemini]          handle a Claude Code / Gemini CLI hook event (JSON on stdin)
  codex-notify <json>            handle a Codex `notify` event
  report --agent A --id I --status S [--detail D] [--prompt P] [--cwd C] [--pid N]
                                 report a session for any other agent (status end removes it)
  list [--json]                  print live agent sessions
  watch [interval_ms] [--bell]   stream a JSON snapshot line on every change;
                                 --bell rings an unfocused agent's terminal when it needs you
  focus <id>                     focus the session's tmux pane / kitty or wezterm tab and niri window
  interrupt <id>                 send Esc to the session (tmux, kitty or wezterm)
  decide <id> allow|deny         answer a permission prompt waiting on Noctalia
  send <id> <text>               type text into the session and press Enter (tmux, kitty or wezterm)
  stop <id>                      end the session (SIGTERM)
  worktree add <dir> <branch>    add a worktree beside the repository as <repo>-<branch>; prints its path
  worktree remove <path>         remove a worktree no agent is running in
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
            adapters::cmd_hook(flag(rest, "--agent").unwrap_or("claude"));
            ExitCode::SUCCESS
        }
        Some("codex-notify") => {
            adapters::cmd_codex_notify(args.last().map(String::as_str).filter(|_| args.len() > 1));
            ExitCode::SUCCESS
        }
        Some("report") => adapters::cmd_report(rest),
        Some("list") => {
            commands::cmd_list(rest.iter().any(|a| a == "--json"));
            ExitCode::SUCCESS
        }
        Some("watch") => {
            let interval = rest.iter().find_map(|a| a.parse().ok()).unwrap_or(500u64).max(100);
            watch::cmd_watch(interval, rest.iter().any(|a| a == "--bell"))
        }
        Some("focus") => id_cmd(commands::cmd_focus),
        Some("interrupt") => id_cmd(commands::cmd_interrupt),
        Some("decide") => id_cmd(|id| approve::cmd_decide(id, &std::env::args().nth(3).unwrap_or_default())),
        Some("send") => id_cmd(|id| commands::cmd_send(id, &std::env::args().skip(3).collect::<Vec<_>>().join(" "))),
        Some("stop") => id_cmd(commands::cmd_stop),
        Some("worktree") => git::cmd_worktree(rest),
        Some("install-hooks") => install::cmd_hooks(true, rest),
        Some("uninstall-hooks") => install::cmd_hooks(false, rest),
        _ => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
    }
}
