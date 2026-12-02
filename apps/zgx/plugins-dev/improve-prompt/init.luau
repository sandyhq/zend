--!strict
local zend = require("./zend")("improve-prompt")
local Button = require("@ds/button")
local Icon = require("@ds/icon")

-- Improve prompt: a row in the composer's Functions panel (the slot
-- "zend.composer.functions" of a template that has one) rewrites the draft
-- with the chat's own context: Zend forks the chat hidden, asks it, and
-- keeps nothing. The result is a strip above the composer (the slot
-- "zend.composer.above") with the original and the improved text:
-- Accept replaces the draft (one Ctrl+Z step), Undo puts the original back.
--
-- Only a local Pi chat has the row (the engine says why not otherwise). The
-- result belongs to the chat the window showed and the exact draft it was
-- asked for: another chat or an edited draft offers no Accept. It is kept
-- in memory (ui.state), not in zend.store: nothing to persist.

local MAX_BYTES = 20000

type Job = {
	id: number,
	chat: string,
	draft: string,
	phase: "running" | "done" | "failed" | "accepted",
	improved: string?,
	error: string?,
	-- Accepted, and the box now holds the improved text (Undo is offered
	-- until it holds anything else).
	applied: boolean,
}

local job = ui.state("job", nil :: Job?)
local shown = ui.shared("zend.page_session", nil :: any)
local seq = 0
-- The height of what the strip takes over the composer (the app's, a plugin
-- with "ui.add" writes it): 0 with no strip.
local room = ui.shared("zend.composer.above_h", 0)
-- (The strip's node is gone with the job: its size isn't heard of again.)
ui.effect(function()
	if job:get() == nil and room:peek() ~= 0 then
		room:set(0)
	end
end)

local function with(j: Job, fields: { [string]: any }): Job
	local out: any = table.clone(j)
	for k, v in fields do
		out[k] = v
	end
	return out :: Job
end

-- "<reason>: <words>" of a refusal, as its words.
local function words(err: any): string
	local text = tostring(err)
	return string.match(text, "^[%a_]+: (.*)$") or text
end

local function blank(text: string): boolean
	return string.match(text, "^%s*$") ~= nil
end

local function start(chat: string, draft: string)
	seq += 1
	local mine = seq
	job:set({ id = mine, chat = chat, draft = draft, phase = "running", applied = false })
	zend.improve_prompt({ chat = chat, draft = draft }):after(function(text: any)
		local j = job:peek()
		if j == nil or j.id ~= mine then
			return
		end
		if type(text) == "string" and not blank(text) then
			job:set(with(j, { phase = "done", improved = text }))
		else
			job:set(with(j, { phase = "failed", error = "The chat sent back no text" }))
		end
	end, function(err: any)
		local j = job:peek()
		if j ~= nil and j.id == mine then
			job:set(with(j, { phase = "failed", error = words(err) }))
		end
	end)
end

-- Whether a finished result may still replace the draft: asked for this
-- chat, and for this very draft.
local function fresh(j: Job): boolean
	return j.chat == shown:get() and j.draft == zend.draft()
end

-- Accepted: Undo is offered while the box holds the improved text in that
-- chat; once it holds anything else (an edit, another chat) the strip goes.
ui.effect(function()
	local j = job:get()
	local draft = zend.draft()
	local chat = shown:get()
	if j == nil or j.phase ~= "accepted" then
		return
	end
	if chat == j.chat and draft == j.improved then
		if not j.applied then
			ui.after(0, function()
				local now = job:peek()
				if now ~= nil and now.id == j.id and now.phase == "accepted" then
					job:set(with(now, { applied = true }))
				end
			end)
		end
	elseif j.applied then
		ui.after(0, function()
			local now = job:peek()
			if now ~= nil and now.id == j.id and now.phase == "accepted" then
				job:set(nil)
			end
		end)
	end
end)

local function quiet(text: string | (() -> string), id: string?): Node
	return ui.text { id = id, text, text_size = "$font.size.sm", color = "$text.tertiary" }
end

-- The job's text field `key`, followed as the job changes.
local function field(key: string): () -> string
	return function(): string
		local j: any = job:get()
		return if j ~= nil then tostring(j[key] or "") else ""
	end
end

local function phase(): string
	local j = job:get()
	return if j ~= nil then j.phase else "none"
end

-- A text in a box of its own that scrolls past 160 px: all of it can be
-- read before Accept.
local CAP = 160
local function body(label: string, id: string, key: string): Node
	-- Its text's own height (a scroll box is otherwise as tall as its cap),
	-- up to the cap.
	local tall = ui.state("tall_" .. key, 0)
	return ui.column {
		w_full = true,
		gap = "$space.1",
		quiet(label),
		ui.scroll {
			id = id .. "-scroll",
			w_full = true,
			h = function(): number
				return math.max(1, math.min(tall:get(), CAP))
			end,
			overscroll = "contain",
			fade = { 8, 8 },
			fade_overflow = true,
			ui.column {
				id = id .. "-body",
				w_full = true,
				shrink = 0,
				on_resize = function(size: { w: number, h: number })
					if math.abs(tall:peek() - size.h) >= 1 then
						tall:set(size.h)
					end
				end,
				ui.text {
					id = id,
					field(key),
					w_full = true,
					wrap = true,
					text_size = "$font.size.md",
					color = "$text.primary",
				},
			},
		},
	}
end

-- The strip's one way out: it drops the job (and stops one running).
local function leave(label: string, tone: "secondary" | "ghost"): Node
	return Button {
		label,
		id = "improve-discard",
		size = "sm",
		tone = tone,
		on_click = function()
			local now = job:peek()
			if now ~= nil and now.phase == "running" then
				zend.improve_prompt_cancel({ chat = now.chat })
			end
			job:set(nil)
		end,
	}
