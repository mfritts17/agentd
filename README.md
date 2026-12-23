# agentd

See what your coding agents are doing without leaving your desktop. agentd puts
[Claude Code](https://claude.com/claude-code) sessions in the
[Noctalia](https://noctalia.dev) bar on [niri](https://github.com/YaLTeR/niri),
and takes you to an agent's window in one click. Inspired by herdr, but for
agents running in plain terminal windows: no multiplexer to adopt.

- **Bar widget:** one dot per agent, colored by status, plus a count of agents
  that want your attention. Click a dot to jump to that agent.
- **Panel:** sessions grouped as *Needs you*, *Done*, *Working* and *Idle*, with
  what each one is doing right now (`Bash: cargo test`, `Edit: main.rs`) and
  your last prompt. Click a card to focus its window.
- **Notifications** when an agent asks for permission or finishes, unless
  you're already looking at it.
- **Done → idle once seen:** a finished agent stays highlighted until you focus
  its window.

## How it works

```
Claude Code ──hooks──▶ agentd hook ──▶ $XDG_RUNTIME_DIR/agentd/sessions/<id>.json
                                                    │
Noctalia plugin ◀── one JSON line per change ── agentd watch ◀── niri IPC (windows)
       │
       └── click ──▶ agentd focus <id> ──▶ niri FocusWindow
```

`agentd` is a small Rust binary with no runtime dependencies:

- **`agentd hook`** is registered as a Claude Code hook for the session
  lifecycle events. It reads the event from stdin and updates one state file
  per session. It always exits 0, so it can never get in Claude's way.
- **`agentd watch`** prunes sessions whose process has exited, maps each
  session to its niri window (by walking the agent's parent processes up to the
  terminal that owns a window), and prints a snapshot whenever something
  changes, with a heartbeat every 5 seconds.
- **`agentd focus <id>`** focuses the session's window over niri's IPC socket.

| Status | Set by |
| --- | --- |
| `working` | `UserPromptSubmit`, `PreToolUse`, `PostToolUse` |
| `blocked` (needs you) | `PermissionRequest`, permission / elicitation `Notification` |
| `done` | `Stop` |
| `idle` | `SessionStart`, or a `done` session whose window you focused |
| removed | `SessionEnd`, or the agent process is gone |

## Install

### NixOS (flake)

```nix
{
  inputs.agentd.url = "github:<you>/agentd";

  outputs = { nixpkgs, agentd, ... }: {
    nixosConfigurations.myhost = nixpkgs.lib.nixosSystem {
      modules = [ agentd.nixosModules.default ./configuration.nix ];
    };
  };
}
```

### Cargo

```sh
cargo install --path .
```

If `~/.cargo/bin` (or wherever you install it) is not on the PATH Noctalia runs
with, set the plugin's **agentd command** setting to the absolute path. The
plugin also finds `~/.local/bin/agentd` on its own.

## Setup

1. **Claude Code hooks:** add them to `~/.claude/settings.json` (a backup is
   written next to it first; honors `CLAUDE_CONFIG_DIR`):

   ```sh
   agentd install-hooks          # agentd uninstall-hooks to remove them
   ```

   Running sessions pick the hooks up without a restart.

2. **Noctalia plugin:** register this repo as a plugin source (Noctalia scans
   it and finds the plugin in `noctalia/`) and enable it:

   ```sh
   noctalia msg plugins source add agentd path /path/to/agentd
   noctalia msg plugins enable marcf/agents
   ```

3. **Bar widget:** add **Agents** to a bar in Noctalia's settings, or by id
   (`marcf/agents:bar`) in your bar's widget list.

Noctalia needs `NIRI_SOCKET` in its environment to find windows. It has it when
it's started from the niri session, for example as a user service bound to
`graphical-session.target`.

## Usage

```sh
agentd list                # status, project, niri window id, current activity
agentd list --json         # the same snapshot the plugin receives
agentd focus <session-id>  # a unique prefix of the id is enough
```

### Keybinding: jump to the agent that needs you

```kdl
// niri config.kdl, inside binds { }
Mod+A { spawn "noctalia" "msg" "plugin" "marcf/agents:service" "all" "focus-attention"; }
```

This focuses the most urgent session: one that needs you first, then one that
finished.

### Plugin settings

| Setting | Default | |
| --- | --- | --- |
| agentd command | `agentd` | Name or absolute path of the binary |
| Notifications | on | Notify on *needs you* and *finished* while the agent's window isn't focused |
| Hide when no agents | off | Bar widget setting |

## Layout

```
src/main.rs          the agentd binary
noctalia/            the Noctalia plugin (marcf/agents)
  plugin.toml        manifest: service, bar widget, panel
  service.luau       owns the `agentd watch` stream, publishes plugin state, notifies
  bar.luau           bar widget
  panel.luau         session panel
  shared.luau        status colors and labels, focus helper
flake.nix            package + NixOS module
```

## Limitations

- **Claude Code only** for now. Another agent needs an adapter that turns its
  events into the same session file.
- **One window per terminal process.** Window lookup goes by process id, so
  several windows served by one terminal process (`alacritty msg
  create-window`, a kitty instance with several OS windows) can't be told
  apart. Terminal tabs and tmux panes aren't selected, only their window.
- **niri only** for window focus. Statuses and notifications work anywhere
  Noctalia runs.

## Contributing

The repo ships a Claude Code skill,
[`.claude/skills/extend-agentd`](.claude/skills/extend-agentd/SKILL.md): the
architecture, the rules that keep the hook path safe, recipes for common
additions (another agent, a card field, a CLI command) and the full test loop.
Coding agents working in this repo load it automatically, and it's a good read
for humans too.

## License

MIT
