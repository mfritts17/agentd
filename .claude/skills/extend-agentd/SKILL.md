---
name: extend-agentd
description: How agentd and its Noctalia plugin fit together, and how to add features to them, test them, and reload them safely. Use before changing anything in this repo - src/ (the agentd binary), tests/, agents/ (the marcf/agents plugin), or flake.nix - and when asked to add a status, an agent adapter (codex, opencode, gemini, aider...), a panel/bar/launcher feature, a notification, a multiplexer (tmux, kitty, wezterm, zellij), worktree features, or a CLI command.
---

# Extending agentd

agentd shows coding-agent status in the Noctalia bar on niri. Two halves, one
contract between them:

```
adapters (write one file per session, atomic tmp+rename)
  agentd hook [--agent gemini]   Claude Code / Gemini CLI hooks, JSON on stdin
  agentd codex-notify <json>     Codex `notify`
  agentd report --agent ...      anything else
        │
        ▼
$XDG_RUNTIME_DIR/agentd/sessions/<id>.json
        │
agentd watch [ms] [--bell] ── collect(): prune dead pids, detect_mux (tmux/kitty/wezterm
        │                     from the agent's environ), window via niri's event stream,
        │                     transcript usage + interrupts, branch/worktree from .git
        ▼ one JSON line per change (+5 s heartbeat)
agents/service.luau ── noctalia.state.set("agents.state", snapshot), notifications
   ├─▶ agents/bar.luau        dots (click = focus), count, tooltip
   ├─▶ agents/panel.luau      session cards (Allow / Deny / Interrupt / End, reply box),
   │                          as a repo > branch tree when in linked worktrees; arrow keys
   ├─▶ agents/approve.luau    approve dialog (a [[layer]]), shown by the service while
   │                          a session has asking_pid
   ├─▶ agents/launcher.luau   `/ag` search
   ├─▶ agents/worktrees.luau  `/wt` search
   └─▶ agents/new.luau        `/worktree <branch>`: worktree + terminal + Claude
actions: shared.run(action, id[, text]) ──▶ `agentd focus|interrupt|decide|send|stop <id>`
```

Rust modules (`src/`): `main.rs` dispatch and `USAGE`; `adapters.rs` hook /
codex-notify / report; `approve.rs` the PermissionRequest wait and `decide`; `session.rs` the `Session` file, `lock()`, statuses;
`watch.rs` `collect()`, `snapshot_json()`, `watch`; `commands.rs` list / focus
/ interrupt / send / stop; `niri.rs` IPC and event stream; `mux.rs`
tmux / kitty / wezterm; `transcript.rs`; `git.rs` worktrees and
`agentd worktree`; `install.rs`; `procfs.rs` /proc and `run()` / `output()`.

- **All process/compositor/multiplexer/git logic lives in Rust** (`src/`).
  The Luau side only renders the snapshot and runs `agentd <subcommand>`. Keep
  it that way: new data means a new field in the snapshot, not new shell calls
  in Luau.
