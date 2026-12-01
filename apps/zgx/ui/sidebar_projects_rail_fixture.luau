-- The design system's sidebar, open (#wide) and as its rail (#rail), with a
-- child session in another project than its parent's (Sketch the API, in
-- Cosmos, started from Fix the build in Atlas), for tests/
-- sidebar_projects_nesting.test.luau: the open list stands it under its
-- parent, the rail lists each group's own sessions as before (P2). As
-- ui/sidebar_fixture.luau, which stays as it is.

ui.theme.strict("warn")
local ds = require("@ds")
ds.setup()

local places = ui.state("test_rail_places", { pinned = {}, sections = {} } :: any)
local selected = ui.state("test_rail_selected", nil :: string?)
local organize = ui.state("test_rail_organize", { "project" } :: any)

local projects = {
	{
		id = "atlas",
		name = "Atlas",
		hue = "violet",
		sessions = {
			{ id = "a1", title = "Fix the build", status = "working", time = "5m", device = "Mac" },
			{ id = "a2", title = "Write the docs", time = "1h", device = "Mac" },
		},
	},
	{
		id = "cosmos",
		name = "Cosmos",
		hue = "blue",
		sessions = {
			{ id = "k1", title = "Sketch the API", time = "10m", device = "Mac", parent = "a1", parent_title = "Fix the build" },
			{ id = "q1", title = "First in Cosmos", time = "4h", device = "Mac" },
		},
	},
}

local function sidebar(rail: boolean): Node
	return ds.Sidebar {
		compact = ui.state(`test_rail_compact_{rail}`, false),
		collapsed = ui.state(`test_rail_collapsed_{rail}`, rail),
		island = rail,
		selected = selected,
		places = places,
		organize = organize,
		projects = projects :: any,
		here = "Mac",
	}
end

return ui.row {
	w_full = true,
	h_full = true,
	ui.column { id = "wide", w = 280, h_full = true, sidebar(false) },
	ui.column { id = "rail", w = 80, h_full = true, sidebar(true) },
}
