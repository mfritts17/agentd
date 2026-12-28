--!nonstrict
-- Launcher provider: type `/worktree` and a branch name; Enter opens a terminal with
-- Claude in a worktree for that branch, of the repository you're in.

local shared = require("./shared.luau")

-- Where a worktree can start from: the folder you're in, then the main checkout
-- of the other repositories agents have run in.
local function places()
  local snap = noctalia.state.get("agents.state") or {}
  local list = {}
  local here = snap.here
  if type(here) == "table" then
    table.insert(list, { dir = here.worktree, branch = here.branch, repo = here.repo })
  end
  for _, repo in ipairs(snap.repos or {}) do
    if list[1] == nil or list[1].repo.root ~= repo.root then
      table.insert(list, { dir = repo.root, branch = repo.worktrees[1].branch, repo = repo })
    end
  end
  return list
end

local function worktreeOn(repo, branch)
  for _, wt in ipairs(repo.worktrees) do
    if wt.branch == branch then
      return wt.path
    end
  end
  return nil
end

function onQuery(query)
  local branch = noctalia.string.trim(query or ""):gsub("%s+", "-")
  local results = {}
  for i, place in ipairs(places()) do
    local existing = worktreeOn(place.repo, branch)
    local subtitle = "Type a branch name"
    if existing ~= nil then
      subtitle = "Start Claude in " .. shared.tilde(existing)
    elseif branch ~= "" then
      subtitle = "New worktree from " .. place.branch .. ", with Claude"
    end
    table.insert(results, {
      id = branch ~= "" and branch .. "\n" .. place.dir or "",
      title = branch ~= "" and place.repo.name .. " · " .. branch or place.repo.name,
      subtitle = subtitle,
      glyph = existing ~= nil and "git-branch" or "plus",
      score = 1000 - i,
    })
  end
  if #results == 0 then
    results[1] = { id = "", title = "Focus a terminal in a git repository first", glyph = "git-branch" }
  end
  launcher.setResults(query, results)
end

function onActivate(id)
  local branch, from = (id or ""):match("^([^\n]+)\n(.+)$")
  if branch == nil then
    return
  end
  local dir = nil
  for _, place in ipairs(places()) do
    if place.dir == from then
      local existing = worktreeOn(place.repo, branch)
      dir = existing and shared.shellQuote(existing)
    end
  end
  if dir == nil then
    local add = { shared.command(), "worktree", "add", from, branch }
    for i, arg in ipairs(add) do
      add[i] = shared.shellQuote(arg)
    end
    dir = '"$(' .. table.concat(add, " ") .. ')"'
  end
  -- the terminal does the work, so an error stays readable there
  noctalia.runInTerminal("dir=" .. dir .. ' && cd "$dir" && claude; exec "${SHELL:-sh}"')
end
