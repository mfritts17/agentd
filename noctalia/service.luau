--!nonstrict
-- Agents service: the only entry that talks to agentd.
--
-- Runs `agentd watch`, which prints one JSON snapshot per line on every change
-- (plus a heartbeat every 5 s), and republishes it as "agents.state". UI entries
-- request actions through "agents.command". If the stream goes quiet (agentd
-- missing, crashed, or noctalia lost the pipe) it is restarted.

local STALE_MS = 15000

local lastLineMs = 0
local startedMs = 0
local previous = {} -- session id -> status, for transition notifications
local primed = false

local shared = require("./shared.luau")
local command = shared.command

local function publishError(message)
  noctalia.state.set("agents.state", {
    available = false,
    error = message,
    sessions = {},
    counts = { blocked = 0, done = 0, working = 0, idle = 0 },
    total = 0,
  })
end

local function notifyTransitions(snapshot)
  local current = {}
  local notify = noctalia.getConfig("notify") ~= false
  for _, s in ipairs(snapshot.sessions or {}) do
    current[s.id] = s.status
    local before = previous[s.id]
    if primed and notify and before ~= s.status and not s.focused then
      local name = (s.project ~= nil and s.project ~= "") and s.project or "agent"
      if s.status == "blocked" then
        noctalia.notify("Agent needs you: " .. name, s.detail or "")
      elseif s.status == "done" and before == "working" then
        noctalia.notify("Agent finished: " .. name, s.detail or "")
      end
    end
  end
  previous = current
  primed = true
end

local function onLine(line)
  lastLineMs = noctalia.nowMs()
  local snapshot = noctalia.json.decode(line)
  if type(snapshot) ~= "table" or type(snapshot.sessions) ~= "table" then
    return
  end
  snapshot.available = true
  notifyTransitions(snapshot)
  noctalia.state.set("agents.state", snapshot)
end

local function start()
  startedMs = noctalia.nowMs()
  local cmd = command()
  local bin = cmd:match("^(%S+)")
  if bin == nil or (not bin:find("/") and not noctalia.commandExists(bin)) then
    publishError("agentd not found on PATH (" .. tostring(bin) .. ")")
    return
  end
  -- exec so the shell does not linger between noctalia and agentd
  if not noctalia.runStream("exec " .. cmd .. " watch 400", onLine) then
    publishError("could not start agentd")
  end
end

local function focus(id)
  if type(id) ~= "string" or not id:match("^[%w_%-]+$") then
    return
  end
  noctalia.runAsync({ command(), "focus", id }, function(result)
    if result == nil or result.exitCode ~= 0 then
      local why = result and noctalia.string.trim(result.stderr or "") or ""
      noctalia.notifyError("Agents", why ~= "" and why or "Could not focus that agent's window")
    end
  end, 5000)
end

noctalia.state.watch("agents.command", function(cmd)
  if type(cmd) == "table" and cmd.action == "focus" then
    focus(cmd.id)
  end
end)

-- `noctalia msg plugin marcf/agents:service all focus-attention` jumps to the
-- most urgent session (needs-you first, then done), handy on a niri keybind.
function onIpc(event, payload)
  if event == "focus" and payload ~= nil then
    focus(payload)
  elseif event == "focus-attention" then
    local snap = noctalia.state.get("agents.state")
    for _, s in ipairs((snap and snap.sessions) or {}) do
      if s.status == "blocked" or s.status == "done" then
        focus(s.id)
        return
      end
    end
  elseif event == "restart" then
    start()
  end
end

function update()
  -- agentd heartbeats every 5 s, so silence past STALE_MS means the stream died
  -- (or never started); this also retries a missing agentd every STALE_MS.
  if noctalia.nowMs() - math.max(lastLineMs, startedMs) > STALE_MS then
    start()
  end
end

function onConfigChanged()
  start()
end

noctalia.setUpdateInterval(3000)
start()
