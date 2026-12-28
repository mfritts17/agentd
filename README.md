# agentd

See what your coding agents are doing without leaving your desktop. agentd puts
your agent sessions in the [Noctalia](https://noctalia.dev) bar on
[niri](https://github.com/YaLTeR/niri), takes you to an agent's window, tmux
pane or kitty/wezterm tab in one click, and lets you move between the git
worktrees your agents run in. Inspired by herdr, but for agents running in
ordinary terminals: no multiplexer to adopt.

Works with [Claude Code](https://claude.com/claude-code) out of the box, has
adapters for Gemini CLI and Codex, and a generic `agentd report` command for
anything else.

- **Bar widget:** one dot per agent, colored by status, plus a count of agents
  that want your attention. Click a dot to jump to that agent; hover for a
  summary.
- **Panel:** sessions grouped as *Needs you*, *Done*, *Working* and *Idle*. Each
  card shows what the agent is doing right now (`Bash: cargo test`, or
  `Permission: Bash: rm -rf target` when it asks), your last prompt, how long
  it has been working, its model, context size and git branch, and how long it
  has worked and waited on you in total. Click a card to jump to it, **Allow** a
  permission prompt, **Interrupt** it (sends Esc), type a **reply** into it, or
  **End** it. Allow, Interrupt and reply need tmux, kitty or wezterm.
- **Worktrees:** the panel's *Worktrees* view lists every worktree of the
  repositories your agents run in, grouped by repository, with the branch and
  the agents in each. Click one to jump to its agent, or to open a terminal
  there when none runs in it. Type a branch name to add a worktree (beside the
  main checkout, as `<repo>-<branch>`); **Remove** runs `git worktree remove`,
  which refuses uncommitted changes, and agentd refuses while an agent runs in
  it. The branch is kept.
- **Launcher:** type `/ag` in the Noctalia launcher to search sessions by
  project, activity or prompt, or `/wt` to search worktrees by repository,
  branch or path; Enter jumps to one.
- **Notifications** when an agent asks for permission or finishes, unless
  you're already looking at it. **Show** (or clicking the notification) jumps
  to the agent; **Allow** answers the permission prompt.
- **Urgent windows:** when an agent needs you, agentd rings its terminal's
  bell, so niri marks the window urgent and Noctalia's workspace indicator
  lights up the workspace it's on.
- **Done → idle once seen:** a finished agent stays highlighted until you focus
  its window.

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
  and worktrees from the repository's `.git` files, and prints a snapshot
  whenever something changes, with a heartbeat every 5 seconds. It follows
  niri's event stream, so focus changes show at once, and re-reads session
  files only when one changed; it starts no processes while it runs, except
  tmux lookups for tmux sessions (cached).
- **`agentd focus <id>`** selects the session's tmux pane or kitty/wezterm tab,
  then focuses its window over niri's IPC socket.

| Status | Claude Code | Gemini CLI | Codex |
| --- | --- | --- | --- |
| `working` | `UserPromptSubmit`, `PreToolUse`, `PostToolUse` | `BeforeAgent`, `BeforeTool`, `AfterTool` | not reported |
| `blocked` (needs you) | `PermissionRequest`, permission/elicitation `Notification` | `ToolPermission` `Notification` | not reported |
| `done` | `Stop` | `AfterAgent` | `agent-turn-complete` |
| `idle` | `SessionStart`, `done` and you focused its window, or you pressed Esc (read from the transcript) | `SessionStart`, or `done` and you focused its window | same |
| removed | `SessionEnd`, or the process is gone | same | process gone |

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

1. **Hook up your agents.** Each command backs up the file it edits first, is
   safe to run twice, and has an `uninstall-hooks` twin:

   ```sh
   agentd install-hooks                   # Claude Code: ~/.claude/settings.json (honors CLAUDE_CONFIG_DIR)
   agentd install-hooks --agent gemini    # Gemini CLI: ~/.gemini/settings.json
   agentd install-hooks --agent codex     # Codex: notify = [...] in ~/.codex/config.toml
   ```

   Running Claude Code sessions pick the hooks up without a restart.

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
agentd send <id> [text]    # type text and press Enter; no text accepts a permission prompt
agentd stop <id>           # end the session (SIGTERM)
agentd worktree add <dir> <branch>   # new worktree beside the repo as <repo>-<branch>; prints its path
agentd worktree remove <path>        # git worktree remove, refused while an agent runs in it
```

### Keybinding: jump to the agent that needs you

```kdl
// niri config.kdl, inside binds { }
Mod+A { spawn "noctalia" "msg" "plugin" "marcf/agents:service" "all" "focus-attention"; }
```

This focuses the session that has waited longest: one that needs you first,
then one that finished. Pressing it again while on one moves to the next. The
service also takes `focus`, `interrupt` and `stop` with a session id.

To open the panel straight on the worktree view:

```kdl
Mod+Shift+W { spawn "noctalia" "msg" "panel-toggle" "marcf/agents:panel" "worktrees"; }
```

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
  session.rs         the session file: fields, load/save, lock, statuses
  watch.rs           collect() and snapshots, `agentd watch`
  commands.rs        list, focus, interrupt, send, stop
  niri.rs            niri IPC and its event stream
  mux.rs             tmux, kitty and wezterm
  transcript.rs      Claude Code transcripts: context size, model, interrupts
  git.rs             worktrees from .git files, `agentd worktree`
  install.rs         install-hooks / uninstall-hooks
  procfs.rs          /proc helpers, running external tools
tests/cli.rs         end-to-end tests of the binary (`cargo test`)
agents/              the Noctalia plugin (marcf/agents); the folder name must match the id
  plugin.toml        manifest: service, bar widget, panel, launcher providers
  service.luau       owns the `agentd watch` stream, publishes plugin state, notifies
  bar.luau           bar widget
  panel.luau         panel: sessions and worktrees views
  launcher.luau      `/ag` launcher provider
  worktrees.luau     `/wt` launcher provider
  shared.luau        status vocabulary, formatting, agentd actions
flake.nix            package + NixOS module
```

## Limitations

- **Codex reports finished turns only,** so Codex sessions appear once a turn
  completes and never show *working* or *needs you*.
- **Gemini CLI and Codex adapters follow those tools' documented hook and
  notify formats** but haven't been run against them yet. Reports welcome.
- **Context size is read from Claude Code transcripts** only.
- **Allow, Interrupt and replies need tmux, kitty or wezterm.** A plain
  terminal gives no way to type into the agent; End works everywhere. Allow
  presses Enter, which picks the prompt's default answer (Yes). The kitty and
  wezterm paths follow their documented CLIs but haven't been run against them
  yet.
- **Esc is noticed from Claude Code transcripts** only; Gemini and Codex
  sessions stay *working* after an interrupt until their next event.
- **The worktree view lists repositories agents ran in** since `agentd watch`
  started (Noctalia's last start or plugin reload).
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
