-- The Projects view (Activity off, the sidebar grouped): a child session
-- stands under its parent whatever its own project or device, its tile,
-- second line and filters its own; where nesting doesn't apply (its parent
-- archived or filtered out, Nest child sessions off, pinned, another
-- section of yours) it stands flat in its own group, naming its parent.
-- And plugins' places on those rows and sections, and Activity as it was.
-- On the shell in ui/sidebar_projects_nesting_fixture.luau (the shell's
-- data and children elsewhere), the rail on ui/sidebar_projects_rail_fixture.luau.

local SIDE = "#shell-sidebar"
local K = "screens/shell/sidebar.luau::"
local ACTIVITY = "screens/shell/activity.luau::shell_sidebar_activity"

-- (`done_open`: the "N done" folds of the parents here opened, as the
-- Projects view folds a parent's seen and idle children behind them: these
-- tests are of where the children stand, tests/sidebar_projects_status of
-- the fold.)
local function launch(done_open: boolean, ...: string): any
	local app = mount("sidebar_projects_nesting_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	-- (Regular density: the rows' second lines.)
	app:set_state(K .. "shell_sidebar_compact", false)
	if done_open then
		app:set_state(K .. "shell_sidebar_expanded", { ["done:a1"] = true })
	end
	app:frames(20)
	for _, c in { ... } do
		app:command(c)
		app:frames(20)
	end
	app:frames(30)
	return app
end
local function open(...: string): any
	return launch(true, ...)
end

-- Every button the list shows, top to bottom: its label, where it stands
-- (y), and where its first glyph or letter starts (its indent).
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
-- The rows among `labels`, in order.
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
local function at(list: { Row }, label: string): (number, Row?)
	for i, r in list do
		if r.label == label then
			return i, r
		end
	end
	return 0, nil
end
-- How many rows of the list are `label`'s.
local function times(app: any, label: string): number
	local n = 0
	for _, r in rows(app) do
		if r.label == label then
			n += 1
		end
	end
	return n
end
local function shows(app: any, label: string): boolean
	return times(app, label) > 0
end

-- "Under its parent": after the parent's row, only its other children
-- between them (as far in as it is), one step further in than the parent;
-- and the row after it, if any, not further in than it.
local function expect_under(app: any, labels: { string }, parent: string, child: string)
	local list = seq(app, labels)
	local i, p = at(list, parent)
	local j, c = at(list, child)
	expect(`{child} listed: {names(list)}`).to_be(`{child} listed: {names(list)}`)
	expect(p ~= nil and c ~= nil).to_be(true)
	local pr, cr = p :: Row, c :: Row
	expect(`{child} after {parent}: {j > i}`).to_be(`{child} after {parent}: true`)
	for k = i + 1, j - 1 do
		expect(`between: {list[k].label} {list[k].lead}`).to_be(`between: {list[k].label} {cr.lead}`)
	end
	expect(`{child} indented: {cr.lead > pr.lead}`).to_be(`{child} indented: true`)
	local after = list[j + 1]
	if after then
		expect(`after {child}: {after.label} in {after.lead <= cr.lead}`).to_be(`after {child}: {after.label} in true`)
	end
end
-- Flat in its group: after the group's header, before the next header, as
-- far in as `peer` (a row of no parent in that group).
local function expect_flat_in(app: any, labels: { string }, header: string, child: string, peer: string)
	local list = seq(app, labels)
	local h = at(list, header)
	local j, c = at(list, child)
	local _, p = at(list, peer)
	expect(`{child} in {header}: {names(list)}`).to_be(`{child} in {header}: {names(list)}`)
	expect(h > 0 and j > h and c ~= nil and p ~= nil).to_be(true)
	expect(`{child} flat: {(c :: Row).lead}`).to_be(`{child} flat: {(p :: Row).lead}`)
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

-- A change to the sessions as the engine would make it.
local function change(app: any, f: (any) -> ())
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
	local now = copy(app:state("sessions"))
	f(now)
	app:set_state("sessions", now)
	app:frames(50)
end
local function organize(app: any, levels: { string })
	app:set_state(K .. "shell_sidebar_organize", levels)
	app:set_state(K .. "shell_sidebar_folded", {})
	app:frames(40)
end

local ATLAS = { "Atlas", "Fix the build", "Write the docs", "Tidy the tests" }
local function with(base: { string }, ...: string): { string }
	local out = table.clone(base)
	for _, l in { ... } do
		table.insert(out, l)
	end
	return out
end

test("Projects view P2: a child in another project stands under its parent, with its own project's tile", function()
	local app = open("child_in_cosmos")
	local labels = with(ATLAS, "Sketch the API", "Borealis", "Cosmos", "First in Cosmos")
	expect_under(app, labels, "Fix the build", "Sketch the API")
	-- (In Atlas's group: before Borealis and Cosmos.)
	expect(names(seq(app, labels))).to_be("Atlas,Fix the build,Sketch the API,Write the docs,Tidy the tests,Borealis,Cosmos,First in Cosmos")
	-- Its own tile beside its title (Cosmos's: its initial), its own project named.
	local row = `{SIDE} >> role:button "Sketch the API"`
	expect(app:has(`{row} >> .project-icon`)).to_be(true)
	expect(app:tree(row):find('text "C"', 1, true) ~= nil).to_be(true)
	expect(second(app, "Sketch the API")).to_be("Cosmos · MacBook Pro")
	-- (Its parent, in its own project's group, names no project.)
	expect(second(app, "Fix the build")).to_be("MacBook Pro · fix/build")
	expect(app:error()).to_be_nil()
end)

test("Projects view P2: a child on another device stands under its parent, in both Organize orders", function()
	local app = open("child_on_box")
	local labels = with(ATLAS, "Probe the box", "Borealis", "MacBook Pro", "devbox", "Ship the release")
	organize(app, { "project", "device" })
	expect_under(app, labels, "Fix the build", "Probe the box")
	-- (Atlas holds no devbox group for it: devbox only under Borealis.)
	expect(names(seq(app, labels))).to_be("Atlas,MacBook Pro,Fix the build,Probe the box,Write the docs,Tidy the tests,Borealis,devbox,Ship the release")
	expect(second(app, "Probe the box")).to_be("devbox")
	organize(app, { "device", "project" })
	expect_under(app, labels, "Fix the build", "Probe the box")
	expect(names(seq(app, labels))).to_be("MacBook Pro,Atlas,Fix the build,Probe the box,Write the docs,Tidy the tests,devbox,Borealis,Ship the release")
	expect(second(app, "Probe the box")).to_be("devbox")
	expect(app:error()).to_be_nil()
end)

test("Projects view P2: a child with no project stands under its parent", function()
	local app = open("child_loose")
	local labels = with(ATLAS, "Loose end", "Borealis", "Chats")
	expect_under(app, labels, "Fix the build", "Loose end")
	-- (No Chats bucket row for it: nothing of it stands there.)
	expect(shows(app, "Chats")).to_be(false)
	expect(names(seq(app, labels))).to_be("Atlas,Fix the build,Loose end,Write the docs,Tidy the tests,Borealis")
	expect(second(app, "Loose end")).to_be("MacBook Pro")
	expect(app:error()).to_be_nil()
end)

test("Projects view P2: each child shows once, its tile, text and filters its own", function()
	local app = open("child_in_cosmos", "child_on_box", "child_loose")
	for _, title in { "Sketch the API", "Probe the box", "Loose end" } do
		expect(`{title}: {times(app, title)}`).to_be(`{title}: 1`)
	end
	local order = (app:state("shell_sidebar_order") :: any) or {}
	local seen: { [string]: number } = {}
	for _, id in order do
		seen[id] = (seen[id] or 0) + 1
	end
	expect(`{seen.k1}{seen.k2}{seen.k3}`).to_be("111")
	expect(second(app, "Sketch the API")).to_be("Cosmos · MacBook Pro")
	-- Filtered to Cosmos: the child there, flat, naming its parent; its parent gone.
	app:set_state(K .. "shell_sidebar_show_project_filter", true)
	app:set_state(K .. "shell_sidebar_project", "cosmos")
	app:frames(50)
	expect(shows(app, "Fix the build")).to_be(false)
	expect_flat_in(app, { "Cosmos", "Sketch the API", "First in Cosmos" }, "Cosmos", "Sketch the API", "First in Cosmos")
	expect(second(app, "Sketch the API")).to_be("Child of Fix the build")
	expect(app:error()).to_be_nil()
end)

test("Projects view P2: archived or filtered-out parent, Nest off, pinned or another hand section: the child stands flat, naming its parent", function()
	local app = open("child_in_cosmos", "child_of_archived_in_cosmos")
	local cosmos = with(ATLAS, "Borealis", "Cosmos", "First in Cosmos", "Sketch the API", "Revive in Cosmos")
	-- Its parent archived.
	expect_flat_in(app, cosmos, "Cosmos", "Revive in Cosmos", "First in Cosmos")
	expect(second(app, "Revive in Cosmos")).to_be("Child of Old experiment")
	-- Nest child sessions off.
	app:set_state(K .. "shell_sidebar_nest_children", false)
	app:frames(40)
	expect_flat_in(app, cosmos, "Cosmos", "Sketch the API", "First in Cosmos")
	expect(second(app, "Sketch the API")).to_be("Child of Fix the build")
	app:set_state(K .. "shell_sidebar_nest_children", true)
	app:frames(40)
	expect_under(app, cosmos, "Fix the build", "Sketch the API")
	-- Pinned: the child; then its parent.
	change(app, function(now)
		now.places.pinned = { "k1" }
	end)
	local list = seq(app, cosmos)
	local _, k = at(list, "Sketch the API")
	local _, a = at(list, "Atlas")
	expect(k ~= nil and a ~= nil and (k :: Row).y < (a :: Row).y).to_be(true)
	expect(second(app, "Sketch the API")).to_be("Child of Fix the build")
	change(app, function(now)
		now.places.pinned = { "a1" }
	end)
	expect_flat_in(app, cosmos, "Cosmos", "Sketch the API", "First in Cosmos")
	expect(second(app, "Sketch the API")).to_be("Child of Fix the build")
	-- Another section of yours than its parent's group.
	change(app, function(now)
		now.places.pinned = {}
		now.places.sections = { { id = "sec1", name = "Work", sessions = { "k1" } } }
	end)
	list = seq(app, cosmos)
	_, k = at(list, "Sketch the API")
	_, a = at(list, "Atlas")
	expect(k ~= nil and a ~= nil and (k :: Row).y < (a :: Row).y).to_be(true)
	expect(second(app, "Sketch the API")).to_be("Child of Fix the build")
	expect(app:has(`{SIDE} >> role:button "Fold child sessions"`)).to_be(false)
	-- Filtered out: Cosmos alone.
	change(app, function(now)
		now.places.sections = {}
	end)
	app:set_state(K .. "shell_sidebar_show_project_filter", true)
	app:set_state(K .. "shell_sidebar_project", "cosmos")
	app:frames(50)
	expect_flat_in(app, cosmos, "Cosmos", "Sketch the API", "First in Cosmos")
	expect(second(app, "Sketch the API")).to_be("Child of Fix the build")
	expect(app:error()).to_be_nil()
end)

test("Projects view P2: a parent paged past Show more takes its children; a child in a state keeps its parent shown", function()
	local app = open("crowd_atlas_with_child")
	local labels = with(ATLAS, "Atlas 1", "Atlas 2", "Atlas 3", "Atlas 4", "Atlas 5", "Atlas 6", "Child of six", "Cosmos", "Show 5 more", "Show 3 more")
	-- Its first five, then the rest with Atlas 6's child (Cosmos's only
	-- session, standing in Atlas: Cosmos, a real project, keeps its header
	-- after Atlas's rows, with none of its own: it counts the child, P4).
	expect(names(seq(app, labels))).to_be("Atlas,Fix the build,Write the docs,Tidy the tests,Atlas 1,Atlas 2,Show 5 more,Cosmos")
	app:click(`{SIDE} >> role:button "Show 5 more"`)
	app:frames(50)
	expect_under(app, labels, "Atlas 6", "Child of six")
	app:click(`{SIDE} >> role:button "Show less"`)
	app:frames(50)
	expect(shows(app, "Child of six")).to_be(false)
	-- It waits on you: shown past the five, under its parent, shown with it.
	app:command("child_of_six_asks")
	app:frames(50)
	expect(names(seq(app, labels))).to_be("Atlas,Fix the build,Write the docs,Tidy the tests,Atlas 1,Atlas 2,Atlas 6,Child of six,Show 3 more,Cosmos")
	expect_under(app, labels, "Atlas 6", "Child of six")
	expect(app:error()).to_be_nil()
end)

test("Projects view P2: the collapsed rail lists as today", function()
	local app = mount("sidebar_projects_rail_fixture.luau")
	app:resize(900, 700)
	app:frames(40)
	-- The open list: under its parent.
	local wide = app:tree("#wide")
	local fix = wide:find('button "Fix the build"', 1, true) :: number
	local sketch = wide:find('button "Sketch the API"', 1, true) :: number
	local write = wide:find('button "Write the docs"', 1, true) :: number
	expect(fix ~= nil and sketch ~= nil and write ~= nil and fix < sketch and sketch < write).to_be(true)
	-- The rail: each project's tile, each flyout its own sessions, the child
	-- in its own project's, naming its parent.
	expect(app:has('#rail >> role:button "Atlas"')).to_be(true)
	expect(app:has('#rail >> role:button "Cosmos"')).to_be(true)
	app:click('#rail >> role:button "Atlas"')
	app:frames(20)
	local atlas = app:tree("#rail")
	expect(atlas:find('button "Fix the build"', 1, true) ~= nil).to_be(true)
	expect(atlas:find('button "Sketch the API"', 1, true)).to_be_nil()
	app:click('#rail >> role:button "Atlas"')
	app:frames(20)
	app:click('#rail >> role:button "Cosmos"')
	app:frames(20)
	local cosmos = app:tree("#rail")
	expect(cosmos:find('button "Sketch the API"', 1, true) ~= nil).to_be(true)
	expect(cosmos:find('button "First in Cosmos"', 1, true) ~= nil).to_be(true)
	expect(cosmos:find("Child of Fix the build", 1, true) ~= nil).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("Projects view P2: a child kept visible in a folded group names its parent", function()
	local app = open("child_asks_in_atlas")
	-- (Open, it stands under its parent, which says so.)
	expect_under(app, with(ATLAS, "Asks in Atlas"), "Write the docs", "Asks in Atlas")
	expect(second(app, "Asks in Atlas"):find("Child of", 1, true)).to_be_nil()
	-- Atlas folded: Write the docs (idle) goes, Asks in Atlas (waiting) stays,
	-- on its own, so it names its parent.
	app:click(`{SIDE} >> role:button "Atlas"`)
	app:frames(40)
	expect(shows(app, "Write the docs")).to_be(false)
	expect(shows(app, "Asks in Atlas")).to_be(true)
	expect(second(app, "Asks in Atlas")).to_be("Child of Write the docs")
	expect(app:error()).to_be_nil()
end)

test("Projects view P2: a child of a child stands flat and names its parent", function()
	local app = open("child_in_cosmos", "grandchild_in_cosmos")
	-- Sketch the API (a child itself) nests nothing: Grand child stands on
	-- its own, so it names its parent, not standing under it.
	expect(shows(app, "Grand child")).to_be(true)
	expect(second(app, "Grand child"):find("Child of Sketch the API", 1, true) ~= nil).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("Projects view classes: .session-title on every row, nested and after opening N done, in its session's context", function()
	-- (Atlas's three children, seen and idle, are folded behind "3 done":
	-- their rows and class there once it's opened, nested across projects
	-- and devices; Tidy the tests behind Show 1 more, likewise.)
	local app = launch(false, "child_in_cosmos", "child_on_box", "child_loose")
	local titles = { "Fix the build", "Write the docs", "Tidy the tests", "Ship the release", "Answer the review", "First in Cosmos" }
	local function each(list: { string })
		for _, title in list do
			expect(`{title}: {app:count(`{SIDE} >> role:button "{title}" >> .session-title`)}`).to_be(`{title}: 1`)
		end
		expect(app:count(`{SIDE} >> .session-title`)).to_be(#list)
	end
	each(titles)
	expect(app:count(`{SIDE} >> role:button "Sketch the API" >> .session-title`)).to_be(0)
	app:click(`{SIDE} >> role:button "3 done"`)
	app:frames(50)
	-- (Open, the three take Atlas's first five: Tidy the tests is behind
	-- Show 1 more.)
	table.remove(titles, 3)
	for _, kid in { "Sketch the API", "Probe the box", "Loose end" } do
		table.insert(titles, kid)
	end
	each(titles)
	app:click(`{SIDE} >> role:button "Show 1 more"`)
	app:frames(50)
	table.insert(titles, "Tidy the tests")
	each(titles)
	expect(app:error()).to_be_nil()
end)

test("Projects view classes: .group-pager on a group paged past five", function()
	local app = open("crowd_atlas_with_child")
	-- Atlas pages past its first five: the pager is the group's own row,
	-- saying how many it holds back, and is still the one as it moves on.
	expect(app:count(`{SIDE} >> .group-pager`)).to_be(1)
	expect(app:tree(`{SIDE} >> .group-pager`):find('button "Show 5 more"', 1, true) ~= nil).to_be(true)
	app:click(`{SIDE} >> role:button "Show 5 more"`)
	app:frames(50)
	expect(app:count(`{SIDE} >> .group-pager`)).to_be(1)
	expect(app:tree(`{SIDE} >> .group-pager`):find('button "Show less"', 1, true) ~= nil).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("Projects view classes: .section-header on a hand section holding a nested child", function()
	local app = open("child_in_cosmos")
	change(app, function(now)
		now.places.sections = { { id = "sec1", name = "Work", sessions = { "a1", "k1" } } }
	end)
	expect(app:has(`{SIDE} >> .section-header >> "Work"`)).to_be(true)
	local labels = { "Fix the build", "Sketch the API", "Atlas", "Write the docs" }
	expect(names(seq(app, labels))).to_be("Fix the build,Sketch the API,Atlas,Write the docs")
	expect_under(app, { "Fix the build", "Sketch the API", "Atlas" }, "Fix the build", "Sketch the API")
	expect(app:has(`{SIDE} >> role:button "Fold child sessions"`)).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("Activity unchanged: a cross-project child nests on its parent's shelf", function()
	local app = open("child_in_cosmos")
	app:set_state(ACTIVITY, true)
	-- (Fix the build quiet, so on the list with its child, not on Working.)
	change(app, function(now)
		for _, c in now.chats do
			if c.id == "a1" then
				c.status = nil
			end
		end
	end)
	app:frames(40)
	expect_under(app, { "Fix the build", "Sketch the API", "Write the docs", "First in Cosmos" }, "Fix the build", "Sketch the API")
	expect(second(app, "Sketch the API")).to_be("Cosmos · MacBook Pro")
	expect(app:has(`{SIDE} >> role:button "Fold child sessions"`)).to_be(true)
	expect(app:error()).to_be_nil()
end)
