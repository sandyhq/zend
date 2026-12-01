-- The Projects view (Activity off, the sidebar grouped), on what a chat is
-- in: each project's header counts its own chats that wait on you, failed,
-- finished unseen or woke (P4); an asleep chat's row counts down to its wake
-- and a woken one wears the alarm, with none of Activity's shelves or
-- auto-archive (P5); a parent's seen and idle children fold behind "N done"
-- (P7), where Activity lists them all. On the shell in
-- ui/sidebar_projects_status_fixture.luau.

local SIDE = "#shell-sidebar"
local K = "screens/shell/sidebar.luau::"
local ACTIVITY = "screens/shell/activity.luau::shell_sidebar_activity"
local ARCHIVE_AFTER = "screens/shell/activity.luau::activity_archive_after"

local function open(...: string): any
	local app = mount("sidebar_projects_status_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	-- (Regular density: the rows' second lines.)
	app:set_state(K .. "shell_sidebar_compact", false)
	app:frames(20)
	for _, c in { ... } do
		app:command(c)
		app:frames(20)
	end
	app:frames(30)
	return app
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
local function shows(app: any, label: string): boolean
	for _, r in rows(app) do
		if r.label == label then
			return true
		end
	end
	return false
end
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
-- Real time passing (the view's timers run on it).
local function wait_ms(app: any, ms: number)
	app:wait('"never shown, only waited past"', { timeout_ms = ms })
	app:frames(40)
end

-- A project header's counts, by what each says (its tooltip: a state's
-- name), and its node's id as the tree shows it.
local KIND_OF: { [string]: string } = { ["Awaiting Input"] = "waits", ["Failed"] = "failed", ["Completed"] = "done", ["Woke from sleep"] = "woke" }
type Counts = { waits: number, failed: number, done: number, woke: number }
local function counts(app: any, header: string): (Counts, string)
	local out: Counts = { waits = 0, failed = 0, done = 0, woke = 0 }
	local kind: string? = nil
	local id = ""
	for line in app:tree(`{SIDE} >> role:button "{header}"`):gmatch("[^\n]+") do
		local node = line:match("^%s*@(%d+) button")
		if node and id == "" then
			id = node
		end
		local label = line:match('^%s*@%d+ "([^"]+)"')
		if label then
			kind = if KIND_OF[label] and not line:find(" hidden", 1, true) then KIND_OF[label] else nil
		elseif kind then
			local n = line:match(' text "(%d+)"')
			if n then
				(out :: any)[kind :: string] = tonumber(n)
				kind = nil
			end
		end
	end
	return out, id
end
local function says(c: Counts): string
	return `waits {c.waits} failed {c.failed} done {c.done} woke {c.woke}`
end

-- The corner of a session's row: its time or its state, as words.
local function corner(app: any, title: string): string
	local out = {}
	for line in app:tree(`{SIDE} >> role:button "{title}"`):gmatch("[^\n]+") do
		local words = line:match(' text "(%d+[smhdw])"') or line:match(' text "(now)"') or line:match('^%s*@%d+ "([^"]+)"')
		if words and not line:find(" hidden", 1, true) and words ~= title and words ~= "Fold child sessions" then
			table.insert(out, words)
		end
	end
	return table.concat(out, ",")
end

test("Projects view P4: each project header counts waits, failed, done-unseen and woke, open and folded", function()
	local app = open("mixed_states")
	-- Open: Atlas two waiting (an input, an approval), two failed (a failure,
	-- a limit), one finished unseen, one woken; Borealis the one waiting.
	expect(says((counts(app, "Atlas")))).to_be("waits 2 failed 2 done 1 woke 1")
	expect(says((counts(app, "Borealis")))).to_be("waits 1 failed 0 done 0 woke 0")
	-- Folded: the same, its rows gone but those in a state.
	app:click(`{SIDE} >> role:button "Atlas"`)
	app:frames(60)
	app:click(`{SIDE} >> role:button "Borealis"`)
	app:frames(60)
	expect(says((counts(app, "Atlas")))).to_be("waits 2 failed 2 done 1 woke 1")
	expect(says((counts(app, "Borealis")))).to_be("waits 1 failed 0 done 0 woke 0")
	expect(app:error()).to_be_nil()
end)

test("Projects view P4: a child counts in its own project, not its parent's", function()
	local app = open("cosmos_child_asks")
	-- Sketch the API (Cosmos's) stands under Fix the build in Atlas, waiting
	-- on you: Cosmos's header counts it, Atlas's doesn't.
	local list = seq(app, { "Atlas", "Fix the build", "Sketch the API", "Write the docs", "Borealis", "Cosmos", "First in Cosmos" })
	local i, _ = at(list, "Fix the build")
	local j, _ = at(list, "Sketch the API")
	local k, _ = at(list, "Write the docs")
	expect(i < j and j < k).to_be(true)
	expect(says((counts(app, "Cosmos")))).to_be("waits 1 failed 0 done 0 woke 0")
	expect(says((counts(app, "Atlas")))).to_be("waits 0 failed 0 done 0 woke 0")
	expect(app:error()).to_be_nil()
end)

test("Projects view P4: a project whose only chat stands under a parent elsewhere keeps its header and counts", function()
	local app = open("cosmos_only_child_asks")
	-- Sketch the API is all Cosmos has, standing under Fix the build in
	-- Atlas and waiting on you: Cosmos keeps its header, with the count.
	expect(shows(app, "Cosmos")).to_be(true)
	expect(says((counts(app, "Cosmos")))).to_be("waits 1 failed 0 done 0 woke 0")
	expect(says((counts(app, "Atlas")))).to_be("waits 0 failed 0 done 0 woke 0")
	local list = seq(app, { "Atlas", "Fix the build", "Sketch the API", "Write the docs", "Cosmos" })
	local i, _ = at(list, "Fix the build")
	local j, _ = at(list, "Sketch the API")
	local k, _ = at(list, "Write the docs")
	expect(i < j and j < k).to_be(true)
	-- (Folded, the header still counts it.)
	app:click(`{SIDE} >> role:button "Cosmos"`)
	app:frames(60)
	expect(says((counts(app, "Cosmos")))).to_be("waits 1 failed 0 done 0 woke 0")
	expect(app:error()).to_be_nil()
end)

test("Projects view P4: a pinned or hand-sectioned chat counts in its own project's header", function()
	local app = open("cosmos_child_asks")
	expect(says((counts(app, "Cosmos")))).to_be("waits 1 failed 0 done 0 woke 0")
	-- Pinned: out of its group's rows, still its project's chat.
	change(app, function(now)
		now.places.pinned = { "k1" }
	end)
	expect(says((counts(app, "Cosmos")))).to_be("waits 1 failed 0 done 0 woke 0")
	expect(says((counts(app, "Atlas")))).to_be("waits 0 failed 0 done 0 woke 0")
	-- In a section of yours.
	change(app, function(now)
		now.places.pinned = {}
		now.places.sections = { { id = "sec1", name = "Work", sessions = { "k1" } } }
	end)
	expect(says((counts(app, "Cosmos")))).to_be("waits 1 failed 0 done 0 woke 0")
	expect(app:error()).to_be_nil()
end)

test("Projects view P4: the counts follow a status change in place", function()
	local app = open("mixed_states")
	local before, id = counts(app, "Atlas")
	expect(says(before)).to_be("waits 2 failed 2 done 1 woke 1")
	-- Fix the build asks (a third waiting), the failed one is looked at.
	change(app, function(now)
		for _, c in now.chats do
			if c.id == "a1" then
				c.status = "input"
			elseif c.id == "m1" then
				c.status = nil
			end
		end
	end)
	local after, id_after = counts(app, "Atlas")
	expect(says(after)).to_be("waits 3 failed 1 done 1 woke 1")
	-- (The same header node, not one made again.)
	expect(id_after).to_be(id)
	expect(app:error()).to_be_nil()
end)

test("Projects view P5: an asleep row counts down to its wake, and the count advances", function()
	local app = open()
	-- Write the docs wakes in about a minute and a half.
	change(app, function(now)
		for _, c in now.chats do
			if c.id == "a2" then
				c.sleep_until = os.time() + 90
			end
		end
	end)
	expect(app:has(`{SIDE} >> role:button "Write the docs"`)).to_be(true)
	expect(corner(app, "Write the docs")).to_be("2m")
	-- (No shelf: it stays in its project.)
	expect(shows(app, "Asleep 1")).to_be(false)
	-- A minute on (the view's beat): under a minute left.
	wait_ms(app, 64000)
	expect(corner(app, "Write the docs")).to_be("1m")
	expect(app:error()).to_be_nil()
end)

test("Projects view P5: a sleeping chat stays where it last moved, the wake is for show", function()
	local app = open()
	local labels = { "Atlas", "Fix the build", "Write the docs", "Tidy the tests" }
	expect(names(seq(app, labels))).to_be("Atlas,Fix the build,Write the docs,Tidy the tests")
	-- Tidy the tests last moved two hours ago, and wakes in two minutes: it
	-- shows the countdown, and stays last (by when it moved).
	app:command("tidy_asleep_soon")
	app:frames(40)
	expect(corner(app, "Tidy the tests")).to_be("2m")
	expect(names(seq(app, labels))).to_be("Atlas,Fix the build,Write the docs,Tidy the tests")
	expect(app:error()).to_be_nil()
end)

test("Projects view P5: an asleep row with a state counts down beside the state", function()
	local app = open("docs_asleep_done")
	-- Write the docs finished unseen and wakes in 45 minutes: both show.
	local says_now = corner(app, "Write the docs")
	expect(`{says_now}: {says_now:find("45m", 1, true) ~= nil}`).to_be(`{says_now}: true`)
	expect(`{says_now}: {says_now:find("Completed", 1, true) ~= nil}`).to_be(`{says_now}: true`)
	expect(app:error()).to_be_nil()
end)

test("Projects view P5: a woken chat wears the alarm in place of the countdown", function()
	local app = open("docs_asleep")
	expect(corner(app, "Write the docs")).to_be("45m")
	change(app, function(now)
		for _, c in now.chats do
			if c.id == "a2" then
				c.sleep_until = nil
				c.woke = os.time()
			end
		end
	end)
	expect(corner(app, "Write the docs")).to_be("Woke from sleep")
	-- (In its group still, and counted in its header.)
	expect(says((counts(app, "Atlas")))).to_be("waits 0 failed 0 done 0 woke 1")
	expect(app:error()).to_be_nil()
end)

test("Projects view P5: no Working or Asleep shelf and no auto-archive in Projects mode", function()
	local app = open("docs_asleep")
	-- Fix the build is working, Write the docs asleep: both in Atlas.
	expect(shows(app, "Working 1")).to_be(false)
	expect(shows(app, "Asleep 1")).to_be(false)
	expect(shows(app, "Fix the build")).to_be(true)
	expect(shows(app, "Write the docs")).to_be(true)
	-- Answer the review last moved a day ago (to the second: past it a
	-- moment on); with the days set, Projects archives nothing.
	wait_ms(app, 1100)
	app:set_state(ARCHIVE_AFTER, 1)
	wait_ms(app, 400)
	expect(shows(app, "Answer the review")).to_be(true)
	-- (Control: Activity, with the same days, archives it.)
	app:set_state(ACTIVITY, true)
	wait_ms(app, 400)
	expect(shows(app, "Answer the review")).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("Projects view P7: a parent's seen and idle children fold behind N done", function()
	local app = open("three_seen_kids")
	local labels = { "Atlas", "Fix the build", "Write the docs", "Seen one", "Seen two", "Seen three", "3 done", "Tidy the tests" }
	-- One row, after its parent; the three out of the list; the sixth of
	-- Atlas's rows still in its first five (the folded take no place).
	expect(names(seq(app, labels))).to_be("Atlas,Fix the build,Write the docs,3 done,Tidy the tests")
	local list = seq(app, labels)
	local _, parent = at(list, "Write the docs")
	local _, done = at(list, "3 done")
	expect(done ~= nil and parent ~= nil and (done :: Row).lead > (parent :: Row).lead).to_be(true)
	expect(app:has(`{SIDE} >> role:button "Seen one"`)).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("Projects view P7: a parent with one seen child lists it, no N done row", function()
	local app = open("one_seen_kid")
	local labels = { "Fix the build", "Write the docs", "Seen one", "1 done", "Tidy the tests" }
	expect(names(seq(app, labels))).to_be("Fix the build,Write the docs,Seen one,Tidy the tests")
	local list = seq(app, labels)
	local _, parent = at(list, "Write the docs")
	local _, kid = at(list, "Seen one")
	expect(kid ~= nil and parent ~= nil and (kid :: Row).lead > (parent :: Row).lead).to_be(true)
	-- A second and third: the three fold.
	app:command("two_more_seen_kids")
	app:frames(40)
	expect(shows(app, "Seen one")).to_be(false)
	expect(shows(app, "3 done")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("Projects view P7: N done opens and closes the folded children", function()
	local app = open("three_seen_kids")
	local labels = { "Fix the build", "Write the docs", "Seen one", "Seen two", "Seen three", "3 done", "Tidy the tests" }
	app:click(`{SIDE} >> role:button "3 done"`)
	app:frames(60)
	-- Under their parent, one step in, the row after them.
	local list = seq(app, labels)
	local _, parent = at(list, "Write the docs")
	local p = (parent :: Row)
	local first = at(list, "Write the docs")
	expect(names(list):sub(1, #"Fix the build,Write the docs,")).to_be("Fix the build,Write the docs,")
	for _, kid in { "Seen one", "Seen two", "Seen three" } do
		local i, row = at(list, kid)
		expect(`{kid} after its parent: {i > first}`).to_be(`{kid} after its parent: true`)
		expect(`{kid} indented: {(row :: Row).lead > p.lead}`).to_be(`{kid} indented: true`)
	end
	local last_kid = math.max((at(list, "Seen one")), (at(list, "Seen two")), (at(list, "Seen three")))
	expect(at(list, "3 done") > last_kid).to_be(true)
	-- (Open, the three take Atlas's first five: Tidy the tests is behind
	-- Show 1 more.)
	expect(at(list, "Tidy the tests")).to_be(0)
	expect(shows(app, "Show 1 more")).to_be(true)
	-- Folded again.
	app:click(`{SIDE} >> role:button "3 done"`)
	app:frames(60)
	expect(names(seq(app, labels))).to_be("Fix the build,Write the docs,3 done,Tidy the tests")
	expect(app:error()).to_be_nil()
end)

test("Projects view P7: working, waiting, needs-you, failed, done-unseen and woke children stay listed", function()
	local app = open("three_seen_kids", "kids_in_states")
	local states = { "Kid working", "Kid waiting", "Kid input", "Kid approval", "Kid failed", "Kid limited", "Kid finished", "Kid woke" }
	local labels = { "Write the docs", "Seen one", "3 done", "Tidy the tests" }
	for _, s in states do
		table.insert(labels, s)
	end
	local list = seq(app, labels)
	local i, parent = at(list, "Write the docs")
	for _, s in states do
		local j, row = at(list, s)
		expect(`{s} listed under its parent: {j > i and row ~= nil and (row :: Row).lead > (parent :: Row).lead}`).to_be(`{s} listed under its parent: true`)
	end
	-- The seen ones stay folded, beside them.
	expect(shows(app, "Seen one")).to_be(false)
	expect(shows(app, "3 done")).to_be(true)
	-- (A chat asleep is not done either.)
	change(app, function(now)
		for _, c in now.chats do
			if c.id == "d1" then
				c.sleep_until = os.time() + 3600
			end
		end
	end)
	expect(shows(app, "Seen one")).to_be(true)
	expect(shows(app, "2 done")).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("Projects view classes: .empty-projects with no projects", function()
	-- No project without a session: no such place. With two (every session
	-- archived), the one row folding them.
	local app = open()
	expect(app:count(`{SIDE} >> .empty-projects`)).to_be(0)
	app:command("empty_projects")
	app:frames(40)
	expect(app:count(`{SIDE} >> .empty-projects`)).to_be(1)
	-- (It is that row itself.)
	expect(app:tree(`{SIDE} >> .empty-projects`):find('button "2 empty projects"', 1, true) ~= nil).to_be(true)
	expect(app:error()).to_be_nil()
end)

test("Activity unchanged: a parent's done children all list, no N done", function()
	local app = open("three_seen_kids")
	app:set_state(ACTIVITY, true)
	app:frames(60)
	for _, kid in { "Seen one", "Seen two", "Seen three" } do
		expect(`{kid}: {shows(app, kid)}`).to_be(`{kid}: true`)
	end
	expect(shows(app, "3 done")).to_be(false)
	expect(app:has(`{SIDE} >> role:button "Fold child sessions"`)).to_be(true)
	expect(app:error()).to_be_nil()
end)
