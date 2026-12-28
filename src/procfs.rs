//! /proc helpers and running external tools.

use std::collections::HashMap;
use std::fs;
use std::process::{Command, Stdio};

/// (ppid, starttime) from /proc/<pid>/stat; comm may contain spaces/parens.
pub fn proc_stat(pid: u32) -> Option<(u32, u64)> {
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

pub fn proc_env(pid: u32) -> HashMap<String, String> {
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

pub fn alive(pid: u32, start: u64) -> bool {
    match proc_stat(pid) {
        Some((_, st)) => start == 0 || st == start,
        None => false,
    }
}

pub fn base(s: &str) -> &str {
    s.rsplit('/').next().unwrap_or(s)
}

/// agentd itself, or the shell a hook runs it through (`sh -c "agentd hook --agent gemini"`).
fn is_agentd(args: &[String]) -> bool {
    match args.first().map(|a| base(a)) {
        Some("agentd") => true,
        Some(prog) if prog.ends_with("sh") => args.iter().skip(1).any(|a| a.starts_with("agentd ") || a.contains("/agentd ")),
        _ => false,
    }
}

/// Is `pid` the agent called `name`? Matches the process name, or the program
/// or script it runs (node-based CLIs show up as `node .../bin/gemini`).
fn is_agent(pid: u32, name: &str) -> bool {
    let args = proc_args(pid);
    !is_agentd(&args) && (proc_comm(pid).contains(name) || args.iter().take(2).any(|a| base(a).contains(name)))
}

/// Walk up from our parent to the agent process; fall back to the parent.
pub fn find_agent_pid(name: &str) -> u32 {
    let parent = std::os::unix::process::parent_id();
    ancestors(parent).into_iter().take(8).find(|p| is_agent(*p, name)).unwrap_or(parent)
}

pub fn ancestors(pid: u32) -> Vec<u32> {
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

pub fn run(cmd: &str, args: &[&str]) -> Option<String> {
    output(Command::new(cmd).args(args)).ok()
}

/// stdout of a successful run, else its stderr.
pub fn output(cmd: &mut Command) -> Result<String, String> {
    let out = cmd.stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}
