-- The Projects view (Activity off, the sidebar grouped), its device level:
-- while every session listed runs on one device (distinct device ids, a
-- child on another included) the tree has no device level and rows don't
-- name the device; a second device, even through one child, brings it back;
-- the saved Organize never changes. On the shell in
-- ui/sidebar_projects_levels_fixture.luau.

local SIDE = "#shell-sidebar"
local K = "screens/shell/sidebar.luau::"

local function open(...: string): any
	local app = mount("sidebar_projects_levels_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	-- (Regular density: the rows' second lines.)
	app:set_state(K .. "shell_sidebar_compact", false)
	app:set_state(K .. "shell_sidebar_organize", { "project", "device" })
	app:frames(20)
	for _, c in { ... } do
		app:command(c)
		app:frames(30)
	end
	app:frames(30)
	return app
end

-- The buttons the list shows, top to bottom: label, y, and where their
-- first glyph or letter starts (the indent).
type Row = { label: string, y: number, lead: number }
local function rows(app: any): { Row }
	local out: { Row } = {}
	local cur: Row? = nil
	for line in app:tree(SIDE):gmatch("[^\n]+") do
		local label = line:match(' button "([^"]+)"')
		if label then
			if not line:find(" hidden", 1, true) then
				local y = tonumber(line:match(" %-?%d+,(%-?%d+) ")) :: number
				cur = { label = label, y = y, lead = -1 }
				table.insert(out, cur :: Row)
			else
				cur = nil
			end
		elseif cur and (cur :: Row).lead < 0 then
			local x = line:match(" (%-?%d+),%-?%d+ %d+x%d+")
			if x and (line:find(" img ", 1, true) or line:find(' text "', 1, true)) then
				(cur :: Row).lead = tonumber(x) :: number
			end
		end
	end
	table.sort(out, function(a, b)
		return a.y < b.y
	end)
	return out
end
local function seq(app: any, labels: { string }): { Row }
	local want: { [string]: boolean } = {}
	for _, l in labels do
		want[l] = true
	end
	local out: { Row } = {}
	for _, r in rows(app) do
		if want[r.label] then
			table.insert(out, r)
		end
	end
	return out
end
local function names(list: { Row }): string
	local out = {}
	for _, r in list do
		table.insert(out, r.label)
	end
	return table.concat(out, ",")
end
local function shows(app: any, label: string): boolean
	for _, r in rows(app) do
		if r.label == label then
			return true
		end
	end
	return false
end
-- A session's second line (not its title, its corner's time, or a tile's letter).
local function second(app: any, title: string): string
	local out = {}
	for line in app:tree(`{SIDE} >> role:button "{title}"`):gmatch("[^\n]+") do
		local words = line:match(' text "([^"]*)"')
		if words and not line:find(" hidden", 1, true) and words ~= title and not words:match("^%d+[smhdw]$") and words ~= "now" and not words:match("^%u$") then
			table.insert(out, words)
		end
	end
	return table.concat(out, " ")
end
local function saved(app: any): string
	return table.concat(app:state(K .. "shell_sidebar_organize") :: any, ",")
end

test("Projects view P6: one device: no device level, rows don't name it, Organize kept as set", function()
	local app = open("one_device")
	-- (Both levels set; the list shows projects alone.)
	expect(saved(app)).to_be("project,device")
	expect(shows(app, "Atlas")).to_be(true)
	expect(shows(app, "Borealis")).to_be(true)
	expect(shows(app, "MacBook Pro")).to_be(false)
	expect(shows(app, "devbox")).to_be(false)
	-- The rows: their branch, no device.
	expect(second(app, "Fix the build")).to_be("fix/build")
	expect(second(app, "Write the docs")).to_be("docs")
	expect(second(app, "Ship the release")).to_be("")
	expect(app:error()).to_be_nil()
	-- The device first: still no level.
	app:set_state(K .. "shell_sidebar_organize", { "device", "project" })
	app:frames(40)
	expect(saved(app)).to_be("device,project")
	expect(shows(app, "MacBook Pro")).to_be(false)
	expect(shows(app, "Atlas")).to_be(true)
	expect(second(app, "Fix the build")).to_be("fix/build")
	expect(app:error()).to_be_nil()
end)

test("Projects view P6: a second device's session brings the level back in the mounted view", function()
	local app = open("one_device")
	expect(shows(app, "MacBook Pro")).to_be(false)
	app:command("top_on_box")
	app:frames(60)
	expect(shows(app, "MacBook Pro")).to_be(true)
	expect(shows(app, "devbox")).to_be(true)
	expect(saved(app)).to_be("project,device")
	-- (Its groups name the device: the rows needn't.)
	expect(second(app, "Fix the build")).to_be("fix/build")
	expect(app:error()).to_be_nil()
end)

test("Projects view P6: a second device through only a cross-device child brings the level back", function()
	local app = open("one_device")
	expect(shows(app, "MacBook Pro")).to_be(false)
	app:command("child_on_box")
	app:frames(60)
	-- (The child stands under its parent, in Atlas's group on this
	-- computer: the level is there, with the one device's header; the
	-- child names its own device.)
	expect(shows(app, "MacBook Pro")).to_be(true)
	expect(shows(app, "devbox")).to_be(false)
	local list = seq(app, { "Fix the build", "Probe the box", "Write the docs" })
	expect(names(list)).to_be("Fix the build,Probe the box,Write the docs")
	expect(list[2].lead > list[1].lead).to_be(true)
	expect(second(app, "Probe the box")).to_be("devbox")
	expect(saved(app)).to_be("project,device")
	expect(app:error()).to_be_nil()
end)

-- How many rows the list shows under that label.
local function times(app: any, label: string): number
	local n = 0
	for _, r in rows(app) do
		if r.label == label then
			n += 1
		end
	end
	return n
end

test("Projects view P6: two devices of one name are two devices: the level is there", function()
	local app = open("one_device")
	expect(shows(app, "MacBook Pro")).to_be(false)
	-- A second computer with the same name, another id (a top-level chat).
	app:command("top_on_namesake")
	app:frames(60)
	-- Atlas's two device groups, both named alike, and Borealis's one (all
	-- on this computer in this fixture).
	expect(times(app, "MacBook Pro")).to_be(3)
	expect(saved(app)).to_be("project,device")
	expect(app:error()).to_be_nil()
end)

test("Projects view P6: a namesake device through only a cross-device child brings the level back", function()
	local app = open("one_device")
	app:command("child_on_namesake")
	app:frames(60)
	-- (The child stands under its parent, on this computer's group; it names
	-- its own device, which another id makes another device.) The level's
	-- headers: Atlas's and Borealis's one device each.
	expect(times(app, "MacBook Pro")).to_be(2)
	local list = seq(app, { "Fix the build", "Probe the namesake", "Write the docs" })
	expect(names(list)).to_be("Fix the build,Probe the namesake,Write the docs")
	expect(list[2].lead > list[1].lead).to_be(true)
	expect(second(app, "Probe the namesake")).to_be("MacBook Pro")
	expect(app:error()).to_be_nil()
end)

test("Projects view P6: device-only on one device lists flat", function()
	local app = open("one_device")
	app:set_state(K .. "shell_sidebar_organize", { "device" })
	app:frames(50)
	expect(saved(app)).to_be("device")
	-- One list, no header of any group; each row names its project.
	local labels = { "Fix the build", "Write the docs", "Tidy the tests", "Ship the release", "Answer the review", "Atlas", "Borealis", "MacBook Pro", "devbox" }
	local list = seq(app, labels)
	expect(names(list)).to_be("Fix the build,Write the docs,Tidy the tests,Ship the release,Answer the review")
	for _, r in list do
		expect(`{r.label}: {r.lead}`).to_be(`{r.label}: {list[1].lead}`)
	end
	expect(second(app, "Fix the build")).to_be("Atlas · fix/build")
	expect(app:error()).to_be_nil()
end)
