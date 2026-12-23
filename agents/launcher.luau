--!nonstrict
-- Launcher provider: type `/ag` and part of a project, activity or prompt;
-- Enter jumps to that agent.

local shared = require("./shared.luau")

local function haystack(s)
  return table.concat({ shared.name(s), s.agent or "", s.detail or "", s.prompt or "" }, " ")
end

function onQuery(query)
  local text = noctalia.string.trim(query or "")
  local snap = noctalia.state.get("agents.state")
  local sessions = (snap and snap.sessions) or {}
  local now = os.time()
  local results = {}
  for index, s in ipairs(sessions) do
    local score = 1000 - index -- keep the snapshot's urgency order when unfiltered
    if text ~= "" then
      score = noctalia.fuzzyScore(text, haystack(s))
    end
    if score ~= nil then
      local info = shared.info(s.status)
      local subtitle = info.label .. " · " .. shared.when(s, now)
      if s.detail ~= nil and s.detail ~= "" then
        subtitle = subtitle .. " · " .. s.detail
      end
      table.insert(results, {
        id = s.id,
        title = shared.name(s),
        subtitle = subtitle,
        glyph = info.glyph,
        badge = shared.facts(s),
        score = score,
      })
    end
  end
  if #results == 0 then
    results[1] = {
      id = "",
      title = #sessions == 0 and "No agents running" or "No matching agents",
      glyph = "robot",
    }
  end
  launcher.setResults(query, results)
end

function onActivate(id)
  if id ~= nil and id ~= "" then
    shared.focus(id)
  end
end
