--!nonstrict
-- Status vocabulary shared by the bar widget and the panel.

local M = {}

M.ORDER = { "blocked", "done", "working", "idle" }

M.STATUS = {
  blocked = { label = "Needs you", color = "error", glyph = "bell-ringing" },
  done = { label = "Done", color = "tertiary", glyph = "circle-check" },
  working = { label = "Working", color = "primary", glyph = "loader-2" },
  idle = { label = "Idle", color = "on_surface_variant", glyph = "player-pause" },
}

-- The agentd command: the plugin setting, falling back to a cargo-installed
-- ~/.local/bin/agentd before the nix build puts it on noctalia's PATH.
function M.command()
  local cmd = noctalia.getConfig("agentd_command")
  if type(cmd) ~= "string" or noctalia.string.trim(cmd) == "" then
    cmd = "agentd"
  end
  cmd = noctalia.string.trim(cmd)
  if cmd == "agentd" and not noctalia.commandExists("agentd") and noctalia.fileExists("~/.local/bin/agentd") then
    cmd = "~/.local/bin/agentd"
  end
  return noctalia.expandPath(cmd)
end

-- Jump to a session's niri window. Fire-and-forget (no callback) runs detached,
-- so it survives the panel closing right after the click.
function M.focus(id)
  if type(id) == "string" and id:match("^[%w_%-]+$") then
    noctalia.runAsync({ M.command(), "focus", id })
  end
end

function M.info(status)
  return M.STATUS[status] or M.STATUS.idle
end

function M.name(s)
  if type(s.project) == "string" and s.project ~= "" then
    return s.project
  end
  return "agent"
end

function M.ago(updated, now)
  local secs = math.max(0, (tonumber(now) or os.time()) - (tonumber(updated) or 0))
  if secs < 60 then
    return "now"
  elseif secs < 3600 then
    return tostring(math.floor(secs / 60)) .. "m"
  elseif secs < 86400 then
    return tostring(math.floor(secs / 3600)) .. "h"
  end
  return tostring(math.floor(secs / 86400)) .. "d"
end

return M
