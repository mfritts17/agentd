//! The binary end to end: adapter events in, `list --json` snapshots out, in a
//! scratch runtime dir and home per test.

use serde_json::{json, Value};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

struct Env {
    dir: PathBuf,
}

impl Env {
    fn new(name: &str) -> Env {
        let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Env { dir: dir.canonicalize().unwrap() }
    }

    fn run(&self, args: &[&str], stdin: &str) -> String {
        let mut child = Command::new(env!("CARGO_BIN_EXE_agentd"))
            .args(args)
            .env("XDG_RUNTIME_DIR", &self.dir)
            .env("HOME", &self.dir)
            .env_remove("NIRI_SOCKET")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env_remove("CODEX_HOME")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
        String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap()
    }

    fn hook(&self, agent: &str, event: Value) {
        self.run(&["hook", "--agent", agent], &event.to_string());
    }

    fn snapshot(&self) -> Value {
        serde_json::from_str(&self.run(&["list", "--json"], "")).unwrap()
    }

    fn session(&self, id: &str) -> Value {
        let snap = self.snapshot();
        snap["sessions"].as_array().unwrap().iter().find(|s| s["id"] == id).cloned().unwrap_or(Value::Null)
    }

    fn path(&self, rel: &str) -> PathBuf {
        self.dir.join(rel)
    }
}

fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

#[test]
fn claude_hooks_drive_status_and_detail() {
    let env = Env::new("claude_hooks");
    let hook = |event: &str, extra: Value| {
        let mut v = json!({"session_id": "c1", "hook_event_name": event, "cwd": "/src/app"});
        v.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        env.hook("claude", v);
    };
    hook("UserPromptSubmit", json!({"prompt": "fix the build"}));
    let s = env.session("c1");
    assert_eq!((s["status"].as_str(), s["detail"].as_str(), s["prompt"].as_str()), (Some("working"), Some("Thinking"), Some("fix the build")));
    assert_eq!(s["project"], "app");

    hook("PreToolUse", json!({"tool_name": "Bash", "tool_input": {"command": "cargo test"}}));
    assert_eq!(env.session("c1")["detail"], "Bash: cargo test");

    hook("PermissionRequest", json!({"tool_name": "Bash", "tool_input": {"command": "rm -rf target"}}));
    hook("Notification", json!({"notification_type": "permission_prompt", "message": "Claude needs your permission to use Bash"}));
    let s = env.session("c1");
    assert_eq!((s["status"].as_str(), s["detail"].as_str()), (Some("blocked"), Some("Permission: Bash: rm -rf target")));

    hook("Stop", json!({"last_assistant_message": "Build fixed.\nDetails follow."}));
    let s = env.session("c1");
    assert_eq!((s["status"].as_str(), s["detail"].as_str()), (Some("idle"), Some("Build fixed.")));

    hook("SessionEnd", json!({}));
    assert_eq!(env.snapshot()["total"], 0);
}

