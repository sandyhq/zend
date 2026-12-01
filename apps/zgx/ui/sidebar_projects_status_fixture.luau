-- The shell (ui/shell_fixture.luau, as it is) with chats in states, asleep
-- or woken, and child sessions of every kind: what tests/
-- sidebar_projects_status.test.luau drives (the Projects view: P4's counts
-- on project headers, P5's countdown and alarm, P7's "N done" fold). Each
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
local function command(id: string, run: (any) -> ())
	ui.command { id = id, title = id, menu = "Fixture", run = function()
		local now = copy(sessions.now:peek())
		run(now)
		sessions.now:set(now)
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
-- A child of Write the docs (Atlas, quiet), with what `more` says.
local function kid(now: any, id: string, title: string, more: { [string]: any }?)
	local c: { [string]: any } = { id = id, title = title, project = "atlas", device = "mac", updated = NOW - 300, created = NOW - HOUR, agent = "claude", parent = "a2", child_kind = "session" }
	for k, v in more or {} do
		c[k] = v
	end
	table.insert(now.chats, c)
end

-- Three children of Write the docs, seen and idle.
command("three_seen_kids", function(now: any)
	kid(now, "d1", "Seen one")
	kid(now, "d2", "Seen two")
	kid(now, "d3", "Seen three")
end)
-- One child of Write the docs, seen and idle.
command("one_seen_kid", function(now: any)
	kid(now, "d1", "Seen one")
end)
-- Two more, with one_seen_kid's.
command("two_more_seen_kids", function(now: any)
	kid(now, "d2", "Seen two")
	kid(now, "d3", "Seen three")
end)
-- One child of each state that stays listed.
command("kids_in_states", function(now: any)
	kid(now, "s1", "Kid working", { status = "working" })
	kid(now, "s2", "Kid waiting", { status = "waiting" })
	kid(now, "s3", "Kid input", { status = "input" })
	kid(now, "s4", "Kid approval", { status = "approval" })
	kid(now, "s5", "Kid failed", { status = "failed" })
	kid(now, "s6", "Kid limited", { status = "limited" })
	kid(now, "s7", "Kid finished", { status = "done" })
	kid(now, "s8", "Kid woke", { woke = NOW - 10 })
end)
-- Atlas and Borealis in states: Atlas two waiting on you, two failed, one
-- finished unseen, one woken; Borealis the one waiting it had.
command("mixed_states", function(now: any)
	for _, c in now.chats do
		if c.id == "a2" then
			c.status = "input"
		elseif c.id == "a3" then
			c.status = "approval"
		end
	end
	local function top(id: string, title: string, more: { [string]: any })
		local c: { [string]: any } = { id = id, title = title, project = "atlas", device = "mac", updated = NOW - 5 * HOUR, created = NOW - 8 * HOUR, agent = "claude" }
		for k, v in more do
			c[k] = v
		end
		table.insert(now.chats, c)
	end
	top("m1", "Failed run", { status = "failed" })
	top("m2", "Limited run", { status = "limited" })
	top("m3", "Finished run", { status = "done" })
	top("m4", "Woken run", { woke = NOW - 20 })
end)
-- Cosmos, with a session of its own and a child of Fix the build (Atlas)
-- that waits on you.
command("cosmos_child_asks", function(now: any)
	add_project(now, { id = "cosmos", name = "Cosmos", device = "mac", path = "/work/cosmos", git = true })
	table.insert(now.chats, { id = "q1", title = "First in Cosmos", project = "cosmos", device = "mac", updated = NOW - 4 * HOUR, created = NOW - 5 * HOUR, agent = "claude" })
	table.insert(now.chats, { id = "k1", title = "Sketch the API", project = "cosmos", device = "mac", status = "input", updated = NOW - 90, created = NOW - HOUR, agent = "claude", parent = "a1", child_kind = "session" })
end)
-- Cosmos with no session of its own: its only chat is a child of Fix the
-- build (Atlas) that waits on you.
command("cosmos_only_child_asks", function(now: any)
	add_project(now, { id = "cosmos", name = "Cosmos", device = "mac", path = "/work/cosmos", git = true })
	table.insert(now.chats, { id = "k1", title = "Sketch the API", project = "cosmos", device = "mac", status = "input", updated = NOW - 90, created = NOW - HOUR, agent = "claude", parent = "a1", child_kind = "session" })
end)
-- Write the docs asleep, waking in 45 minutes.
command("docs_asleep", function(now: any)
	for _, c in now.chats do
		if c.id == "a2" then
			c.sleep_until = NOW + 45 * 60
		end
	end
end)

-- Tidy the tests (the oldest of Atlas, last moved two hours ago) asleep,
-- waking in two minutes.
command("tidy_asleep_soon", function(now: any)
	for _, c in now.chats do
		if c.id == "a3" then
			c.sleep_until = NOW + 120
		end
	end
end)
-- Write the docs asleep, waking in 45 minutes, and finished unseen.
command("docs_asleep_done", function(now: any)
	for _, c in now.chats do
		if c.id == "a2" then
			c.sleep_until = NOW + 45 * 60
			c.status = "done"
		end
	end
end)

return node
