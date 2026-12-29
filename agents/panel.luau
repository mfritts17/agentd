--!nonstrict
-- Panel: every session, in `agentd watch` order, those of one repository (its
-- worktrees too) or folder together under its name. Up / Down (or k / j) select a card
-- and Enter jumps to its agent, as does clicking it. Actions: Allow / Deny (a
-- permission prompt waiting on Noctalia; also the a / d keys), Interrupt, End
-- (click twice to confirm), and a reply box for idle agents.

local shared = require("./shared.luau")

local snapshot = noctalia.state.get("agents.state")
local selected = nil -- session id the keyboard is on
local order = {} -- session ids as shown, top to bottom
local confirmStop = nil -- session id armed for "End"
local replies = {} -- session id -> reply draft
local isOpen = false
local askedAt = {} -- session id -> { pid, ms } of its waiting request, when first seen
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

local function noteRequests()
  local seen = {}
  for _, s in ipairs(shared.askingSessions(snapshot and snapshot.sessions)) do
    local known = askedAt[s.id]
    seen[s.id] = known and known.pid == s.asking_pid and known or { pid = s.asking_pid, ms = noctalia.nowMs() }
  end
  askedAt = seen
end

local function decideSelected(answer)
  local asked = askedAt[selected or ""]
  if asked ~= nil and noctalia.nowMs() - asked.ms >= shared.UNSEEN_MS then
    shared.decide(selected, answer, showError)
  end
end

