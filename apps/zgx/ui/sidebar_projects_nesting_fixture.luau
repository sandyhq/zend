-- The shell (ui/shell_fixture.luau, as it is) with child sessions that stand
-- elsewhere than their parent: in another project, on another device, in
-- none; and Atlas crowded past its first five. What tests/
-- sidebar_projects_nesting.test.luau drives (the Projects view, P2). Each
-- command changes the sessions as the engine would publish them.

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
-- The sessions as they are, changed by `f`, published again.
local function change(f: (any) -> ())
	local now = copy(sessions.now:peek())
	f(now)
	sessions.now:set(now)
end
local function command(id: string, run: () -> ())
	ui.command { id = id, title = id, menu = "Fixture", run = function()
		change(run :: any)
	end }
end
local function add_project(now: any, p: any)
	for _, q in now.projects do
		if q.id == p.id then
			return
		end
	end
	table.insert(now.projects, p)
end

-- Cosmos, a project on this computer with a session of its own, and a child
-- of Fix the build (Atlas) in it.
command("child_in_cosmos", function(now: any)
	add_project(now, { id = "cosmos", name = "Cosmos", device = "mac", path = "/work/cosmos", git = true })
	table.insert(now.chats, { id = "q1", title = "First in Cosmos", project = "cosmos", device = "mac", updated = NOW - 4 * HOUR, created = NOW - 5 * HOUR, agent = "claude" })
	table.insert(now.chats, { id = "k1", title = "Sketch the API", project = "cosmos", device = "mac", updated = NOW - 90, created = NOW - HOUR, agent = "claude", parent = "a1", child_kind = "session" })
end)
-- A child of Fix the build in Atlas, run on devbox.
command("child_on_box", function(now: any)
	table.insert(now.chats, { id = "k2", title = "Probe the box", project = "atlas", device = "box", updated = NOW - 100, created = NOW - HOUR, agent = "claude", parent = "a1", child_kind = "session" })
end)
-- A child of Fix the build in no project.
command("child_loose", function(now: any)
	table.insert(now.chats, { id = "k3", title = "Loose end", device = "mac", updated = NOW - 110, created = NOW - HOUR, agent = "claude", parent = "a1", child_kind = "session" })
end)
-- A child of Old experiment (archived) in Cosmos.
command("child_of_archived_in_cosmos", function(now: any)
	add_project(now, { id = "cosmos", name = "Cosmos", device = "mac", path = "/work/cosmos", git = true })
	table.insert(now.chats, { id = "k4", title = "Revive in Cosmos", project = "cosmos", device = "mac", updated = NOW - 120, created = NOW - HOUR, agent = "claude", parent = "z1", child_kind = "session" })
end)
-- Atlas crowded: six older sessions after its three, the oldest (Atlas 6)
-- with a child in Cosmos (past the first five, with it).
command("crowd_atlas_with_child", function(now: any)
	add_project(now, { id = "cosmos", name = "Cosmos", device = "mac", path = "/work/cosmos", git = true })
	for i = 1, 6 do
		table.insert(now.chats, { id = `x{i}`, title = `Atlas {i}`, project = "atlas", device = "mac", updated = NOW - (3 + i) * HOUR, created = NOW - (10 + i) * HOUR, agent = "claude" })
	end
	table.insert(now.chats, { id = "k5", title = "Child of six", project = "cosmos", device = "mac", updated = NOW - 20 * HOUR, created = NOW - 20 * HOUR, agent = "claude", parent = "x6", child_kind = "session" })
end)
-- Child of six waits on you.
command("child_of_six_asks", function(now: any)
	for _, c in now.chats do
		if c.id == "k5" then
			c.status = "input"
		end
	end
end)

-- A child of Write the docs (Atlas, idle), waiting on you, in Atlas too.
command("child_asks_in_atlas", function(now: any)
	table.insert(now.chats, { id = "k6", title = "Asks in Atlas", project = "atlas", device = "mac", status = "input", updated = NOW - 70, created = NOW - HOUR, agent = "claude", parent = "a2", child_kind = "session" })
end)
-- A child of Sketch the API (itself a child of Fix the build), in Cosmos.
command("grandchild_in_cosmos", function(now: any)
	table.insert(now.chats, { id = "g1", title = "Grand child", project = "cosmos", device = "mac", updated = NOW - 95, created = NOW - HOUR, agent = "claude", parent = "k1", child_kind = "session" })
end)

return node