#[test]
fn permission_prompt_waits_for_an_answer_from_noctalia() {
    let env = Env::new("approve");
    let request = json!({"session_id": "p1", "hook_event_name": "PermissionRequest", "tool_name": "Bash", "tool_input": {"command": "rm -rf target\ncargo build"}});
    // no watcher, so nothing could show a dialog: straight to the terminal prompt
    let started = std::time::Instant::now();
    assert_eq!(env.run(&["hook"], &request.to_string()), "");
    assert!(started.elapsed().as_secs() < 2);

    write(&env.path("agentd/watch.json"), &json!({"pid": std::process::id(), "pid_start": 0, "focused": []}).to_string());
    let mut hook = Command::new(env!("CARGO_BIN_EXE_agentd"))
        .arg("hook")
        .env("XDG_RUNTIME_DIR", &env.dir)
        .env("HOME", &env.dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    hook.stdin.take().unwrap().write_all(request.to_string().as_bytes()).unwrap();
    let asked = (0..50).find_map(|_| {
        std::thread::sleep(std::time::Duration::from_millis(100));
        let s = env.session("p1");
        (s["asking_pid"].as_u64() > Some(0)).then_some(s)
    });
    assert_eq!(asked.expect("hook never started waiting")["request"], "rm -rf target\ncargo build");

    env.run(&["decide", "p1", "deny"], "");
    let out: Value = serde_json::from_slice(&hook.wait_with_output().unwrap().stdout).unwrap();
    assert_eq!(out["hookSpecificOutput"]["decision"]["behavior"], "deny");
    let s = env.session("p1");
    assert_eq!((s["status"].as_str(), s["asking_pid"].as_u64()), (Some("working"), Some(0)));
}

#[test]
fn interrupt_in_transcript_turns_session_idle() {
    let env = Env::new("interrupt");
    let transcript = env.path("t.jsonl");
    let assistant = json!({"type": "assistant", "message": {"model": "claude-opus-5-5", "usage": {"input_tokens": 10, "cache_read_input_tokens": 1000}}});
    write(&transcript, &format!("{assistant}\n"));
    let prompt = json!({"session_id": "i1", "hook_event_name": "UserPromptSubmit", "prompt": "go", "transcript_path": transcript});
    env.hook("claude", prompt.clone());
    let s = env.session("i1");
    assert_eq!((s["status"].as_str(), s["context_tokens"].as_u64()), (Some("working"), Some(1010)));

    let interrupt = json!({"type": "user", "message": {"role": "user", "content": [{"type": "text", "text": "[Request interrupted by user]"}]}});
    write(&transcript, &format!("{assistant}\n{interrupt}\n"));
    let s = env.session("i1");
    assert_eq!((s["status"].as_str(), s["detail"].as_str()), (Some("idle"), Some("Interrupted")));

    // a new prompt lands before the transcript records it
    env.hook("claude", prompt);
    assert_eq!(env.session("i1")["status"], "working");
}

#[test]
fn session_attaches_to_its_agent_even_when_its_args_mention_agentd() {
    let env = Env::new("agent_pid");
    let request = env.path("req.json");
    write(&request, &json!({"session_id": "a1", "hook_event_name": "UserPromptSubmit", "prompt": "fix agentd"}).to_string());
    let pid_file = env.path("agent.pid");
    // a "claude" whose prompt mentions agentd runs its hook through a shell, as Claude Code does
    let agent = format!(
        "echo $$ > {pid}; exec -a claude bash -c 'sh -c \"{bin} hook < {req}; true\"; true' 'fix the agentd panel'",
        pid = pid_file.display(),
        bin = env!("CARGO_BIN_EXE_agentd"),
        req = request.display(),
    );
    let status = Command::new("bash").args(["-c", &agent]).env("XDG_RUNTIME_DIR", &env.dir).env("HOME", &env.dir).status().unwrap();
    assert!(status.success());
    let stored: Value = serde_json::from_str(&fs::read_to_string(env.path("agentd/sessions/a1.json")).unwrap()).unwrap();
    assert_eq!(stored["pid"].to_string(), fs::read_to_string(&pid_file).unwrap().trim());
}

#[test]
fn gemini_events_map_onto_claude_statuses() {
    let env = Env::new("gemini");
    env.hook("gemini", json!({"session_id": "g1", "hook_event_name": "BeforeTool", "tool_name": "read_file", "tool_input": {"path": "/a/b.rs"}}));
    let s = env.session("g1");
    assert_eq!((s["agent"].as_str(), s["status"].as_str(), s["detail"].as_str()), (Some("gemini"), Some("working"), Some("read_file: b.rs")));
    env.hook("gemini", json!({"session_id": "g1", "hook_event_name": "AfterAgent", "prompt_response": "ok"}));
    assert_eq!(env.session("g1")["status"], "idle");
}

#[test]
fn codex_turn_complete_is_idle() {
    let env = Env::new("codex");
    let event = json!({"type": "agent-turn-complete", "thread-id": "x1", "cwd": "/src/api", "input-messages": ["a", "add tests"], "last-assistant-message": "Added."});
    env.run(&["codex-notify", &event.to_string()], "");
    let s = env.session("x1");
    assert_eq!((s["status"].as_str(), s["prompt"].as_str(), s["detail"].as_str()), (Some("idle"), Some("add tests"), Some("Added.")));
}

#[test]
fn report_accumulates_time_per_status() {
    let env = Env::new("report");
    let report = |status: &str| env.run(&["report", "--agent", "aider", "--id", "r1", "--status", status, "--cwd", "/src/app"], "");
    report("working");
    std::thread::sleep(std::time::Duration::from_millis(1100));
    report("blocked");
    let s = env.session("r1");
    assert_eq!(s["status"], "blocked");
    assert!(s["worked"].as_u64().unwrap() >= 1, "{s}");
    report("end");
    assert_eq!(env.snapshot()["total"], 0);
}

#[test]
fn install_hooks_round_trips() {
    let env = Env::new("install");
    let settings = env.path(".claude/settings.json");
    let original = "{\n  \"hooks\": {\n    \"Stop\": [\n      {\n        \"hooks\": [\n          {\n            \"command\": \"notify-send done\",\n            \"type\": \"command\"\n          }\n        ]\n      }\n    ]\n  },\n  \"model\": \"opus\"\n}\n";
    write(&settings, original);
    env.run(&["install-hooks"], "");
    env.run(&["install-hooks"], "");
    let installed: Value = serde_json::from_str(&fs::read_to_string(&settings).unwrap()).unwrap();
    assert_eq!(installed["hooks"]["Stop"].as_array().unwrap().len(), 2);
    assert_eq!(installed["hooks"]["PreToolUse"][0]["hooks"][0]["command"], "agentd hook");
    env.run(&["uninstall-hooks"], "");
    assert_eq!(fs::read_to_string(&settings).unwrap(), original);

    let codex = env.path(".codex/config.toml");
    let original = "model = \"o4\"\n\n[tui]\nx = 1\n";
    write(&codex, original);
    env.run(&["install-hooks", "--agent", "codex"], "");
    assert!(fs::read_to_string(&codex).unwrap().starts_with("notify = [\"agentd\", \"codex-notify\"]\n"));
    env.run(&["uninstall-hooks", "--agent", "codex"], "");
    assert_eq!(fs::read_to_string(&codex).unwrap(), original);
}

#[test]
fn a_session_in_a_worktree_shows_its_branch_and_repository() {
    let env = Env::new("branch");
    let git = env.path("app/.git/worktrees/login");
    let cwd = env.path("app-login/src");
    write(&git.join("HEAD"), "ref: refs/heads/feat/login\n");
    write(&git.join("commondir"), "../..\n");
    write(&env.path("app-login/.git"), &format!("gitdir: {}\n", git.display()));
    fs::create_dir_all(&cwd).unwrap();
    env.run(&["report", "--agent", "claude", "--id", "b1", "--status", "working", "--cwd", cwd.to_str().unwrap()], "");
    let s = env.session("b1");
    assert_eq!((s["branch"].as_str(), s["repo"].as_str()), (Some("feat/login"), env.path("app").to_str()));
}

#[test]
fn sessions_that_need_you_come_first_then_the_last_visited() {
    let env = Env::new("order");
    for (id, status, visited) in [("a", "working", 1), ("b", "idle", 9), ("c", "idle", 5), ("d", "blocked", 0)] {
        env.run(&["report", "--agent", "claude", "--id", id, "--status", status], "");
        let path = env.path(&format!("agentd/sessions/{id}.json"));
        let mut s: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        s["started"] = json!(0);
        s["visited"] = json!(visited);
        write(&path, &s.to_string());
    }
    let snap = env.snapshot();
    let order: Vec<&str> = snap["sessions"].as_array().unwrap().iter().filter_map(|s| s["id"].as_str()).collect();
    assert_eq!(order, ["d", "b", "c", "a"]);
}

#[test]
fn the_first_prompt_comes_from_the_transcript() {
    let env = Env::new("first_prompt");
    let transcript = env.path("t.jsonl");
    let user = |content: &str| json!({"type": "user", "message": {"content": content}}).to_string();
    write(&transcript, &[user("<command-name>/model</command-name>"), user("fix the login"), user("yes")].join("\n"));
    env.hook("claude", json!({"session_id": "p1", "hook_event_name": "UserPromptSubmit", "prompt": "yes", "transcript_path": transcript}));
    let s = env.session("p1");
    assert_eq!((s["first_prompt"].as_str(), s["prompt"].as_str()), (Some("fix the login"), Some("yes")));
}

#[test]
fn a_hook_wakes_watch_at_once() {
    let env = Env::new("wake");
    fs::create_dir_all(env.path("agentd/sessions")).unwrap();
    let mut watch = Command::new(env!("CARGO_BIN_EXE_agentd"))
        .args(["watch", "60000"])
        .env("XDG_RUNTIME_DIR", &env.dir)
        .env("HOME", &env.dir)
        .env_remove("NIRI_SOCKET")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut lines = BufReader::new(watch.stdout.take().unwrap()).lines();
    let mut total = || serde_json::from_str::<Value>(&lines.next().unwrap().unwrap()).unwrap()["total"].clone();
    assert_eq!(total(), 0);
    env.run(&["report", "--agent", "claude", "--id", "w1", "--status", "working"], "");
    assert_eq!(total(), 1);
    watch.kill().unwrap();
    watch.wait().unwrap();
}
