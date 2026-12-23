--!nonstrict
-- Agents service: the only entry that keeps a process running.
--
-- Runs `agentd watch`, which prints one JSON snapshot per line on every change
-- (plus a heartbeat every 5 s), and republishes it as "agents.state". If the
-- stream goes quiet (agentd missing, crashed, or noctalia lost the pipe) it is
-- restarted. Notifications carry a button that jumps to the agent.

local shared = require("./shared.luau")

local STALE_MS = 15000

local lastLineMs = 0
local startedMs = 0
local previous = {} -- session id -> status, for transition notifications
local primed = false

local function publishError(message)
  noctalia.state.set("agents.state", {
    available = false,
    error = message,
    sessions = {},
    counts = { blocked = 0, done = 0, working = 0, idle = 0 },
    total = 0,
  })
end

-- Notification button or body click: jump to the agent (context is its id).
function onNotifyAction(_action, context)
  shared.focus(context)
end

local function notifyAbout(title, s)
  noctalia.notify(title .. ": " .. shared.name(s), s.detail or "", {
    actions = { { id = "focus", label = "Show" } },
    onAction = "onNotifyAction",
    context = s.id,
  })
end

local function notifyTransitions(snapshot)
  local current = {}
  local notify = noctalia.getConfig("notify") ~= false
  for _, s in ipairs(snapshot.sessions or {}) do
    current[s.id] = s.status
    local before = previous[s.id]
    if primed and notify and before ~= s.status and not s.focused then
      if s.status == "blocked" then
        notifyAbout("Agent needs you", s)
      elseif s.status == "done" and before == "working" then
        notifyAbout("Agent finished", s)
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

local function shellQuote(s)
  return "'" .. s:gsub("'", "'\\''") .. "'"
end

local function start()
  startedMs = noctalia.nowMs()
  local cmd = shared.command()
  if not cmd:find("/") and not noctalia.commandExists(cmd) then
    publishError("agentd not found on PATH")
    return
  end
  local bell = noctalia.getConfig("urgent_bell") ~= false and " --bell" or ""
  -- exec so the shell does not linger between noctalia and agentd
  if not noctalia.runStream("exec " .. shellQuote(cmd) .. " watch 400" .. bell, onLine) then
    publishError("could not start agentd")
  end
end

local function errorToast(message)
  noctalia.notifyError("Agents", message)
end

-- `noctalia msg plugin marcf/agents:service all <event> [id]`
--   focus-attention            jump to the most urgent session (needs you, then done)
--   focus|interrupt|stop <id>
function onIpc(event, payload)
  if event == "focus-attention" then
    local snap = noctalia.state.get("agents.state")
    for _, s in ipairs((snap and snap.sessions) or {}) do
      if s.status == "blocked" or s.status == "done" then
        shared.run("focus", s.id, errorToast)
        return
      end
    end
  elseif (event == "focus" or event == "interrupt" or event == "stop") and payload ~= nil then
    shared.run(event, payload, errorToast)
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
