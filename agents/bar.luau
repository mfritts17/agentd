--!nonstrict
-- Bar widget: robot glyph tinted by the most urgent status, one dot per session,
-- and a count of sessions that want attention (needs you + done).

local shared = require("./shared.luau")

local MAX_DOTS = 8

local snapshot = noctalia.state.get("agents.state")

local function render()
  local snap = snapshot or { sessions = {}, counts = {}, total = 0 }
  local sessions = snap.sessions or {}
  local counts = snap.counts or {}

  if #sessions == 0 and noctalia.getConfig("hide_when_empty") == true then
    barWidget.setVisible(false)
    return
  end
  barWidget.setVisible(true)

  local top = sessions[1] and shared.info(sessions[1].status) or nil
  local glyphColor = top and top.color or "on_surface_variant"
  if snap.available == false then
    glyphColor = "on_surface_variant/0.5"
  end

  local vertical = barWidget.isVertical()
  local children = {
    ui.glyph({ name = (counts.blocked or 0) > 0 and "bell-ringing" or "robot", size = 15, color = glyphColor }),
  }

  local dots = {}
  for i, s in ipairs(sessions) do
    if i > MAX_DOTS then
      break
    end
    -- each dot is its own click target: jump straight to that agent
    local id = s.id
    table.insert(dots, ui.box({
      key = id,
      width = 9,
      height = 9,
      radius = 5,
      fill = shared.info(s.status).color,
      tooltip = shared.name(s) .. " · " .. shared.info(s.status).label,
      onClick = function()
        shared.focus(id)
      end,
    }))
  end
  if #dots > 0 then
    table.insert(children, (vertical and ui.column or ui.row)({ gap = 3, align = "center" }, dots))
  end

  local attention = (counts.blocked or 0) + (counts.done or 0)
  if attention > 0 then
    table.insert(children, ui.label({ text = tostring(attention), color = glyphColor, fontWeight = "bold" }))
  end

  barWidget.render((vertical and ui.column or ui.row)({ gap = 5, align = "center" }, children))

  -- tooltip: one row per session
  if snap.available == false then
    barWidget.setTooltip(snap.error or "agentd unavailable")
  elseif #sessions == 0 then
    barWidget.setTooltip("No agents running")
  else
    local rows = {}
    for _, s in ipairs(sessions) do
      local value = shared.info(s.status).label .. " · " .. shared.when(s)
      if s.detail ~= nil and s.detail ~= "" then
        value = value .. " · " .. s.detail
      end
      table.insert(rows, { key = shared.name(s), value = value })
    end
    barWidget.setTooltip(rows)
  end
end

noctalia.state.watch("agents.state", function(value)
  snapshot = value
  render()
end)

function onClick()
  noctalia.togglePanel("marcf/agents:panel")
end

function update()
  render()
end

render()
