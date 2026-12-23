--!nonstrict
-- Panel: sessions grouped by status (Needs you / Done / Working / Idle).
-- Clicking a card focuses that agent's niri window and closes the panel.

local shared = require("./shared.luau")

local snapshot = noctalia.state.get("agents.state")

local function focus(id)
  shared.focus(id)
  panel.close()
end

local function card(s, now)
  local info = shared.info(s.status)
  local lines = {
    ui.row({ gap = 8, align = "center" }, {
      ui.box({ width = 9, height = 9, radius = 5, fill = info.color }),
      ui.label({ text = shared.name(s), fontWeight = "semibold", flexGrow = 1, maxLines = 1 }),
      ui.label({ text = shared.ago(s.updated, now), color = "on_surface_variant", fontSize = 11 }),
    }),
  }
  if s.detail ~= nil and s.detail ~= "" then
    table.insert(lines, ui.label({ text = s.detail, color = info.color, fontSize = 12, maxLines = 2 }))
  end
  if s.prompt ~= nil and s.prompt ~= "" then
    table.insert(lines, ui.label({ text = "› " .. s.prompt, color = "on_surface_variant", fontSize = 11, maxLines = 1 }))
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

local function render()
  local snap = snapshot or { sessions = {}, counts = {} }
  local sessions = snap.sessions or {}
  local counts = snap.counts or {}
  local now = snap.now or os.time()

  local body = {}
  if snap.available == false then
    table.insert(body, ui.label({ text = snap.error or "agentd unavailable", color = "error" }))
  elseif #sessions == 0 then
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

  local summary = string.format(
    "%d needs you · %d done · %d working",
    counts.blocked or 0,
    counts.done or 0,
    counts.working or 0
  )

  panel.render(ui.column({ gap = 10, padding = 14 }, {
    ui.row({ gap = 8, align = "center" }, {
      ui.glyph({ name = "robot", size = 18, color = "primary" }),
      ui.label({ text = "Agents", fontWeight = "bold", fontSize = 15, flexGrow = 1 }),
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

function onOpen(_context)
  snapshot = noctalia.state.get("agents.state")
  render()
end

render()