end

local function strip(): Node
	local function accept(): Node
		return Button {
		"Accept",
		id = "improve-accept",
		size = "sm",
		on_click = function()
			local now = job:peek()
			if now ~= nil and now.phase == "done" and now.improved ~= nil and fresh(now) then
				zend.compose_replace(now.improved)
				job:set(with(now, { phase = "accepted", applied = false }))
			end
		end,
	}
	end
	local function undo(): Node
		return Button {
		"Undo",
		id = "improve-undo",
		size = "sm",
		tone = "secondary",
		on_click = function()
			local now = job:peek()
			if now ~= nil and now.phase == "accepted" and now.applied and now.improved ~= nil then
				zend.compose_replace(now.draft)
				job:set(nil)
			end
		end,
	}
	end
	return ui.show(function(): boolean
		return job:get() ~= nil
	end, ui.div {
		w_full = true,
		pb = "$space.2",
		-- The height the strip takes, its gap under it too: the chat keeps its
		-- transcript clear of it (the composer's dock doesn't count what a
		-- slot holds), and takes it back as the strip goes.
		on_resize = function(size: { w: number, h: number })
			room:set(size.h)
		end,
		ui.column {
		id = "improve-strip",
		w_full = true,
		gap = "$space.2",
		p = "$space.3",
		rounded = "$radius.lg",
		-- Solid, whether the window is frosted or not: it sits over the
		-- transcript's end and what shows through would mix into its text.
		bg = "$zend.menu.solid",
		border = 1,
		border_color = "$border.subtle",
		ui.switch(phase, {
			running = function(): Node
				return ui.row {
				w_full = true,
				items = "center",
				gap = "$space.3",
				ui.div { grow = 1, quiet("Improving your draft with this chat's context…", "improve-running") },
				leave("Cancel", "secondary"),
			}
			end,
			failed = function(): Node
				return ui.row {
				w_full = true,
				items = "center",
				gap = "$space.3",
				ui.text { id = "improve-error", field("error"), text_size = "$font.size.sm", color = "$text.primary", grow = 1 },
				leave("Dismiss", "secondary"),
			}
			end,
			done = function(): Node
				return ui.column {
				w_full = true,
				gap = "$space.2",
				body("Original", "improve-original", "draft"),
				body("Improved", "improve-improved", "improved"),
				ui.show(function(): boolean
					local j = job:get()
					return j ~= nil and not fresh(j)
				end, function(): Node
				return quiet("The draft or the chat changed since; this result can no longer replace it.", "improve-note")
			end),
				-- Buttons at the right: the Functions panel (a click outside closes
				-- it, nothing else does) stays open over the strip's left part.
				ui.row {
					w_full = true,
					gap = "$space.2",
					items = "center",
					justify = "end",
					ui.show(function(): boolean
						local j = job:get()
						return j ~= nil and fresh(j)
					end, accept),
					leave("Discard", "secondary"),
				},
			}
			end,
			accepted = function(): Node
				return ui.row {
				w_full = true,
				items = "center",
				gap = "$space.3",
				ui.div { grow = 1, quiet("Your draft was replaced.", "improve-accepted") },
				ui.show(function(): boolean
					local j = job:get()
					return j ~= nil and j.applied
				end, undo),
				leave("Close", "ghost"),
			}
			end,
		}, ui.row {}),
		},
	})
end

zend.place {
	at = "slot:zend.composer.above",
	after = function(): Node
		return strip()
	end,
}

-- The row in the Functions panel (built each time the panel opens).
zend.place {
	at = "slot:zend.composer.functions",
	after = function(): Node
		local chat: any = shown:peek()
		-- "checking" until the engine answers, then "ok", "hide", or the
		-- refusal's words.
		local state = ui.use_state("checking")
		if type(chat) ~= "string" then
			return ui.column {}
		end
		ui.effect(function()
			zend.improve_prompt_available({ chat = chat }):after(function()
				state:set("ok")
			end, function(err: any)
				local reason = zend.reason(err)
				-- Not a local Pi chat: no row at all.
				state:set(if reason == "not_pi" or reason == "remote_unpaired" then "hide" else words(err))
			end)
		end)
		local function why(): string?
			local now = state:get()
			if now ~= "ok" then
				return now
			end
			local draft = zend.draft()
			if blank(draft) then
				return "Write a draft first"
			elseif #draft > MAX_BYTES then
				return "The draft is over 20,000 bytes"
			end
			local j = job:get()
			if j ~= nil and j.phase == "running" then
				return "Already improving a draft"
			end
			return nil
		end
		return ui.show(function(): boolean
			local now = state:get()
			return now ~= "checking" and now ~= "hide"
		end, ui.row {
			id = "improve-row",
			w_full = true,
			items = "center",
			gap = "$space.2",
			px = "$space.2",
			py = "$space.1",
			rounded = "$radius.md",
			cursor = "pointer",
			opacity = function(): number
				return if why() == nil then 1 else 0.5
			end,
			hover = { bg = "$zend.secondary.bg" },
			on_click = function()
				if why() ~= nil then
					return
				end
				start(chat, zend.draft())
			end,
			Icon { name = "magic-stick", size = 16 },
			ui.column {
				grow = 1,
				ui.text { "Improve prompt", color = "$text.primary", text_size = "$font.size.md" },
				ui.text {
					id = "improve-reason",
					function(): string
						return why() or ""
					end,
					color = "$text.tertiary",
					text_size = "$font.size.sm",
				},
			},
		})
	end,
}
