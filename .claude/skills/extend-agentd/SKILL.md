---
name: extend-agentd
description: How agentd and its Noctalia plugin fit together, and how to add features to them, test them, and reload them safely. Use before changing anything in this repo - src/main.rs (the agentd binary), noctalia/ (the marcf/agents plugin), or flake.nix - and when asked to add a status, an agent adapter (codex, opencode, gemini...), a panel/bar feature, a notification, or a CLI command.
---

# Extending agentd

agentd shows coding-agent status in the Noctalia bar on niri. Two halves, one
contract between them:

```
Claude Code hooks ──▶ agentd hook ──▶ $XDG_RUNTIME_DIR/agentd/sessions/<id>.json
                                                │  (one file per session, atomic tmp+rename)
noctalia/service.luau ◀── JSON line per change ── agentd watch ◀── niri IPC "Windows"
   │ noctalia.state.set("agents.state", snapshot)
   ├─▶ noctalia/bar.luau     (dots, count, tooltip)
   └─▶ noctalia/panel.luau   (grouped cards)
click ──▶ shared.focus(id) ──▶ `agentd focus <id>` ──▶ niri FocusWindow
```

- **All process/compositor logic lives in Rust** (`src/main.rs`). The Luau side
  only renders the snapshot and runs `agentd <subcommand>`. Keep it that way:
  new data means a new field in the snapshot, not new shell calls in Luau.
- **The snapshot is the contract.** `snapshot_json()` emits
  `{sessions, counts{blocked,done,working,idle}, total, now}`; each session is
  the `Session` struct (`id, agent, pid, pid_start, cwd, project, status,
  detail, prompt, started, updated, window_id, focused`). Adding a field: add
  it to `Session` with `#[serde(default)]` (old state files must still parse),
  then read it in Luau defensively (`s.field ~= nil and s.field ~= ""`).
- **Statuses** are exactly `blocked | done | working | idle`. Priority order is
  `priority()` in Rust and `shared.ORDER` in Luau; colors/labels/glyphs are
  `shared.STATUS`. A new status must be added in all three places plus
  `counts` in `snapshot_json()`.

## Hard rules

1. **`agentd hook` must never fail or block.** It always exits 0, prints
   nothing, does no network and no niri calls. Claude Code waits on it (5 s
   timeout) on every tool call. Anything slow belongs in `watch`.
2. **Never trust ids from outside.** Session ids become file names: keep the
   `session_path()` check (alphanumeric, `-`, `_`, ≤128 chars). In Luau, ids
   go to `runAsync` as argv tables, never string-concatenated into `sh -c`.
3. **State writes are atomic** (`save()`: tmp file + rename). `watch` may
   rewrite a file (done → idle); it re-reads first and only writes if
   `updated` is unchanged, so a hook write that just landed wins. Keep that
   compare-before-write pattern for any watch-side mutation.
4. **`watch` exits when stdout closes.** Don't swallow write errors there, or
   every Noctalia reload leaks a process.
5. **Dependencies:** `serde` and `serde_json` only, plus std. Talk to niri over
   `$NIRI_SOCKET` with `niri_request()` (one JSON line each way), not by
   spawning `niri msg`. Adding a crate needs a reason and updates `Cargo.lock`
   (the flake builds from it).
6. **Plugin API level** is `plugin_api = 43` in `noctalia/plugin.toml`. Using a
   newer API (e.g. notification actions, API 56) means raising it, and the
   installed Noctalia must support it. Check with lint (below).
7. **No config files of our own.** Plugin settings go in `plugin.toml`
   (`[[setting]]` / `[[widget.setting]]`) with labels in
   `noctalia/translations/en.json`; read them with `noctalia.getConfig(key)`.

## Recipes

### Add another agent (codex, opencode, gemini, ...)

The session file is agent-agnostic: an adapter only has to create and update
`sessions/<id>.json` with the same fields and statuses.

1. Find out what the agent exposes: hooks/notify commands (best), or a state
   file/db you can poll from `watch`.
2. If it has hooks: add a subcommand or a flag (`agentd hook --agent codex`)
   that maps its events to statuses, sets `agent` to its name, and reuses
   `load`/`save`/`find_agent_pid`. Generalize `find_agent_pid()` (it matches
   "claude" in comm/argv0) to take the agent's process name.
3. If it has no hooks: detect sessions in `collect()` instead. Never block
   `watch` for long; it runs every 400 ms.
