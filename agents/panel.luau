--!nonstrict
-- Panel: every session, most urgent first; the ones in a repository's linked
-- worktrees show as a tree, repository > branch > agents. Up / Down (or k / j)
-- select a card and Enter jumps to its agent, as does clicking it. Actions:
-- Allow / Deny (a permission prompt waiting on Noctalia), Interrupt, End (click
-- twice to confirm), and a reply box for agents waiting on you.

local shared = require("./shared.luau")

local snapshot = noctalia.state.get("agents.state")
local selected = nil -- session id the keyboard is on
local order = {} -- session ids as shown, top to bottom
local confirmStop = nil -- session id armed for "End"
local replies = {} -- session id -> reply draft
local typing = nil -- session id whose reply Enter sends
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
  if shared.asking(s) then
    table.insert(buttons, ui.button({
      text = "Deny",
      glyph = "x",
      variant = "ghost",
      controlSize = "sm",
      onClick = function()
        shared.decide(s.id, "deny", showError)
      end,
    }))
    table.insert(buttons, ui.button({
      text = "Allow",
      glyph = "check",
      variant = "default",
      controlSize = "sm",
      onClick = function()
        shared.decide(s.id, "allow", showError)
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

local function sendReply(id)
  local text = noctalia.string.trim(replies[id] or "")
  typing = nil
  if text ~= "" then
    replies[id] = nil
    shared.run("send", id, showError, text)
    render()
  end
end

local function replyBox(s)
  return ui.input({
    key = "reply-" .. s.id,
    value = replies[s.id] or "",
    placeholder = "Reply to " .. shared.name(s) .. "…",
    controlSize = "sm",
    onChange = function(text)
      replies[s.id] = text
      typing = text ~= "" and s.id or nil
    end,
    onSubmit = function(text)
      replies[s.id] = text
      sendReply(s.id)
    end,
  })
end

local function card(s, now)
  local info = shared.info(s.status)
  local isSelected = selected == s.id
  table.insert(order, s.id)
  local lines = {
    ui.row({ gap = 8, align = "center" }, {
      ui.box({ width = 9, height = 9, radius = 5, fill = info.color }),
      ui.label({ text = shared.name(s), fontWeight = "semibold", flexGrow = 1, maxLines = 1 }),
      s.status ~= "working" and ui.label({ text = info.label, color = info.color, fontSize = 11 }) or ui.spacer({}),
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
    border = isSelected and "primary" or s.focused and "primary/0.6" or nil,
    borderWidth = isSelected and 2 or s.focused and 1 or nil,
    onClick = function()
      focus(s.id)
    end,
    tooltip = s.window_id == nil and "No niri window found for this session" or nil,
  }, lines)
end

-- Children of a tree node, indented behind a guide line.
local function branch(key, children)
  return ui.row({ key = key, gap = 12, paddingH = 6, align = "stretch" }, {
    ui.box({ width = 2, fill = "outline/0.5" }),
    ui.column({ gap = 8, flexGrow = 1 }, children),
  })
end

local function heading(key, glyph, text, path)
  return ui.row({ key = key, gap = 6, align = "center" }, {
    ui.glyph({ name = glyph, size = 14, color = "primary" }),
    ui.label({ text = text, fontWeight = "bold", fontSize = 13, maxLines = 1 }),
    ui.label({ text = shared.tilde(path), color = "on_surface_variant", fontSize = 11, flexGrow = 1, maxLines = 1 }),
  })
end

-- Repository > branch > cards, for the worktrees that have sessions.
local function tree(repo, byWorktree, now)
  local worktrees = {}
  for i, wt in ipairs(repo.worktrees) do
    if byWorktree[wt.path] ~= nil then
      local cards = {}
      for _, s in ipairs(byWorktree[wt.path]) do
        table.insert(cards, card(s, now))
      end
      table.insert(worktrees, heading("wt-" .. wt.path, i == 1 and "home" or "git-branch", wt.branch, wt.path))
      table.insert(worktrees, branch("in-" .. wt.path, cards))
    end
  end
  return ui.column({ key = "repo-" .. repo.root, gap = 8 }, {
    heading("name-" .. repo.root, "folder", repo.name, repo.root),
    branch("trees-" .. repo.root, worktrees),
  })
end

local function sessionsView(body, sessions, repos, now)
  if #sessions == 0 then
    table.insert(body, ui.label({ text = "No agents running", color = "on_surface_variant" }))
  end
  local byWorktree = {}
  for _, s in ipairs(sessions) do
    local path = s.worktree or ""
    byWorktree[path] = byWorktree[path] or {}
    table.insert(byWorktree[path], s)
  end
  local repoOf = {} -- worktree path -> its repository, when a linked worktree has sessions
  for _, repo in ipairs(repos) do
    local linked = false
    for i, wt in ipairs(repo.worktrees) do
      linked = linked or (i > 1 and byWorktree[wt.path] ~= nil)
    end
    if linked then
      for _, wt in ipairs(repo.worktrees) do
        repoOf[wt.path] = repo
      end
    end
  end
  local shown = {}
  for _, s in ipairs(sessions) do
    local repo = repoOf[s.worktree or ""]
    if repo == nil then
      table.insert(body, card(s, now))
    elseif not shown[repo.root] then
      shown[repo.root] = true
      table.insert(body, tree(repo, byWorktree, now))
    end
  end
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
  else
    order = {}
    sessionsView(body, sessions, snap.repos or {}, now)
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
      ui.spacer({ flexGrow = 1 }),
      ui.label({ text = summary, color = "on_surface_variant", fontSize = 11 }),
    }),
    ui.separator({}),
    ui.scroll({ gap = 8, flexGrow = 1, revealKey = selected }, body),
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

-- a focused reply box gets j and k itself, but not Up, Down or Return
function onKey(chord, pressed)
  if not pressed then
    return
  end
  if chord == "Return" then
    if typing ~= nil then
      sendReply(typing)
    elseif selected ~= nil then
      focus(selected)
    end
    return
  end
  typing = nil
  local at = table.find(order, selected)
  if at == nil then
    selected = order[1]
  else
    selected = order[math.clamp(at + ((chord == "Down" or chord == "j") and 1 or -1), 1, #order)]
  end
  render()
end

function onOpen()
  snapshot = noctalia.state.get("agents.state")
  confirmStop = nil
  local urgent = snapshot and snapshot.sessions and snapshot.sessions[1]
  selected = urgent and urgent.id
  typing = nil
  errorText = nil
  panel.setWantsSecondTicks(true)
  render()
end

function onClose()
  panel.setWantsSecondTicks(false)
end

render()
