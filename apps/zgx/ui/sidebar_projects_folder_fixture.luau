-- The shell (ui/shell_fixture.luau, as it is) with chats working in folders
-- of their own: what tests/sidebar_projects_folder.test.luau drives (the
-- Projects view's P8: a row names the folder it works in when that isn't its
-- own project's). Each command changes the sessions as the engine would
-- publish them.

local node = require("./shell_fixture")
local sessions = require("@account/sessions")

local HOUR = 3600
local NOW = os.time()

local function copy(v: any): any
	if type(v) ~= "table" then
		return v
	end
	local out = {}
	for k, value in v do
		out[k] = copy(value)
	end
	return out
end
local function command(id: string, run: (any) -> ())
	ui.command { id = id, title = id, menu = "Fixture", run = function()
		local now = copy(sessions.now:peek())
		run(now)
		sessions.now:set(now)
	end }
end
local function cwd(now: any, id: string, folder: string)
	for _, c in now.chats do
		if c.id == id then
			c.cwd = folder
		end
	end
end

-- Fix the build in a worktree of Atlas (/work/atlas), Write the docs in
-- Atlas's own folder (a trailing slash), Tidy the tests in a subfolder of
-- it, Answer the review in Borealis's own folder.
command("folders", function(now: any)
	cwd(now, "a1", "/work/atlas-wt/fix-build")
	cwd(now, "a2", "/work/atlas/")
	cwd(now, "a3", "/work/atlas/docs/site")
	cwd(now, "b2", "/srv/borealis")
end)
-- An idle chat in a worktree of Atlas, on a branch (it stands in Activity's
-- list, where a working chat is folded behind its shelf).
command("idle_worktree", function(now: any)
	table.insert(now.chats, { id = "w1", title = "Idle worktree", project = "atlas", device = "mac", branch = "idle/branch", cwd = "/work/atlas-wt/wt-idle", updated = NOW - 700, created = NOW - 2 * HOUR, agent = "claude" })
end)
-- A child of Write the docs in a worktree, on a branch of its own.
command("flat_kid", function(now: any)
	table.insert(now.chats, { id = "k1", title = "Flat kid", project = "atlas", device = "mac", branch = "kid/branch", cwd = "/work/atlas-wt/kid", updated = NOW - 300, created = NOW - HOUR, agent = "claude", parent = "a2", child_kind = "session" })
end)
-- A child of Write the docs in Atlas's own folder, on a branch of its own.
command("home_kid", function(now: any)
	table.insert(now.chats, { id = "k2", title = "Home kid", project = "atlas", device = "mac", branch = "home/branch", cwd = "/work/atlas", updated = NOW - 400, created = NOW - HOUR, agent = "claude", parent = "a2", child_kind = "session" })
end)

-- Old experiment (archived, Atlas) worked in a worktree of Atlas; Old
-- sketch (archived) in Atlas's own folder.
command("archived_folders", function(now: any)
	for _, c in now.archived do
		if c.id == "z1" then
			c.cwd = "/work/atlas-wt/old-experiment"
		end
	end
	table.insert(now.archived, { id = "z9", title = "Old sketch", project = "atlas", device = "mac", cwd = "/work/atlas", updated = NOW - 60 * HOUR, created = NOW - 70 * HOUR, agent = "claude" })
end)

return node
