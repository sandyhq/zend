-- The Projects view's P8: in regular density a row whose folder isn't its
-- own project's names that folder (its last segment) on its second line,
-- before the branch; a child standing flat keeps its branch beside "Child
-- of …"; compact rows show the folder only on a second line they already
-- have; Activity's rows name no folder. On the shell in
-- ui/sidebar_projects_folder_fixture.luau.

local SIDE = "#shell-sidebar"
local K = "screens/shell/sidebar.luau::"
local ACTIVITY = "screens/shell/activity.luau::shell_sidebar_activity"

local function open(compact: boolean, ...: string): any
	local app = mount("sidebar_projects_folder_fixture.luau")
	app:resize(1200, 1000)
	app:frames(30)
	app:set_state(K .. "shell_sidebar_compact", compact)
	app:frames(20)
	for _, c in { ... } do
		app:command(c)
		app:frames(20)
	end
	app:frames(30)
	return app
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

test("Projects view P8: a row in another folder than its project's names that folder", function()
	local app = open(false, "folders")
	-- A worktree, and a subfolder: the last segment, before the branch.
	expect(second(app, "Fix the build")).to_be("MacBook Pro · fix-build · fix/build")
	expect(second(app, "Tidy the tests")).to_be("MacBook Pro · site")
	expect(app:error()).to_be_nil()
end)

test("Projects view P8: a row in its project's folder says nothing more", function()
	local app = open(false, "folders")
	-- (Atlas's folder with a trailing slash; Borealis's own.)
	expect(second(app, "Write the docs")).to_be("MacBook Pro · docs")
	expect(second(app, "Answer the review")).to_be("devbox")
	-- (No folder known: as before.)
	expect(second(app, "Ship the release")).to_be("devbox")
	expect(app:error()).to_be_nil()
end)

test("Projects view P8: a flat child keeps its branch beside child of", function()
	local app = open(false, "folders", "flat_kid", "home_kid")
	app:set_state(K .. "shell_sidebar_nest_children", false)
	app:frames(40)
	expect(second(app, "Flat kid")).to_be("Child of Write the docs · kid · kid/branch")
	-- (In its project's folder: no folder, the branch alone follows.)
	expect(second(app, "Home kid")).to_be("Child of Write the docs · home/branch")
	expect(app:error()).to_be_nil()
end)

test("Projects view P8: compact rows show the folder only on a second line they already have", function()
	local app = open(true, "folders", "flat_kid")
	app:set_state(K .. "shell_sidebar_nest_children", false)
	app:frames(40)
	-- (No second line in compact: the folder isn't added one.)
	expect(second(app, "Fix the build")).to_be("")
	expect(second(app, "Tidy the tests")).to_be("")
	-- (A child's line is there in compact: it carries the folder.)
	expect(second(app, "Flat kid")).to_be("Child of Write the docs · kid · kid/branch")
	expect(app:error()).to_be_nil()
end)

test("Projects view P8: an archived row names its folder too", function()
	local app = open(false, "folders", "archived_folders")
	app:set_state(K .. "shell_sidebar_show_archived", true)
	app:frames(40)
	expect(second(app, "Old experiment")).to_be("MacBook Pro · old-experiment")
	-- (In its project's folder: nothing more.)
	expect(second(app, "Old sketch")).to_be("MacBook Pro")
	expect(app:error()).to_be_nil()
end)

test("Activity unchanged: rows name no worktree folder", function()
	local app = open(false, "folders", "flat_kid", "idle_worktree")
	app:set_state(ACTIVITY, true)
	app:frames(60)
	-- (The idle chats stand in the list: their lines, beside the Projects
	-- view's, which name "site" and "wt-idle".)
	local worktree = second(app, "Idle worktree")
	expect(worktree:find("idle/branch", 1, true) ~= nil).to_be(true)
	expect(worktree:find("wt-idle", 1, true)).to_be_nil()
	local subfolder = second(app, "Tidy the tests")
	expect(subfolder:find("site", 1, true)).to_be_nil()
	expect(app:error()).to_be_nil()
end)
