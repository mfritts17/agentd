# Agents

See what your coding agents are doing from the Noctalia bar on niri: who needs
you, who is working and who is idle. Answer Claude Code's permission prompts
without switching to its terminal, and jump to any agent's window in one click.

![The agents panel: agents grouped by repository, one waiting for permission](images/panel.png)

## Plugin

| Field | Value |
| --- | --- |
| ID | `marcf/agents` |
| Entries | Bar widget: `bar`; panel: `panel`; service: `service`; layer: `approve` |

## Requirements

- The **niri** compositor, to find and focus windows. `NIRI_SOCKET` must be in
  Noctalia's environment, as it is when niri starts it.
- [`agentd`](https://github.com/mfritts17/agentd) on `PATH`, a small Rust program
  that tracks the agents. Install it with Cargo, or from the repository's Nix
  flake:

  ```sh
  cargo install --git https://github.com/mfritts17/agentd
  ```

- Hooks in the agents you use, so they report to `agentd`. Each command backs up
  the file it edits, and `agentd uninstall-hooks` undoes it:

  ```sh
  agentd install-hooks                 # Claude Code
  agentd install-hooks --agent gemini  # Gemini CLI
  agentd install-hooks --agent codex   # Codex
  ```

Any other agent can report itself with `agentd report`; see the `agentd` README.

## Usage

**Bar widget:** add `marcf/agents:bar` to a bar in Noctalia's settings. It shows
one dot per agent, colored by status, and how many need you. Click a dot to jump
to that agent, or the robot to open the panel. Hover for a summary.

**Panel:** open it from the bar widget, or with:

```sh
noctalia msg panel-toggle marcf/agents:panel
```

Agents that need you come first, then the one you were in last. Agents in the
same repository, including its worktrees, are grouped. Each card shows an agent's
branch and project, your first and last prompts, what it is doing, its model and
context size. Click a card to jump to it.

| Key | Action |
| --- | --- |
| Up / Down, `k` / `j` | Select a card |
| Return | Jump to the selected agent |
| `a` / `d` | Allow / deny the selected agent's permission prompt |

Agents in tmux, kitty or wezterm can also be interrupted, and sent a reply while
idle.

**Approve dialog:** when Claude Code asks for permission while its window isn't
focused, a dialog shows the full request with **Allow** and **Deny**. **Go to
agent** jumps there. Claude asks in its terminal too, so you can answer in either
place, for example over SSH.

![The approve dialog, with Deny and Allow](images/dialog.png)

**Notifications** tell you when an agent needs you or finishes while its window
isn't focused. Click one to jump to the agent.

## Settings

| Setting | Type | Default | Description |
| --- | --- | --- | --- |
| `agentd_command` | `string` | `agentd` | Name or absolute path of the `agentd` binary. `~/.local/bin/agentd` is found without setting this. |
| `notify` | `bool` | `true` | Notify when an agent needs you or finishes while its window isn't focused. |
| `urgent_bell` | `bool` | `true` | Ring the terminal bell of an unfocused agent that needs you, so niri marks its window urgent. |
| `hide_when_empty` | `bool` | `false` | Bar widget setting: hide the widget while no agent is running. |

## IPC

```sh
noctalia msg plugin marcf/agents:service all <event> [payload]
```

| Event | Payload | Effect |
| --- | --- | --- |
| `allow`, `deny` | a command (optional) | Answer the request in the approve dialog, or the panel's selected card. With nothing waiting, run the command instead. |
| `focus-attention` | | Jump to the agent that has needed you longest; again for the next. |
| `focus`, `interrupt`, `stop` | session id | Act on one agent. |
| `restart` | | Restart `agentd watch`. |

niri keybindings that open the panel, and answer prompts while keeping the keys'
usual jobs the rest of the time:

```kdl
Mod+A { spawn "noctalia" "msg" "panel-toggle" "marcf/agents:panel"; }
Mod+Return repeat=false { spawn-sh "noctalia msg plugin marcf/agents:service all allow 'niri msg action spawn -- alacritty' || alacritty"; }
Mod+Escape repeat=false allow-inhibiting=false { spawn-sh "noctalia msg plugin marcf/agents:service all deny 'niri msg action toggle-keyboard-shortcuts-inhibit' || niri msg action toggle-keyboard-shortcuts-inhibit"; }
```

## Notes

- **Processes:** the service keeps one `agentd watch` running. Buttons and IPC
  events run `agentd` with a session id, and `allow` / `deny` can run the command
  you give them. The `stop` event runs `kill`. `agentd` calls `tmux`,
  `kitty` or `wezterm` only for agents running inside them.
- **Files:** `agentd` keeps session state in `$XDG_RUNTIME_DIR/agentd` and reads
  Claude Code's transcripts for the first prompt, model and context size. Only
  `agentd install-hooks` and `uninstall-hooks`, which you run yourself, edit your
  agents' configuration.
- **Network:** none.
- **Permission answers** work with Claude Code only. Keys are ignored for half a
  second after a request appears, so a double press can't answer the next one.
- **Gemini CLI and Codex** support follows their documented hooks and hasn't been
  tried against them yet. Codex only reports finished turns.
