--!nonstrict
-- Shared by every entry: status vocabulary, formatting, and the agentd actions.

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

function M.shellQuote(s)
  return "'" .. s:gsub("'", "'\\''") .. "'"
end

local function validId(id)
  return type(id) == "string" and id:match("^[%w_%-]+$") ~= nil
end

-- Run `agentd <args...>`. Without onError it is fire-and-forget (detached), so
-- it survives the panel closing right after the click; onDone gets stdout.
local function call(args, onError, onDone)
  local argv = { M.command() }
  table.move(args, 1, #args, 2, argv)
  if onError == nil then
    noctalia.runAsync(argv)
    return
  end
  noctalia.runAsync(argv, function(result)
    if result == nil or result.exitCode ~= 0 then
      local why = result and noctalia.string.trim(result.stderr or "") or ""
      why = why:gsub("^agentd: ", "")
      onError(why ~= "" and why or ("agentd " .. args[1] .. " failed"))
    elseif onDone ~= nil then
      onDone(noctalia.string.trim(result.stdout or ""))
    end
  end, 15000)
end

-- `agentd <action> <id> [text]`: focus, interrupt, send or stop a session.
function M.run(action, id, onError, text)
  if validId(id) then
    call({ action, id, text }, onError)
  end
end

-- `agentd worktree add <dir> <branch>` (onDone gets the new path) or
-- `agentd worktree remove <path>`.
function M.worktree(args, onError, onDone)
  call({ "worktree", table.unpack(args) }, onError, onDone)
end

function M.focus(id)
  M.run("focus", id)
end

-- Claude's permission prompt defaults to Yes, so Enter alone accepts it; only
-- a session agentd can type into can be answered.
function M.canAllow(s)
  return s.status == "blocked" and s.agent == "claude" and type(s.mux) == "table"
end

function M.allow(id, onError)
  M.run("send", id, onError)
end

-- Jump to a worktree: its most urgent agent (sessions come in that order), or
-- a new terminal there when no agent runs in it.
function M.openWorktree(path, sessions)
  for _, s in ipairs(sessions or {}) do
    if s.worktree == path then
      M.focus(s.id)
      return
    end
  end
  noctalia.runInTerminal("cd " .. M.shellQuote(path) .. ' && exec "${SHELL:-sh}"')
end

-- "/home/me/src/app" -> "~/src/app"
function M.tilde(path)
  local home = noctalia.getenv("HOME")
  if home ~= nil and home ~= "" and path:sub(1, #home) == home then
    return "~" .. path:sub(#home + 1)
  end
  return path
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

function M.duration(secs)
  secs = math.max(0, math.floor(tonumber(secs) or 0))
  if secs < 60 then
    return tostring(secs) .. "s"
  elseif secs < 3600 then
    return tostring(math.floor(secs / 60)) .. "m"
  elseif secs < 86400 then
    return string.format("%dh%02dm", math.floor(secs / 3600), math.floor(secs % 3600 / 60))
  end
  return tostring(math.floor(secs / 86400)) .. "d"
end

function M.ago(updated, now)
  local secs = (tonumber(now) or os.time()) - (tonumber(updated) or 0)
  if secs < 60 then
    return "now"
  end
  return M.duration(secs)
end

-- "working 3m" while working, else time since the last change.
function M.when(s, now)
  now = now or os.time()
  if s.status == "working" and (tonumber(s.since) or 0) > 0 then
    return "working " .. M.duration(now - s.since)
  end
  return M.ago(s.updated, now)
end

-- Seconds spent in `status` ("working" or "blocked"), the current stretch included.
local function spent(s, status, total, now)
  total = tonumber(total) or 0
  if s.status == status and (tonumber(s.since) or 0) > 0 then
    total += now - s.since
  end
  return total
end

function M.tokens(n)
  n = tonumber(n) or 0
  if n >= 1000000 then
    return string.format("%.1fM", n / 1000000)
  elseif n >= 1000 then
    return tostring(math.floor(n / 1000 + 0.5)) .. "k"
  end
  return tostring(n)
end

-- "claude-opus-5-5" -> "opus 5.5"
function M.model(m)
  if type(m) ~= "string" or m == "" then
    return nil
  end
  local family, ver = m:match("^claude%-(%a+)%-([%d%-]+)")
  if family then
    return family .. " " .. (ver:gsub("%-", "."))
  end
  return m
end

-- One line of facts for a card or tooltip: agent (when not Claude), model,
-- context size, branch, where it runs, time worked and spent waiting on you.
function M.facts(s, now)
  now = now or os.time()
  local parts = {}
  if s.agent ~= nil and s.agent ~= "" and s.agent ~= "claude" then
    table.insert(parts, s.agent)
  end
  local model = M.model(s.model)
  if model then
    table.insert(parts, model)
  end
  if (tonumber(s.context_tokens) or 0) > 0 then
    table.insert(parts, M.tokens(s.context_tokens) .. " ctx")
  end
  if s.branch ~= nil and s.branch ~= "" then
    table.insert(parts, s.branch)
  end
  if type(s.mux) == "table" and s.mux.kind then
    table.insert(parts, s.mux.kind)
  end
  local worked, waited = spent(s, "working", s.worked, now), spent(s, "blocked", s.waited, now)
  if worked >= 60 then
    table.insert(parts, "worked " .. M.duration(worked))
  end
  if waited >= 60 then
    table.insert(parts, "waited " .. M.duration(waited))
  end
  return table.concat(parts, " · ")
end

return M
