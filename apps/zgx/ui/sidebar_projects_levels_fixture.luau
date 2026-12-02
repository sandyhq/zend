-- The shell (ui/shell_fixture.luau, as it is) with its sessions brought to
-- one device and then to a second: what tests/sidebar_projects_levels.test.luau
-- drives (the Projects view, P6: the device level is there only while the
-- sessions listed run on more than one device). Each command changes the
-- sessions as the engine would publish them.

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

-- Every session on this computer (the fixture's Borealis ran on devbox).
command("one_device", function(now: any)
	for _, c in now.chats do
		c.device = "mac"
	end
end)
-- A top-level session of Atlas on devbox.
command("top_on_box", function(now: any)
	table.insert(now.chats, { id = "t1", title = "Remote job", project = "atlas", device = "box", updated = NOW - 100, created = NOW - HOUR, agent = "claude" })
end)
-- A child of Fix the build (on this computer) run on devbox.
command("child_on_box", function(now: any)
	table.insert(now.chats, { id = "k2", title = "Probe the box", project = "atlas", device = "box", updated = NOW - 100, created = NOW - HOUR, agent = "claude", parent = "a1", child_kind = "session" })
end)

-- A second computer named as this one is (another id, the same name "MacBook
-- Pro"), with a top-level session of Atlas on it.
command("top_on_namesake", function(now: any)
	table.insert(now.devices, { id = "mac2", name = "MacBook Pro", platform = "macos", here = false, online = true })
	table.insert(now.chats, { id = "t2", title = "Namesake job", project = "atlas", device = "mac2", updated = NOW - 100, created = NOW - HOUR, agent = "claude" })
end)
-- The same computer, a child of Fix the build run on it.
command("child_on_namesake", function(now: any)
	table.insert(now.devices, { id = "mac2", name = "MacBook Pro", platform = "macos", here = false, online = true })
	table.insert(now.chats, { id = "k3", title = "Probe the namesake", project = "atlas", device = "mac2", updated = NOW - 100, created = NOW - HOUR, agent = "claude", parent = "a1", child_kind = "session" })
end)

return node
