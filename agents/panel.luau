--!nonstrict
-- Panel with two views. Agents: sessions grouped by status (Needs you / Done /
-- Working / Idle); click a card to jump to the agent. Hover actions: Allow (a
-- permission prompt), Interrupt, End (click twice to confirm), and a reply box
-- for agents waiting on you. Worktrees: every worktree of the repositories
-- agents run in, with the agents in each; click one to jump there.

local shared = require("./shared.luau")

local snapshot = noctalia.state.get("agents.state")
local view = "agents"
local confirmStop = nil -- session id armed for "End"
local confirmRemove = nil -- worktree path armed for "Remove"
local replies = {} -- session id -> reply draft
local branches = {} -- repo root -> new worktree branch draft
local errorText = nil

local render

local function showError(message)
  errorText = message
  render()
end

local function focus(id)
  shared.focus(id)
  panel.close()
end

local function actions(s)
  local buttons = {}
  if shared.canAllow(s) then
    table.insert(buttons, ui.button({
      text = "Allow",
      glyph = "check",
      variant = "default",
      controlSize = "sm",
      tooltip = "Answer the permission prompt with Yes",
      onClick = function()
        shared.allow(s.id, showError)
      end,
    }))
  end
  if type(s.mux) == "table" and s.mux.kind then
    table.insert(buttons, ui.button({
      text = "Interrupt",
      glyph = "player-stop",
      variant = "ghost",
      controlSize = "sm",
      tooltip = "Send Esc to the agent's " .. s.mux.kind .. " " .. (s.mux.kind == "tmux" and "pane" or "tab"),
      onClick = function()
        shared.run("interrupt", s.id, showError)
      end,
    }))
  end
  local armed = confirmStop == s.id
  table.insert(buttons, ui.button({
    text = armed and "Click to end" or "End",
    glyph = "x",
    variant = armed and "destructive" or "ghost",
    controlSize = "sm",
    tooltip = "End this session (SIGTERM)",
    onClick = function()
      if confirmStop == s.id then
        confirmStop = nil
        shared.run("stop", s.id, showError)
      else
        confirmStop = s.id
      end
      render()
    end,
  }))
  return ui.row({ gap = 4, justify = "end" }, buttons)
end

local function replyBox(s)
  return ui.input({
    key = "reply-" .. s.id,
    value = replies[s.id] or "",
    placeholder = "Reply to " .. shared.name(s) .. "…",
    controlSize = "sm",
    onChange = function(text)
      replies[s.id] = text
    end,
    onSubmit = function(text)
      if noctalia.string.trim(text) ~= "" then
        replies[s.id] = nil
        shared.run("send", s.id, showError, text)
        render()
      end
    end,
  })
end

local function card(s, now)
  local info = shared.info(s.status)
  local lines = {
    ui.row({ gap = 8, align = "center" }, {
      ui.box({ width = 9, height = 9, radius = 5, fill = info.color }),
      ui.label({ text = shared.name(s), fontWeight = "semibold", flexGrow = 1, maxLines = 1 }),
      ui.label({ text = shared.when(s, now), color = "on_surface_variant", fontSize = 11 }),
    }),
  }
  if s.detail ~= nil and s.detail ~= "" then
    table.insert(lines, ui.label({ text = s.detail, color = info.color, fontSize = 12, maxLines = 2 }))
  end
  if s.prompt ~= nil and s.prompt ~= "" then
    table.insert(lines, ui.label({ text = "› " .. s.prompt, color = "on_surface_variant", fontSize = 11, maxLines = 1 }))
  end
  table.insert(lines, ui.row({ gap = 6, align = "center" }, {
    ui.label({ text = shared.facts(s, now), color = "on_surface_variant", fontSize = 10, flexGrow = 1, maxLines = 1 }),
    actions(s),
  }))
  if type(s.mux) == "table" and (s.status == "done" or s.status == "idle") then
    table.insert(lines, replyBox(s))
  end
  return ui.column({
    key = s.id,
    gap = 4,
    padding = 10,
    radius = 10,
    fill = s.status == "blocked" and "error/0.12" or "surface_container",
    border = s.focused and "primary/0.6" or nil,
    borderWidth = s.focused and 1 or nil,
    onClick = function()
      focus(s.id)
    end,
    tooltip = s.window_id == nil and "No niri window found for this session" or nil,
  }, lines)
end

