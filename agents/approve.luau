--!nonstrict
-- Approve dialog (layer): like a polkit agent, it shows a permission prompt an
-- agent is waiting on while its window isn't focused - which agent, which tool,
-- the full request - and answers it with Allow or Deny, or Go to agent jumps to
-- it, which hands the prompt back to its terminal. Several waiting prompts come one
-- at a time, longest waiting first. The service shows and hides this layer.

local shared = require("./shared.luau")

local snapshot = noctalia.state.get("agents.state")
local copiedPid = nil -- asking_pid of the request last copied
local render

-- "Permission: Bash: rm -rf target" -> "Bash"
local function toolName(s)
  return (s.detail or ""):match("^Permission: ([^:]+)") or "a tool"
end

render = function()
  local waiting = shared.askingSessions(snapshot and snapshot.sessions)
  local s = waiting[1]
  if s == nil then
    layer.render(ui.column({}, {}))
    return
  end
  local agent = (s.agent or "agent"):gsub("^%l", string.upper)
  local place = { shared.name(s) }
  if s.branch ~= nil and s.branch ~= "" then
    table.insert(place, s.branch)
  end
  if #waiting > 1 then
    table.insert(place, "1 of " .. tostring(#waiting))
  end

  -- the layer is sized before text wraps, so labels that can wrap need maxWidth
  layer.render(ui.column({
    width = 560,
    gap = 14,
    padding = 20,
    radius = 16,
    fill = "surface",
    border = "primary/0.5",
    borderWidth = 1,
  }, {
    ui.row({ gap = 10, align = "center" }, {
      ui.glyph({ name = "shield-lock", size = 22, color = "primary" }),
      ui.column({ gap = 2, flexGrow = 1 }, {
        ui.label({ text = agent .. " wants to use " .. toolName(s), fontWeight = "bold", fontSize = 15, maxLines = 1 }),
        ui.label({ text = table.concat(place, " · "), color = "on_surface_variant", fontSize = 11, maxLines = 1 }),
      }),
    }),
    ui.column({ padding = 12, radius = 10, fill = "surface_container" }, {
      ui.label({ text = s.request ~= "" and s.request or s.detail, maxWidth = 496, fontFamily = "monospace", fontSize = 12, maxLines = 14 }),
    }),
    s.prompt ~= nil and s.prompt ~= "" and ui.label({
      text = "› " .. s.prompt,
      maxWidth = 520,
      color = "on_surface_variant",
      fontSize = 11,
      maxLines = 2,
    }) or ui.spacer({ height = 0 }),
    ui.row({ gap = 8, align = "center" }, {
      ui.button({
        text = "Go to agent",
        glyph = "external-link",
        variant = "ghost",
        tooltip = "Jump to the agent and answer in its terminal",
        onClick = function()
          shared.focus(s.id)
        end,
      }),
      ui.button({
        text = copiedPid == s.asking_pid and "Copied" or "Copy",
        glyph = "copy",
        variant = "ghost",
        tooltip = "Copy the request; it stays open",
        onClick = function()
          if noctalia.copyToClipboard(s.request ~= "" and s.request or s.detail, "text/plain") then
            copiedPid = s.asking_pid
            render()
          end
        end,
      }),
      ui.spacer({ flexGrow = 1 }),
      ui.button({
        text = "Deny",
        glyph = "x",
        variant = "outline",
        onClick = function()
          shared.decide(s.id, "deny")
        end,
      }),
      ui.button({
        text = "Allow",
        glyph = "check",
        variant = "primary",
        onClick = function()
          shared.decide(s.id, "allow")
        end,
      }),
    }),
  }))
end

noctalia.state.watch("agents.state", function(value)
  snapshot = value
  render()
end)

render()