- **The snapshot is the contract.** `snapshot_json()` emits
  `{sessions, repos, counts{blocked,done,working,idle}, total, now}`; each
  session is the `Session` struct, each repo `{name, root, worktrees[{path,
  branch}]}` (main worktree first). `watch` adds `here`, the `{worktree, branch, repo}` of
  the last focused window (null outside git). Persisted fields: `id, agent, pid,
  pid_start, cwd, project, status, detail, prompt, started, updated, since,
  worked, waited, transcript, asking_pid, request` (`asking_pid` is the hook
  waiting on the approve dialog; `collect()` zeroes it once that pid is gone). Derived each snapshot and cleared by `save()`:
  `model, context_tokens, mux, window_id, focused, worktree, branch`
  (`saved_ms`, the file's mtime, is never serialized). Adding a field: `#[serde(default)]`
  (old state files must still parse); if it's derived, clear it in `save()`;
  read it in Luau defensively (`s.field ~= nil and s.field ~= ""`).
- **Statuses** are exactly `blocked | done | working | idle` (`STATUSES` in
  Rust, whose order is the priority; `shared.STATUS` in Luau). A
  new status goes in all of them plus `counts` in `snapshot_json()`. Change
  status only through `Session::set_status()` - it maintains `since` and adds
  the finished stretch to `worked` / `waited`.

## Hard rules

1. **Adapters must never fail or block.** `hook` and `codex-notify` always
   exit 0, print nothing, do no network, niri or tmux calls. The agent waits on
   them (Claude Code: on every tool call). Anything slow belongs in `watch`.
   The one exception is `approve.rs`: PermissionRequest, where Claude is
   blocked on the user anyway, waits for the dialog's answer and prints it -
   only while `watch` runs (`watch.json` names its pid) and the window isn't
   focused, polling files every 100 ms, released on focus.
2. **Never trust ids from outside.** Session ids become file names: keep
   `valid_id()` (alphanumeric, `-`, `_`, ≤128 chars). In Luau, ids go to
   `runAsync` as argv tables via `shared.run()`, never into `sh -c` strings.
3. **State writes are atomic** (`save()`: tmp file + rename) and every
   load-modify-save holds `lock()` (flock on the state dir), so parallel hooks
   don't overwrite each other. `watch` may rewrite a file (done → idle, or
   interrupted → idle, in `mark_idle()`); it re-reads first and only writes if
   `status` and `updated` are unchanged, so an adapter write that just landed
   wins. Keep that compare-before-write pattern for any watch-side mutation.
