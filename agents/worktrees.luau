--!nonstrict
-- Launcher provider: type `/wt` and part of a repository, branch or path;
-- Enter jumps to that worktree's agent, or opens a terminal there.

local shared = require("./shared.luau")

local function agents(path, sessions)
  local here = {}
  for _, s in ipairs(sessions) do
    if s.worktree == path then
      table.insert(here, shared.info(s.status).label)
    end
  end
  return here
end

function onQuery(query)
  local text = noctalia.string.trim(query or "")
  local snap = noctalia.state.get("agents.state")
  local sessions = (snap and snap.sessions) or {}
  local results = {}
  local order = 1000
  for _, repo in ipairs((snap and snap.repos) or {}) do
    for _, wt in ipairs(repo.worktrees or {}) do
      order -= 1
      local score = order -- keep repositories together, main worktree first
      if text ~= "" then
        score = noctalia.fuzzyScore(text, table.concat({ repo.name, wt.branch, wt.path }, " "))
      end
      if score ~= nil then
        local here = agents(wt.path, sessions)
        local subtitle = shared.tilde(wt.path)
        if #here > 0 then
          subtitle = subtitle .. " · " .. table.concat(here, ", ")
        end
        table.insert(results, {
          id = wt.path,
          title = repo.name .. " · " .. wt.branch,
          subtitle = subtitle,
          glyph = #here > 0 and "robot" or "git-branch",
          score = score,
        })
      end
    end
  end
  if #results == 0 then
    results[1] = {
      id = "",
      title = ((snap and snap.repos) or {})[1] == nil and "No repositories with agents yet" or "No matching worktrees",
      glyph = "git-branch",
    }
  end
  launcher.setResults(query, results)
end

function onActivate(id)
  if id ~= nil and id ~= "" then
    local snap = noctalia.state.get("agents.state")
    shared.openWorktree(id, (snap and snap.sessions) or {})
  end
end