local function actions(s)
  local buttons = {}
  if shared.asking(s) then
    table.insert(buttons, ui.button({
      text = noctalia.tr("deny"),
      tooltip = "d",
      glyph = "x",
      variant = "ghost",
      controlSize = "sm",
      onClick = function()
        shared.decide(s.id, "deny", showError)
      end,
    }))
    table.insert(buttons, ui.button({
      text = noctalia.tr("allow"),
      tooltip = "a",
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
      text = noctalia.tr("panel.interrupt"),
      glyph = "player-stop",
      variant = "ghost",
      controlSize = "sm",
      tooltip = noctalia.tr("panel.interrupt_hint", { terminal = s.mux.kind }),
      onClick = function()
        shared.run("interrupt", s.id, showError)
      end,
    }))
  end
  local armed = confirmStop == s.id
  table.insert(buttons, ui.button({
    text = armed and noctalia.tr("panel.end_confirm") or nil,
    glyph = "x",
    variant = armed and "destructive" or "ghost",
    controlSize = "sm",
    tooltip = noctalia.tr("panel.end"),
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
    placeholder = noctalia.tr("panel.reply", { agent = shared.fullName(s) }),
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
  local title, project = shared.title(s)
  table.insert(order, s.id)
  local lines = {
    ui.row({ gap = 8, align = "center" }, {
      ui.box({ width = 9, height = 9, radius = 5, fill = info.color }),
      ui.label({ text = title, fontWeight = "semibold", maxLines = 1 }),
      ui.label({ text = project or "", color = "on_surface_variant", fontSize = 11, flexGrow = 1, maxLines = 1 }),
      s.status ~= "working" and ui.label({ text = shared.label(s.status), color = info.color, fontSize = 11 }) or ui.spacer({}),
      ui.label({ text = shared.when(s, now), color = "on_surface_variant", fontSize = 11 }),
    }),
  }
  if shared.asking(s) then
    table.insert(lines, ui.label({ text = shared.request(s), fontFamily = "monospace", fontSize = 12 }))
  elseif s.detail ~= nil and s.detail ~= "" then
    table.insert(lines, ui.label({ text = s.detail, color = info.color, fontSize = 12, maxLines = 2 }))
  end
  if s.prompt ~= nil and s.prompt ~= "" then
    table.insert(lines, ui.label({ text = "› " .. s.prompt, color = "on_surface_variant", fontSize = 11, maxLines = 1 }))
  end
  local facts = shared.facts(s, now)
  if facts ~= "" then
    table.insert(lines, ui.label({ text = facts, color = "on_surface_variant", fontSize = 10, maxLines = 1 }))
  end
  if type(s.mux) == "table" and s.status == "idle" then
    table.insert(lines, replyBox(s))
  end
  return ui.row({
    key = s.id,
    gap = 8,
    align = "center",
    padding = 10,
    radius = 10,
    fill = isSelected and "primary/0.1" or s.status == "blocked" and "error/0.12" or nil,
    border = isSelected and "primary" or nil,
    borderWidth = isSelected and 1 or nil,
    onClick = function()
      focus(s.id)
    end,
    tooltip = s.window_id == nil and noctalia.tr("panel.no_window") or nil,
  }, { ui.column({ gap = 4, flexGrow = 1 }, lines), actions(s) })
end

-- Sessions by repository, or folder outside git, in the order each first appears.
local function groups(sessions)
  local list, byFolder = {}, {}
  for _, s in ipairs(sessions) do
    local folder = s.repo ~= nil and s.repo ~= "" and s.repo or s.cwd or ""
    if folder == "" then
      folder = s.id
    end
    if byFolder[folder] == nil then
      byFolder[folder] = { folder = folder, sessions = {} }
      table.insert(list, byFolder[folder])
    end
    table.insert(byFolder[folder].sessions, s)
  end
  return list
end

local function groupView(group, now)
  local cards = {}
  for _, s in ipairs(group.sessions) do
    table.insert(cards, card(s, now))
  end
  if #cards == 1 then
    return cards[1]
  end
  return ui.column({ key = group.folder, gap = 4 }, {
    ui.row({ gap = 6, align = "center", paddingH = 10 }, {
      ui.glyph({ name = "folder", size = 14, color = "primary" }),
      ui.label({ text = group.folder:match("[^/]+$") or group.folder, fontWeight = "bold", fontSize = 12, maxLines = 1 }),
    }),
    ui.row({ gap = 6, paddingH = 10, align = "stretch" }, {
      ui.box({ width = 2, fill = "outline_variant" }),
      ui.column({ gap = 4, flexGrow = 1 }, cards),
    }),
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
    table.insert(body, ui.label({ text = snap.error or noctalia.tr("error.unavailable"), color = "error" }))
  else
    order = {}
    if #sessions == 0 then
      table.insert(body, ui.label({ text = noctalia.tr("empty"), color = "on_surface_variant" }))
    end
    for _, group in ipairs(groups(sessions)) do
      table.insert(body, groupView(group, now))
    end
  end

  local summary = {}
  for _, status in ipairs({ "blocked", "working", "idle" }) do
    local n = counts[status] or 0
    if n > 0 then
      table.insert(summary, ui.label({
        text = noctalia.tr("summary." .. status, { count = n }),
        color = status == "blocked" and "error" or "on_surface_variant",
        fontSize = 11,
      }))
    end
  end

  panel.render(ui.column({ gap = 10, padding = 14, flexGrow = 1 }, {
    ui.row({ gap = 8, align = "center" }, {
      ui.glyph({ name = "robot", size = 18, color = "primary" }),
      ui.label({ text = noctalia.tr("title"), fontWeight = "bold", fontSize = 15 }),
      ui.spacer({ flexGrow = 1 }),
      ui.row({ gap = 12 }, summary),
    }),
    ui.separator({}),
    ui.scroll({ gap = 4, flexGrow = 1, revealKey = selected }, body),
  }))
end

noctalia.state.watch("agents.state", function(value)
  snapshot = value
  noteRequests()
  render()
end)

-- the allow / deny keybinds, which the service hands over while we are open
noctalia.state.watch("agents.panelAnswer", function(value)
  if isOpen and value ~= nil then
    decideSelected(value.decision)
  end
end)

-- second ticks keep the "working 3m" timers live while the panel is open
function update()
  render()
end

-- a focused reply box gets letters itself, but not Up, Down or Return
function onKey(chord, pressed)
  if not pressed then
    return
  end
  if chord == "a" or chord == "d" then
    decideSelected(chord == "a" and "allow" or "deny")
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
  isOpen = true
  noctalia.state.set("agents.panelOpen", true)
  snapshot = noctalia.state.get("agents.state")
  confirmStop = nil
  askedAt = {}
  noteRequests()
  local urgent = snapshot and snapshot.sessions and snapshot.sessions[1]
  selected = urgent and urgent.id
  typing = nil
  errorText = nil
  panel.setWantsSecondTicks(true)
  render()
end

function onClose()
  isOpen = false
  noctalia.state.set("agents.panelOpen", false)
  panel.setWantsSecondTicks(false)
end

render()
