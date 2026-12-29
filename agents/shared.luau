--!nonstrict
-- Shared by every entry: status vocabulary, formatting, and the agentd actions.

local M = {}

M.STATUS = {
  blocked = { color = "error" },
  working = { color = "primary" },
  idle = { color = "on_surface_variant" },
}

-- The agentd command: the plugin setting, else ~/.local/bin/agentd (the one
-- your shell, and so the agents' hooks, find first; often a symlink to a
-- checkout's target/release/agentd), else agentd on noctalia's PATH.
function M.command()
  local cmd = noctalia.getConfig("agentd_command")
  if type(cmd) ~= "string" or noctalia.string.trim(cmd) == "" then
    cmd = "agentd"
  end
  cmd = noctalia.string.trim(cmd)
  if cmd == "agentd" and noctalia.fileExists("~/.local/bin/agentd") then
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
-- it survives the panel closing right after the click.
local function call(args, onError)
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
      onError(why ~= "" and why or noctalia.tr("error.failed", { command = args[1] }))
    end
  end, 15000)
end

-- `agentd <action> <id> [text]`: focus, interrupt, send or stop a session.
function M.run(action, id, onError, text)
  if validId(id) then
    call({ action, id, text }, onError)
  end
end

function M.focus(id)
  M.run("focus", id)
end

-- A permission prompt whose hook is waiting for an answer from Noctalia.
function M.asking(s)
  return (tonumber(s.asking_pid) or 0) > 0
end

-- Sessions waiting on a permission answer, longest waiting first.
function M.askingSessions(sessions)
  local list = {}
  for _, s in ipairs(sessions or {}) do
    if M.asking(s) then
      table.insert(list, s)
    end
  end
  table.sort(list, function(a, b)
    return (tonumber(a.since) or 0) < (tonumber(b.since) or 0)
  end)
  return list
end

-- Keys ignore a request this long after it appears: a double press must not
-- answer the next one unseen.
M.UNSEEN_MS = 500

-- `agentd decide <id> allow|deny`
function M.decide(id, answer, onError)
  M.run("decide", id, onError, answer)
end

function M.info(status)
  return M.STATUS[status] or M.STATUS.idle
end

-- "Needs you"
function M.label(status)
  return noctalia.tr("status." .. (M.STATUS[status] and status or "idle"))
end

function M.name(s)
  if type(s.project) == "string" and s.project ~= "" then
    return s.project
  end
  return noctalia.tr("agent")
end

-- Its branch and project, or just the project outside git.
function M.title(s)
  if type(s.branch) == "string" and s.branch ~= "" then
    return s.branch, M.name(s)
  end
  return M.name(s), nil
end

-- "main · app"
function M.fullName(s)
  local title, project = M.title(s)
  return project and title .. " · " .. project or title
end

-- What a permission prompt asks to run, in full.
function M.request(s)
  return s.request ~= nil and s.request ~= "" and s.request or s.detail or ""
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
    return noctalia.tr("time.now")
  end
  return M.duration(secs)
end

-- "working 3m" while working, else time since the last change.
function M.when(s, now)
  now = now or os.time()
  if s.status == "working" and (tonumber(s.since) or 0) > 0 then
    return noctalia.tr("time.working", { time = M.duration(now - s.since) })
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
-- context size, where it runs, time worked and spent waiting on you.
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
    table.insert(parts, noctalia.tr("context", { tokens = M.tokens(s.context_tokens) }))
  end
  if type(s.mux) == "table" and s.mux.kind then
    table.insert(parts, s.mux.kind)
  end
  local worked, waited = spent(s, "working", s.worked, now), spent(s, "blocked", s.waited, now)
  if worked >= 60 then
    table.insert(parts, noctalia.tr("time.worked", { time = M.duration(worked) }))
  end
  if waited >= 60 then
    table.insert(parts, noctalia.tr("time.waited", { time = M.duration(waited) }))
  end
  return table.concat(parts, " · ")
end

return M
