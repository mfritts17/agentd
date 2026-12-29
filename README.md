# agentd

See what your coding agents are doing without leaving your desktop. agentd puts
your agent sessions in the [Noctalia](https://noctalia.dev) bar on
[niri](https://github.com/YaLTeR/niri), takes you to an agent's window, tmux
pane or kitty/wezterm tab in one click, and lets you answer their permission
prompts. Inspired by herdr, but for agents running in ordinary terminals: no
multiplexer to adopt.

Works with [Claude Code](https://claude.com/claude-code) out of the box, has
adapters for Gemini CLI and Codex, and a generic `agentd report` command for
anything else.

![The agents panel: one agent waits for permission, one works, two are idle](agents/images/panel.png)

![The approve dialog, with Deny and Allow](agents/images/dialog.png)

- **Bar widget:** one dot per agent, colored by status, plus a count of agents
  that want your attention. Click a dot to jump to that agent; hover for a
  summary.
- **Panel:** every session, the ones that need you first. Each card is titled
  with its git branch and project, and shows what the agent is doing right now
  (`Bash: cargo test`, or `Permission: Bash: rm -rf target` when it asks), your
  last prompt, how long it has been working, its model and context size, and how
  long it has worked and waited on you in total. Click a card to jump to it, or
  use Up / Down (or `k` / `j`) and Enter. A waiting permission prompt shows
  its full request with **Allow** / **Deny** (or `a` / `d` on the selected
  card). You can also **Interrupt** an agent (sends Esc), type a
  **reply** into it, or **End** it. Interrupt and reply need tmux, kitty or
  wezterm.
- **Approve dialog:** when Claude Code asks for permission and you aren't
  looking at its window, a dialog pops up over everything, like a polkit agent:
  which agent, which tool, the full command, and **Allow** / **Deny**, which
  answer the prompt directly (any terminal). **Go to agent** jumps to it
  instead; focusing its window hands the prompt back to its terminal. Several
  waiting prompts come one at a time, longest waiting first. It stays away while
  the panel is open, which shows the same requests.
- **Notifications** when an agent asks for permission or finishes, unless
  you're already looking at it. Click one to jump to the agent. Permission
  prompts get the approve dialog instead.
- **Urgent windows:** when an agent needs you, agentd rings its terminal's
  bell, so niri marks the window urgent and Noctalia's workspace indicator
  lights up the workspace it's on.

## How it works

```
Claude Code / Gemini hooks ─▶ agentd hook ─────┐
Codex notify ───────────────▶ agentd codex-notify ─▶ $XDG_RUNTIME_DIR/agentd/sessions/<id>.json
anything else ──────────────▶ agentd report ───┘                  │
                                                                  ▼
Noctalia plugin ◀── one JSON line per change ── agentd watch ◀── niri events, tmux, transcripts, .git
       │
       └── click ──▶ agentd focus <id> ──▶ tmux select-pane / kitty focus-window ──▶ niri FocusWindow
```

`agentd` is a small Rust binary with no runtime dependencies (tmux and kitty
are used only when a session runs inside them):

- **Adapters** (`hook`, `codex-notify`, `report`) update one state file per
  session. They always exit 0 and never block, so they can't get in the
  agent's way.
- **`agentd watch`** prunes sessions whose process has exited and maps each one
  to its niri window: through the agent's parent processes up to the terminal
  that owns a window, or for tmux through the terminal of the attached client.
  It reads the context size and model from Claude Code transcripts, the branch
  from the repository's `.git` files, and prints a snapshot
  whenever something changes, with a heartbeat every 5 seconds. It follows
  niri's event stream, so focus changes show at once, and re-reads session
  files only when one changed; it starts no processes while it runs, except
  tmux lookups for tmux sessions (cached).
- **`agentd focus <id>`** selects the session's tmux pane or kitty/wezterm tab,
  then focuses its window over niri's IPC socket.

How the approve dialog works: Claude Code's `PermissionRequest` hook runs
before it shows its own prompt. When `agentd watch` is running (so Noctalia can
show the dialog) and the agent's window isn't focused, `agentd hook` marks the
session as asking and waits for `agentd decide <id> allow|deny`, then hands
Claude the answer. It stops waiting when you focus the window, when the session
moves on, or after 590 s, and Claude shows its terminal prompt as usual. With
Noctalia not running, or the window focused, it doesn't wait at all.

| Status | Claude Code | Gemini CLI | Codex |
| --- | --- | --- | --- |
| `working` | `UserPromptSubmit`, `PreToolUse`, `PostToolUse` | `BeforeAgent`, `BeforeTool`, `AfterTool` | not reported |
| `blocked` (needs you) | `PermissionRequest`, permission/elicitation `Notification` | `ToolPermission` `Notification` | not reported |
| `idle` | `Stop`, `SessionStart`, or you pressed Esc (read from the transcript) | `AfterAgent`, `SessionStart` | `agent-turn-complete` |
| removed | `SessionEnd`, or the process is gone | same | process gone |

## Install

### NixOS (flake)

```nix
{
  inputs.agentd.url = "github:mfritts17/agentd";

  outputs = { nixpkgs, agentd, ... }: {
    nixosConfigurations.myhost = nixpkgs.lib.nixosSystem {
      modules = [ agentd.nixosModules.default ./configuration.nix ];
    };
  };
}
```

### Cargo

```sh
cargo install --git https://github.com/mfritts17/agentd
```

If `~/.cargo/bin` (or wherever you install it) is not on the PATH Noctalia runs
with, set the plugin's **agentd command** setting to the absolute path. The
plugin also finds `~/.local/bin/agentd` on its own.

## Setup

1. **Hook up your agents.** Each command backs up the file it edits first, is
   safe to run twice, and has an `uninstall-hooks` twin:

   ```sh
   agentd install-hooks                   # Claude Code: ~/.claude/settings.json (honors CLAUDE_CONFIG_DIR)
   agentd install-hooks --agent gemini    # Gemini CLI: ~/.gemini/settings.json
   agentd install-hooks --agent codex     # Codex: notify = [...] in ~/.codex/config.toml
   ```

   Running Claude Code sessions pick the hooks up without a restart. Run it
   again after upgrading agentd: the `PermissionRequest` hook needs the 600 s
   timeout the approve dialog waits under.

2. **Noctalia plugin:** register this repo as a plugin source (Noctalia finds
   the plugin in `agents/`) and enable it:

   ```sh
   noctalia msg plugins source add agentd path /path/to/agentd
   noctalia msg plugins enable marcf/agents
   ```

   The plugin needs Noctalia with plugin API 56 or newer.

3. **Bar widget:** add **Agents** to a bar in Noctalia's settings, or by id
   (`marcf/agents:bar`) in your bar's widget list.

Noctalia needs `NIRI_SOCKET` in its environment to find windows. It has it when
it's started from the niri session, for example as a user service bound to
`graphical-session.target`.

### Other agents: `agentd report`

Any agent with a hook, plugin or wrapper script can report its own status:

```sh
agentd report --agent aider --id "$SESSION" --status working --detail "editing main.py"
agentd report --agent aider --id "$SESSION" --status blocked --detail "waiting for confirmation"
agentd report --agent aider --id "$SESSION" --status end
```

`--pid` names the agent process (default: the nearest parent whose name
contains `--agent`); agentd uses it to find the window and to drop the session
when the process exits. Also takes `--cwd` and `--prompt`.

### tmux, kitty and wezterm

Sessions inside **tmux** need no setup: agentd reads `TMUX`/`TMUX_PANE` from the
agent's environment, and focusing selects the pane, switches a client to it
(preferring one already on that session) and focuses that client's terminal.

Sessions in **kitty** get exact tab focus, Allow, Interrupt and replies when
kitty's remote control is on (`allow_remote_control socket-only` and
`listen_on unix:@kitty-{kitty_pid}` in `kitty.conf`).

Sessions in **wezterm** need no setup: agentd reads `WEZTERM_PANE` and
`WEZTERM_UNIX_SOCKET` and drives the pane with `wezterm cli`.

## Usage

```sh
agentd list                # status, agent, project, niri window id, current activity
agentd list --json         # the same snapshot the plugin receives
agentd focus <id>          # a unique prefix of the session id is enough
agentd interrupt <id>      # Esc to the agent (tmux/kitty/wezterm sessions)
agentd decide <id> allow|deny   # answer a permission prompt waiting on the approve dialog
agentd send <id> <text>    # type text and press Enter (tmux/kitty/wezterm sessions)
agentd stop <id>           # end the session (SIGTERM)
```

### Keybindings

```kdl
// niri config.kdl, inside binds { }
Mod+A { spawn "noctalia" "msg" "panel-toggle" "marcf/agents:panel"; }
Mod+Shift+A { spawn "noctalia" "msg" "plugin" "marcf/agents:service" "all" "focus-attention"; }
```

The first opens the panel, like the bar icon. The second focuses the session
that has needed you longest; pressing it again while on one moves to the next.
The service also takes `focus`, `interrupt` and `stop` with a session id.

To answer the approve dialog from the keyboard:

```kdl
Mod+Return repeat=false { spawn-sh "noctalia msg plugin marcf/agents:service all allow 'niri msg action spawn -- alacritty' || alacritty"; }
Mod+Escape repeat=false allow-inhibiting=false { spawn-sh "noctalia msg plugin marcf/agents:service all deny 'niri msg action toggle-keyboard-shortcuts-inhibit' || niri msg action toggle-keyboard-shortcuts-inhibit"; }
```

With the panel open they answer its selected card instead.

The optional command after `allow` / `deny` runs when no dialog is open, so the
keys keep their usual job (here a terminal, and niri's shortcut-inhibit toggle);
the part after `||` covers Noctalia not running. Keys are ignored in the first
half second after a request appears, and `repeat=false` stops a held key, so
neither can approve the next request unseen.

### Plugin settings

| Setting | Default | |
| --- | --- | --- |
| agentd command | `agentd` | Name or absolute path of the binary |
| Notifications | on | Notify on *needs you* and *finished* while the agent's window isn't focused |
| Mark window urgent | on | Ring the terminal bell when an unfocused agent needs you |
| Hide when no agents | off | Bar widget setting |

## Layout

```
src/                 the agentd binary
  main.rs            command dispatch and usage
  adapters.rs        hook, codex-notify and report: agent events into session files
  approve.rs         the approve dialog's wait in the hook, `agentd decide`
  session.rs         the session file: fields, load/save, lock, statuses
  watch.rs           collect() and snapshots, `agentd watch`
  commands.rs        list, focus, interrupt, send, stop
  niri.rs            niri IPC and its event stream
  mux.rs             tmux, kitty and wezterm
  transcript.rs      Claude Code transcripts: context size, model, interrupts
  git.rs             the branch, from .git files
  install.rs         install-hooks / uninstall-hooks
  procfs.rs          /proc helpers, running external tools
tests/cli.rs         end-to-end tests of the binary (`cargo test`)
agents/              the Noctalia plugin (marcf/agents); the folder name must match the id
  plugin.toml        manifest: service, bar widget, panel, approve dialog
  service.luau       owns the `agentd watch` stream, publishes plugin state, notifies
  bar.luau           bar widget
  panel.luau         panel: session cards
  approve.luau       approve dialog (a layer)
  shared.luau        status vocabulary, formatting, agentd actions
  translations/      on-screen text
  images/            screenshots for both READMEs
  README.md          the plugin's page in the plugin store
flake.nix            package + NixOS module
```

## Limitations

- **Codex reports finished turns only,** so Codex sessions appear once a turn
  completes and never show *working* or *needs you*.
- **Gemini CLI and Codex adapters follow those tools' documented hook and
  notify formats** but haven't been run against them yet. Reports welcome.
- **Context size is read from Claude Code transcripts** only.
- **The approve dialog is Claude Code only:** it's the one agent with a hook
  that can answer a permission prompt.
- **Interrupt and replies need tmux, kitty or wezterm.** A plain terminal gives
  no way to type into the agent; End and the approve dialog work everywhere.
  The kitty and wezterm paths follow their documented CLIs but haven't been run
  against them yet.
- **Esc is noticed from Claude Code transcripts** only; Gemini and Codex
  sessions stay *working* after an interrupt until their next event.
- **One window per terminal process.** Several windows served by one terminal
  process (`alacritty msg create-window`, one kitty instance with several OS
  windows) can't be told apart.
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
