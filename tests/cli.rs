//! The binary end to end: adapter events in, `list --json` snapshots out, in a
//! scratch runtime dir and home per test.

use serde_json::{json, Value};
use std::fs;
use std::io::Write;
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
    assert_eq!((s["status"].as_str(), s["detail"].as_str()), (Some("done"), Some("Build fixed.")));

    hook("SessionEnd", json!({}));
    assert_eq!(env.snapshot()["total"], 0);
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
fn gemini_events_map_onto_claude_statuses() {
    let env = Env::new("gemini");
    env.hook("gemini", json!({"session_id": "g1", "hook_event_name": "BeforeTool", "tool_name": "read_file", "tool_input": {"path": "/a/b.rs"}}));
    let s = env.session("g1");
    assert_eq!((s["agent"].as_str(), s["status"].as_str(), s["detail"].as_str()), (Some("gemini"), Some("working"), Some("read_file: b.rs")));
    env.hook("gemini", json!({"session_id": "g1", "hook_event_name": "AfterAgent", "prompt_response": "ok"}));
    assert_eq!(env.session("g1")["status"], "done");
}

#[test]
fn codex_turn_complete_is_done() {
    let env = Env::new("codex");
    let event = json!({"type": "agent-turn-complete", "thread-id": "x1", "cwd": "/src/api", "input-messages": ["a", "add tests"], "last-assistant-message": "Added."});
    env.run(&["codex-notify", &event.to_string()], "");
    let s = env.session("x1");
    assert_eq!((s["status"].as_str(), s["prompt"].as_str(), s["detail"].as_str()), (Some("done"), Some("add tests"), Some("Added.")));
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
fn sessions_in_linked_worktrees_show_branch_and_repo() {
    let env = Env::new("worktrees");
    let repo = env.path("app");
    let linked = env.path("app-feat");
    write(&repo.join(".git/HEAD"), "ref: refs/heads/main\n");
    write(&repo.join(".git/worktrees/feat/HEAD"), "ref: refs/heads/feat/login\n");
    write(&repo.join(".git/worktrees/feat/commondir"), "../..\n");
    write(&repo.join(".git/worktrees/feat/gitdir"), &format!("{}\n", linked.join(".git").display()));
    write(&linked.join(".git"), &format!("gitdir: {}\n", repo.join(".git/worktrees/feat").display()));
    fs::create_dir_all(linked.join("src")).unwrap();
    let cwd = linked.join("src");
    env.run(&["report", "--agent", "claude", "--id", "w1", "--status", "working", "--cwd", cwd.to_str().unwrap()], "");

    let snap = env.snapshot();
    let s = &snap["sessions"][0];
    assert_eq!((s["branch"].as_str(), s["worktree"].as_str()), (Some("feat/login"), linked.to_str()));
    assert_eq!(
        snap["repos"],
        json!([{"name": "app", "root": repo, "worktrees": [
            {"path": repo, "branch": "main"},
            {"path": linked, "branch": "feat/login"},
        ]}])
    );
}