4. **`watch` stays cheap and exits when stdout closes.** It wakes on niri
   events and otherwise every 400 ms: spawn no processes per tick (tmux and
   git lookups are cached 3 s in `Ctx` with `cached()`, mux by pid, transcripts
   by size+mtime, session files by the state dir's mtime). Read git state from
   `.git` files (`git.rs`), never by running `git`. Don't swallow stdout write
   errors, or every Noctalia reload leaks a process.
5. **Dependencies:** `serde` and `serde_json` only, plus std. Talk to niri over
   `$NIRI_SOCKET` with `niri_request()`, not `niri msg`. External tools (tmux,
   kitty, kill) only through `run()`, only when a session actually uses them.
   A new crate needs a reason and updates `Cargo.lock` (the flake builds from it).
6. **Only write to a tty that is a `/dev/pts/*`.** `/proc/<pid>/fd/0` can be a
   socket or pipe; resolve it and check before opening (see `ring_bell()`),
   or you create a junk file named `socket:[…]` in the cwd.
7. **Plugin API level** is `plugin_api = 56` (notification actions). Using a
   newer API means raising it, and the installed Noctalia must support it.
   `noctalia plugins lint` does **not** check API levels: a too-new level only
   shows as `incompatible` in `noctalia msg plugins list`.
8. **The plugin directory must be named `agents`** (the id's last part).
   Noctalia looks plugins up by that name inside a path source; under any other
   name enabling fails with `parse error: File could not be opened for reading`.
9. **No config files of our own.** Plugin settings go in `plugin.toml`
   (`[[setting]]` / `[[widget.setting]]`) with labels in
   `agents/translations/en.json`; read them with `noctalia.getConfig(key)`.
   Settings `watch` needs are passed as flags when the service starts it.

## Recipes

### Add another agent

The session file is agent-agnostic: an adapter only creates and updates
`sessions/<id>.json` through `load_or_new()` / `set_cwd()` / `set_status()` /
`save()`.

1. Find what the agent exposes: hooks (best), a notify program, or a plugin
   system that can run a command (then `agentd report` may already be enough -
   document it in the README instead of writing code).
2. Hooks with Claude-like JSON: add an arm to `canonical()` mapping its event
   names onto the Claude ones, plus any extra notification types to the
   `needs_you` match in `cmd_hook()`, and its event list as a `*_EVENTS`
   const for `install-hooks`.
3. Different payloads: a `cmd_<agent>_notify` like `cmd_codex_notify`.
4. `find_agent_pid(name)` finds the agent process by comm, argv0 or argv1
   basename containing `name`, skipping processes whose args mention `agentd`.
   Check that holds for the new agent (node CLIs show up as `node …/bin/x`).
5. `install-hooks --agent <name>`: back up first (`backup_and_read`),
   idempotent, with an uninstall path. Never rewrite a config format you can't
   parse safely - Codex gets a single line prepended, nothing else touched.
6. README: the status table, Setup, and Limitations (say what is untested).

### Add a multiplexer (zellij, ...)

1. `detect_mux()`: recognize it from the agent's environment
   (`proc_env(pid)`) and return a `Mux { kind, target, socket }`.
2. `window_root()`: if the agent isn't a descendant of the terminal window's
   process (true for any server-based multiplexer), return the pid of the
   client's terminal; cache the lookup in `Ctx`.
3. `mux_select()`: select the pane/tab before niri focus.
4. `mux_text()` and `mux_key()`: type literal text, and press one key byte
   (Esc, Enter); interrupt, send and Allow all go through them.
5. Panel: `shared.facts()` shows `mux.kind`; Allow, Interrupt and the reply
   box appear for any `mux`, so make sure typing works before adding detection.

### Add a field to cards / tooltip / launcher

Rust: set it in the adapter for the right event (truncate user-controlled text
with `truncate()`), or derive it in `collect()`. Luau: `card()` in
`panel.luau`, tooltip rows in `bar.luau`, results in `launcher.luau`, or the
one-line summary `shared.facts()`.

### Add a CLI command

A `cmd_*` fn and a `match` arm in `main()`; commands taking a session id use
`id_cmd(...)` and `find_session()` (prefix match). Update `USAGE` and the
README's Usage section.

### Add a plugin action

UI clicks call `shared.run(action, id)`: fire-and-forget (`runAsync(argv)`
with no callback), so it survives `panel.close()`; pass an `onError` callback
when the UI should show failures (the panel's `showError`). Keyboard/IPC entry
points go in `onIpc(event, payload)` in `service.luau`
(`noctalia msg plugin marcf/agents:service all <event> [payload]`).
Destructive actions need a confirm step (see the panel's End button).

### Noctalia UI/API reference

The full plugin API (every `noctalia.*`, `ui.*`, `barWidget.*`, `panel.*`,
`launcher.*` member and its API level) is `noctalia.d.luau` in the official
plugins repo. Noctalia keeps a checkout of it:

```sh
git -C ~/.local/state/noctalia/plugins/sources/official/repo show HEAD:noctalia.d.luau
git -C ~/.local/state/noctalia/plugins/sources/official/repo show HEAD:example/plugin.toml
```

Props not listed there are skipped by the host with a log line. Panels are the
only place for `ui.scroll`, `ui.input` and `ui.select`; the bar takes one
row/column of glyphs, labels, boxes and buttons. Callbacks receive strings.

## Testing - do all of this before saying a change works

Run from the repo root. Use fresh `mktemp -d` dirs for scratch state and fake
homes, and never `rm -rf` a variable you reassigned (like `HOME`).

1. **Build and test:** `cargo build --release` with no warnings, then
   `cargo test --release`. `tests/cli.rs` drives the binary end to end in a
   scratch runtime dir and home per test; a new adapter, status rule or
   snapshot field gets a case there (the nix build runs them too).
2. **Adapters, isolated:** a scratch runtime dir keeps real sessions untouched:

   ```sh
   export XDG_RUNTIME_DIR=$(mktemp -d)
   A=$PWD/target/release/agentd
   echo '{"session_id":"t1","hook_event_name":"UserPromptSubmit","cwd":"'$PWD'","prompt":"hi"}' | $A hook
   echo '{"session_id":"t1","hook_event_name":"PreToolUse","tool_name":"Bash","tool_input":{"command":"ls"}}' | $A hook
   echo '{"session_id":"t1","hook_event_name":"PermissionRequest","tool_name":"Bash"}' | $A hook
   echo '{"session_id":"t1","hook_event_name":"Stop","last_assistant_message":"done"}' | $A hook
   echo '{"session_id":"g1","hook_event_name":"BeforeTool","tool_name":"x","tool_input":{}}' | $A hook --agent gemini
   $A codex-notify '{"type":"agent-turn-complete","thread-id":"x1","cwd":"/tmp","input-messages":["hi"],"last-assistant-message":"ok"}'
   sleep 300 & $A report --agent test --id r1 --status working --pid $!
   $A list --json
   timeout 2 $A watch 300   # done -> idle if this terminal's window is focused
   $A stop r1; echo '{"session_id":"t1","hook_event_name":"SessionEnd"}' | $A hook; $A list
   ```

   Run from inside an agent session, sessions without `--pid` attach to that
   agent, so they are "alive" and get a real `window_id`. For transcript
   fields, pass a real `transcript_path` from `~/.claude/projects/*/`.
3. **Installers:** against a fake home, never the real one:
   `H=$(mktemp -d); HOME=$H $A install-hooks --agent gemini; cat $H/.gemini/settings.json`,
   then the uninstall, which must leave the file as it was.
4. **Multiplexers:** tmux isn't necessarily installed; use
   `nix shell nixpkgs#tmux -c bash -c '...'` with a socket in a temp dir
   (`tmux -S $S new-session -d ...`), and `report --pid <pane pid>`. To test
   window mapping, attach a terminal to it: `alacritty -e tmux -S $S attach`
   with `WAYLAND_DISPLAY` copied from the noctalia process
   (`/proc/<pid>/environ`) if your shell lacks it. Kill the tmux server and the
   terminal afterwards, and refocus your own window.
5. **Plugin lint:** `noctalia plugins lint agents` must report 0 errors.
6. **Reload the live plugin:**

   ```sh
   install -Dm755 target/release/agentd ~/.local/bin/agentd   # if not using the nix build
   noctalia msg plugins disable marcf/agents; sleep 3; noctalia msg plugins enable marcf/agents; sleep 6
   noctalia msg plugins list | grep marcf         # "enabled", not "disabled"/"incompatible"
   pgrep -a -x agentd                             # exactly one `agentd watch`
   grep -E 'WRN|ERR' ~/.cache/noctalia/noctalia.log | tail   # Luau errors land here
   ```

   Wait between disable and enable: enabling while the previous export is
   still running fails, and each failure pops an error notification on the
   user's screen. A one-off `unknown widget "marcf/agents:bar"` warning right
   after a reload is normal.
   Noctalia runs the `agentd` on *its* PATH, which on NixOS is the system
   (flake input) build, not `~/.local/bin`: check
   `readlink -f /proc/$(pgrep -x agentd)/exe` before trusting what you see.
7. **Look at it:** a fake session in the *real* runtime dir, then screenshots:

   ```sh
   agentd report --agent claude --id demo-1 --status blocked --detail "Permission: Bash" --pid <some live agent pid>
   noctalia msg panel-toggle marcf/agents:panel; sleep 1
   niri msg action screenshot-screen --show-pointer false --path /tmp/agents.png   # then view it
   noctalia msg panel-close
   noctalia msg panel-open launcher /ag          # launcher providers (/wt too)
   agentd report --agent claude --id demo-1 --status end
   ```

   A fake *blocked* session on an unfocused window also triggers a real
   notification and, with the bell on, marks that window urgent; tell the user.
8. **Focus path:** `agentd focus <id>` or
   `noctalia msg plugin marcf/agents:service all focus <id>` should move niri
   focus (`niri msg -j focused-window`). Refocus your own window afterwards.
9. **Nix:** `nix build "path:$PWD"` still builds, so the flake and
   `Cargo.lock` agree.

If a step can't run here (no niri session, no Noctalia, agent not installed),
say which steps were skipped instead of reporting the change as verified.

## Docs

Update `README.md` in the same change when you add a status, command, setting,
supported agent, multiplexer or keybinding.
