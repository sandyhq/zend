-- The Projects view's button: one button in the sidebar header switches
-- Activity and Projects and back, the choice is kept (it is Activity's own,
-- `shell_sidebar_activity`), and the view menu's Activity row still works,
-- both setting the same state. On the shell in ui/shell_fixture.luau, the
-- remount on ui/sidebar_projects_view_fixture.luau.

local SIDE = "#shell-sidebar"
local ON = "screens/shell/activity.luau::shell_sidebar_activity"
local BUTTON = `{SIDE} >> role:button "Projects view"`

local function open(activity: boolean): any
	local app = mount("shell_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:set_state(ON, activity)
	app:frames(40)
	return app
end
local function shows(app: any, label: string): boolean
	return app:tree(SIDE):find(` button "{label}`, 1, true) ~= nil
end
-- The menu's Activity row: checked or not.
local function row_checked(app: any): boolean
	app:click(`{SIDE} >> role:button "Sidebar view options"`)
	app:frames(40)
	local line = app:tree('role:checkbox "Activity"')
	local checked = line:find("checked", 1, true) ~= nil and not line:find("unchecked", 1, true)
	return checked
end

test("Projects view P1: the header button switches to Projects and back", function()
	local app = open(true)
	expect(app:has(BUTTON)).to_be(true)
	-- Activity: its shelves, no project groups.
	expect(shows(app, "Working 1")).to_be(true)
	expect(shows(app, "Atlas")).to_be(false)
	app:click(BUTTON)
	app:frames(60)
	expect(app:state(ON)).to_be(false)
	expect(shows(app, "Atlas")).to_be(true)
	expect(shows(app, "Borealis")).to_be(true)
	expect(shows(app, "Working 1")).to_be(false)
	expect(shows(app, "Archived 1")).to_be(false)
	app:click(BUTTON)
	app:frames(60)
	expect(app:state(ON)).to_be(true)
	expect(shows(app, "Working 1")).to_be(true)
	expect(shows(app, "Atlas")).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("Projects view P1: the choice survives a remount", function()
	local app = mount("sidebar_projects_view_fixture.luau")
	app:resize(1200, 900)
	app:frames(30)
	app:set_state(ON, true)
	app:frames(40)
	app:click(BUTTON)
	app:frames(60)
	expect(app:state(ON)).to_be(false)
	-- The sidebar dropped and made again: Projects still.
	app:command("sidebar_drop")
	app:frames(40)
	expect(app:has(BUTTON)).to_be(false)
	app:command("sidebar_make")
	app:frames(60)
	expect(app:has(BUTTON)).to_be(true)
	expect(app:state(ON)).to_be(false)
	expect(shows(app, "Atlas")).to_be(true)
	expect(shows(app, "Working 1")).to_be(false)
	-- And Activity, once it is the last choice.
	app:click(BUTTON)
	app:frames(60)
	app:command("sidebar_drop")
	app:frames(40)
	app:command("sidebar_make")
	app:frames(60)
	expect(app:state(ON)).to_be(true)
	expect(shows(app, "Working 1")).to_be(true)
	expect(shows(app, "Atlas")).to_be(false)
	expect(app:error()).to_be_nil()
end)

test("Projects view P1: the view menu row and the button show and set the same state", function()
	local app = open(false)
	-- Projects: the row unchecked; the row sets Activity.
	expect(row_checked(app)).to_be(false)
	app:click('role:checkbox "Activity"')
	app:frames(60)
	expect(app:state(ON)).to_be(true)
	expect(shows(app, "Working 1")).to_be(true)
	-- The button sets Projects; the row shows it, then Activity again.
	app:click(BUTTON)
	app:frames(60)
	expect(app:state(ON)).to_be(false)
	expect(row_checked(app)).to_be(false)
	app:click('role:checkbox "Activity"')
	app:frames(60)
	expect(app:state(ON)).to_be(true)
	expect(row_checked(app)).to_be(true)
	app:key("Escape")
	app:frames(40)
	app:click(BUTTON)
	app:frames(60)
	expect(app:state(ON)).to_be(false)
	expect(shows(app, "Atlas")).to_be(true)
	expect(app:error()).to_be_nil()
end)
