--!nonstrict
-- Agents service: the only entry that keeps a process running.
--
-- Runs `agentd watch`, which prints one JSON snapshot per line on every change
-- (plus a heartbeat every 5 s), and republishes it as "agents.state". If the
-- stream goes quiet (agentd missing, crashed, rebuilt - watch exits when its
-- binary is replaced - or noctalia lost the pipe) it is restarted. Notifications carry a button that jumps to the agent; permission
-- prompts waiting on an answer open the approve dialog instead.

local shared = require("./shared.luau")

local STALE_MS = 15000
-- a key press this soon after a request appears was meant for the one before it
local UNSEEN_MS = 500

local lastLineMs = 0
local startedMs = 0
local previous = {} -- session id -> status, for transition notifications
local primed = false
local dialogShown = false
local requestPid = nil -- asking_pid of the request in the approve dialog
local requestMs = 0 -- when it appeared there

local function publishError(message)
  noctalia.state.set("agents.state", {
    available = false,
    error = message,
    sessions = {},
    counts = { blocked = 0, done = 0, working = 0, idle = 0 },
    total = 0,
  })
end

local function errorToast(message)
  noctalia.notifyError("Agents", message)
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
      if s.status == "blocked" and not shared.asking(s) then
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
  local request = shared.askingSessions(snapshot.sessions)[1]
  local pid = request and request.asking_pid
  if pid ~= requestPid then
    requestPid = pid
    requestMs = noctalia.nowMs()
  end
  local asking = request ~= nil
  if asking ~= dialogShown then
    dialogShown = asking
    if asking then
      noctalia.layer.show("approve")
    else
      noctalia.layer.hide("approve")
    end
  end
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
  if not noctalia.runStream("exec " .. shared.shellQuote(cmd) .. " watch 400" .. bell, onLine) then
    publishError("could not start agentd")
  end
end

-- Sessions that want you, longest waiting first: needs you, then done.
local function attention(sessions)
  local list = {}
  for _, s in ipairs(sessions) do
    if s.status == "blocked" or s.status == "done" then
      table.insert(list, s)
    end
  end
  table.sort(list, function(a, b)
    if a.status ~= b.status then
      return a.status == "blocked"
    end
    return (tonumber(a.since) or 0) < (tonumber(b.since) or 0)
  end)
  return list
end

-- Answer the request in the approve dialog, for the allow / deny keybinds. With
-- no dialog open, run `otherwise`: what the key does the rest of the time.
local function answer(decision, otherwise)
  local snap = noctalia.state.get("agents.state")
  local request = shared.askingSessions(snap and snap.sessions)[1]
  if request == nil then
    if otherwise ~= nil and otherwise ~= "" then
      noctalia.runAsync(otherwise)
    end
  elseif noctalia.nowMs() - requestMs >= UNSEEN_MS then
    shared.decide(request.id, decision, errorToast)
  end
end

-- `noctalia msg plugin marcf/agents:service all <event> [id]`
--   allow|deny [command]       answer the request in the approve dialog, or run
--                              the command when none is open
--   focus-attention            jump to the session waiting longest (needs you, then
--                              done); again while on one jumps to the next
--   focus|interrupt|stop <id>
function onIpc(event, payload)
  if event == "focus-attention" then
    local snap = noctalia.state.get("agents.state")
    local list = attention((snap and snap.sessions) or {})
    for i, s in ipairs(list) do
      if s.focused then
        list[1] = list[i % #list + 1]
        break
      end
    end
    if list[1] ~= nil then
      shared.run("focus", list[1].id, errorToast)
    end
  elseif event == "allow" or event == "deny" then
    answer(event, payload)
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
