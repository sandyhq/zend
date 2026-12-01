-- The sidebar of the shell (its data and stubs from ui/shell_fixture.luau,
-- as it is) on its own, made and dropped again by commands: what tests/
-- sidebar_projects_view.test.luau drives (the Projects view, P1: the header
-- button's choice is Activity's, kept across a sidebar made again).

local _shell = require("./shell_fixture")
local sidebar = require("@app/screens/shell/sidebar")

local alive = ui.state("pv_sidebar_alive", true)
ui.command { id = "sidebar_drop", title = "Fixture: drop the sidebar", menu = "Fixture", run = function()
	alive:set(false)
end }
ui.command { id = "sidebar_make", title = "Fixture: make the sidebar again", menu = "Fixture", run = function()
	alive:set(true)
end }

return ui.row {
	w_full = true,
	h_full = true,
	ui.column {
		id = "host",
		w = 300,
		h_full = true,
		ui.show(function(): boolean
			return alive:get()
		end, function(): Node
			return sidebar.Sidebar { collapsed = ui.state("pv_sidebar_collapsed", false) :: any }
		end),
	},
}