4. Add an install path like `install-hooks` if the agent needs config, with a
   backup first, idempotent, and an uninstall.
5. Show `s.agent` in the panel card if more than one agent type exists.

### Add a field to cards / the tooltip

Rust: set it in `cmd_hook()` for the right event (truncate user-controlled
text with `truncate()`). Luau: render it in `card()` in `panel.luau` and/or the
tooltip rows in `bar.luau`.

### Add a CLI command

Add a `cmd_*` fn and a `match` arm in `main()`, and update `USAGE` and the
README's Usage section.

### Add a plugin action

Panel/bar clicks call `shared.focus(id)`-style helpers in `shared.luau`, which
run `agentd <cmd>` **fire-and-forget** (`runAsync(argv)` with no callback), so
the action survives `panel.close()`. Keyboard/IPC entry points go in
`onIpc(event, payload)` in `service.luau`
(`noctalia msg plugin marcf/agents:service all <event> [payload]`).

### Noctalia UI/API reference

The full plugin API (every `noctalia.*`, `ui.*`, `barWidget.*`, `panel.*`
member and its API level) is `noctalia.d.luau` in the official plugins repo.
Noctalia keeps a checkout of it:

```sh
git -C ~/.local/state/noctalia/plugins/sources/official/repo show HEAD:noctalia.d.luau
git -C ~/.local/state/noctalia/plugins/sources/official/repo show HEAD:example/plugin.toml
```

Props not listed there are skipped by the host with a log line. Panels are
the only place for `ui.scroll`, `ui.input` and `ui.select`; the bar takes one
row/column of glyphs, labels, boxes and buttons.

## Testing - do all of this before saying a change works

Run these from the repo root.

1. **Build:** `cargo build --release` with no warnings.
2. **Hook logic, isolated:** use a scratch runtime dir so real sessions are
   untouched, and feed events by hand:

   ```sh
   export XDG_RUNTIME_DIR=$(mktemp -d)
   A=target/release/agentd
   echo '{"session_id":"t1","hook_event_name":"UserPromptSubmit","cwd":"'$PWD'","prompt":"hi"}' | $A hook
   echo '{"session_id":"t1","hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"ls"}}' | $A hook
   echo '{"session_id":"t1","hook_event_name":"PermissionRequest","tool_name":"Bash"}' | $A hook
   echo '{"session_id":"t1","hook_event_name":"Stop","last_assistant_message":"done"}' | $A hook
   $A list --json
   timeout 2 $A watch 300   # done -> idle if this terminal's window is focused
   echo '{"session_id":"t1","hook_event_name":"SessionEnd"}' | $A hook; $A list
   ```

   Run from inside an agent session, `find_agent_pid()` attaches the test
   session to that agent, so it is "alive" and gets a real `window_id`.
3. **Plugin lint:** `noctalia plugins lint noctalia` must report 0 errors.
4. **Reload the live plugin:** install the binary the plugin runs, then
   restart the plugin:

   ```sh
   install -Dm755 target/release/agentd ~/.local/bin/agentd   # if not using the nix build
   noctalia msg plugins disable marcf/agents && noctalia msg plugins enable marcf/agents
   grep -iE 'marcf|agents|luau' ~/.cache/noctalia/noctalia.log | tail   # Luau errors land here
   pgrep -a agentd                                                       # exactly one `agentd watch`
   ```

5. **Look at it:** drop a fake session into the *real* runtime dir, open the
   panel, screenshot, then remove the fake session:

   ```sh
   echo '{"session_id":"demo-1","hook_event_name":"PermissionRequest","cwd":"/tmp/demo","tool_name":"Bash"}' | agentd hook
   noctalia msg panel-toggle marcf/agents:panel
   niri msg action screenshot-screen --show-pointer false --path /tmp/agents.png   # then view the image
   noctalia msg panel-close
   rm -f "$XDG_RUNTIME_DIR/agentd/sessions/demo-1.json"
   ```

6. **Focus path:** `agentd focus <id>` or
   `noctalia msg plugin marcf/agents:service all focus <id>` should move niri
   focus (`niri msg -j focused-window`). Focus back to your own window
   afterwards.
7. **Nix:** `nix build "path:$PWD"` still builds, so the flake and
   `Cargo.lock` agree.

If a step can't run here (no niri session, no Noctalia), say which steps were
skipped instead of reporting the change as verified.

## Docs

Update `README.md` in the same change when you add a status, command, setting,
supported agent or keybinding.