local function agentsView(body, sessions, now)
  if #sessions == 0 then
    table.insert(body, ui.label({ text = "No agents running", color = "on_surface_variant" }))
  end
  for _, status in ipairs(shared.ORDER) do
    local group = {}
    for _, s in ipairs(sessions) do
      if s.status == status then
        table.insert(group, card(s, now))
      end
    end
    if #group > 0 then
      local info = shared.STATUS[status]
      table.insert(body, ui.row({ gap = 6, align = "center", key = "h-" .. status }, {
        ui.glyph({ name = info.glyph, size = 14, color = info.color }),
        ui.label({ text = info.label .. "  " .. tostring(#group), color = info.color, fontWeight = "bold", fontSize = 12 }),
      }))
      for _, c in ipairs(group) do
        table.insert(body, c)
      end
    end
  end
end

local function worktreeRow(wt, main, sessions)
  local dots = {}
  for _, s in ipairs(sessions) do
    if s.worktree == wt.path then
      table.insert(dots, ui.box({
        key = s.id,
        width = 9,
        height = 9,
        radius = 5,
        fill = shared.info(s.status).color,
        tooltip = shared.info(s.status).label .. (s.detail ~= "" and (" · " .. s.detail) or ""),
      }))
    end
  end
  local children = {
    ui.glyph({ name = main and "home" or "git-branch", size = 14, color = "primary" }),
    ui.label({ text = wt.branch, fontWeight = "semibold", maxLines = 1 }),
    ui.label({ text = shared.tilde(wt.path), color = "on_surface_variant", fontSize = 11, flexGrow = 1, maxLines = 1 }),
    ui.row({ gap = 3, align = "center" }, dots),
  }
  if not main then
    local armed = confirmRemove == wt.path
    table.insert(children, ui.button({
      text = armed and "Click to remove" or "Remove",
      glyph = "trash",
      variant = armed and "destructive" or "ghost",
      controlSize = "sm",
      tooltip = "git worktree remove (refused with uncommitted changes or a running agent)",
      onClick = function()
        if confirmRemove == wt.path then
          confirmRemove = nil
          shared.worktree({ "remove", wt.path }, showError)
        else
          confirmRemove = wt.path
        end
        render()
      end,
    }))
  end
  return ui.row({
    key = wt.path,
    gap = 8,
    align = "center",
    padding = 8,
    radius = 8,
    fill = #dots > 0 and "surface_container" or nil,
    tooltip = #dots > 0 and "Jump to its agent" or "Open a terminal here",
    onClick = function()
      shared.openWorktree(wt.path, sessions)
      panel.close()
    end,
  }, children)
end

local function newWorktree(repo)
  return ui.input({
    key = "new-" .. repo.root,
    value = branches[repo.root] or "",
    placeholder = "New worktree: branch name, Enter to create",
    controlSize = "sm",
    onChange = function(text)
      branches[repo.root] = text
    end,
    onSubmit = function(text)
      local branch = noctalia.string.trim(text)
      if branch == "" then
        return
      end
      branches[repo.root] = nil
      shared.worktree({ "add", repo.root, branch }, showError, function(path)
        shared.openWorktree(path, {})
      end)
      render()
    end,
  })
end

local function worktreesView(body, repos, sessions)
  if #repos == 0 then
    table.insert(body, ui.label({
      text = "No repositories yet: the worktrees of repositories your agents run in show up here.",
      color = "on_surface_variant",
    }))
  end
  for _, repo in ipairs(repos) do
    table.insert(body, ui.row({ gap = 6, align = "center", key = "repo-" .. repo.root }, {
      ui.glyph({ name = "folder", size = 14, color = "primary" }),
      ui.label({ text = repo.name, fontWeight = "bold", fontSize = 13 }),
      ui.label({ text = tostring(#repo.worktrees), color = "on_surface_variant", fontSize = 11 }),
    }))
    for i, wt in ipairs(repo.worktrees) do
      table.insert(body, worktreeRow(wt, i == 1, sessions))
    end
    table.insert(body, newWorktree(repo))
  end
end

local function tab(name, label, glyph)
  return ui.button({
    text = label,
    glyph = glyph,
    variant = view == name and "default" or "ghost",
    controlSize = "sm",
    onClick = function()
      view = name
      errorText = nil
      render()
    end,
  })
end

render = function()
  local snap = snapshot or { sessions = {}, counts = {} }
  local sessions = snap.sessions or {}
  local counts = snap.counts or {}
  local now = os.time()

  local body = {}
  if errorText ~= nil then
    table.insert(body, ui.label({ key = "err", text = errorText, color = "error", fontSize = 12 }))
  end
  if snap.available == false then
    table.insert(body, ui.label({ text = snap.error or "agentd unavailable", color = "error" }))
  elseif view == "worktrees" then
    worktreesView(body, snap.repos or {}, sessions)
  else
    agentsView(body, sessions, now)
  end

  local summary = string.format(
    "%d needs you · %d done · %d working",
    counts.blocked or 0,
    counts.done or 0,
    counts.working or 0
  )

  panel.render(ui.column({ gap = 10, padding = 14 }, {
    ui.row({ gap = 8, align = "center" }, {
      ui.glyph({ name = "robot", size = 18, color = "primary" }),
      ui.label({ text = "Agents", fontWeight = "bold", fontSize = 15 }),
      tab("agents", "Sessions", "list"),
      tab("worktrees", "Worktrees", "git-branch"),
      ui.spacer({ flexGrow = 1 }),
      ui.label({ text = summary, color = "on_surface_variant", fontSize = 11 }),
    }),
    ui.separator({}),
    ui.scroll({ gap = 8, flexGrow = 1 }, body),
  }))
end

noctalia.state.watch("agents.state", function(value)
  snapshot = value
  render()
end)

-- second ticks keep the "working 3m" timers live while the panel is open
function update()
  render()
end

-- context "worktrees" (`noctalia msg panel-toggle marcf/agents:panel worktrees`)
-- opens straight on the worktree view
function onOpen(context)
  snapshot = noctalia.state.get("agents.state")
  view = context == "worktrees" and "worktrees" or "agents"
  confirmStop = nil
  confirmRemove = nil
  errorText = nil
  panel.setWantsSecondTicks(true)
  render()
end

function onClose()
  panel.setWantsSecondTicks(false)
end

render()
