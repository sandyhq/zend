-- Dictation into the draft (src/dictation.rs records and transcribes;
-- Settings → Voice turns it on). Two ways:
--
-- * Hold the microphone or its shortcut, speak, let go: the words replace the
--   selection, as one undo step. A change to the draft while it's held ends
--   that recording (kept, offered at the next start), and Send waits for the
--   words.
-- * Tap it (under 300 ms) to lock a recording of up to 30 minutes: each
--   stretch up to a pause lands at the dictation point as it's transcribed,
--   in order, each its own undo step. Typing, moving the caret or leaving the
--   draft doesn't end it (the point moves with the text, and what comes while
--   the draft is away goes in once it's back); the microphone or the shortcut
--   again stops it, × ends it (what's recorded is kept).
--
-- A draft that dictated words go into starts with "Voice Recording: " (put
-- at its start with the first words, in their undo step, unless it starts
-- so already), so the agent knows it was spoken; the person may edit or
-- remove it, and it isn't put there again for that recording.
--
-- A recording left unfinished (a crash, a closed window, a draft that went
-- away) is offered at the next start: transcribe and insert it at the caret,
-- discard it, or later (then not again this run).
--
--   local dictation = Dictation.bind(draft, key, blocked, "main")
--   ds.Composer { dictation = dictation, … }
--
-- `key` names what the draft belongs to (another chat, another queued message:
-- another key), `blocked` says it can't be dictated into now.
local Button = require("@ds/button")
local Icon = require("@ds/icon")
local Dialog = require("@ds/dialog").Dialog
local toast = require("@ds/toast")
local keys = require("@app/screens/shell/keys")
local prefs = require("@app/screens/settings/prefs")
local route = require("@app/screens/shell/route")

local M = {}
M.state = ui.shared("dictation", { phase = "idle" } :: any)
-- A locked recording's words as they come: { serial, items = { { index, text } } }.
M.texts = ui.shared("dictation_texts", { serial = 0, items = {} } :: any)
M.active = ui.computed(function(): boolean
	local p = M.state:get().phase
	return p == "starting" or p == "listening" or p == "finalizing"
end)
-- The voice bar's waveform: the microphone's loudness, one bar a 60 ms slot,
-- newest first (0 to 1), from the host as each slot fills while listening.
-- On its own, so what reads `state` doesn't run again at each slot.
M.levels = ui.shared("dictation_levels", {} :: { number })
-- starting, listening or finalizing (else what it last was): the waveform's
-- mode, apart from the rest of `state`.
M.phase = ui.computed(function(): string
	return M.state:get().phase
end)
local function active_for(id: string): any
	return ui.computed(function(): boolean
		return M.active:get() and (M.state:get().target or "main") == id
	end)
end

local function say(body: string?)
	toast.show { title = ui.t("chat.dictation.failed"):get(), body = body, tone = "warning" }
end
local function message(err: any): string
	return if type(err) == "table" then tostring(err.message) else tostring(err)
end
local function op(name: string, args: any?)
	local a = args or {}
	a.op = name
	ui.call("dictation.call", a):after(function() end, function() end)
end
-- An op that says words are in a draft (`inserted`, `cancel` delivered:
-- not offered again), a moment later: the draft's state hears of a paste
-- after the effect that pastes, and the host saves every draft to disk
-- before it marks the recording (src/dictation.rs), so a crash right after
-- never loses words that are no longer offered. (`serial`: a cancel of a
-- recording that has gone since ends no newer one.)
local function once_in_draft(name: string, args: { [string]: any })
	ui.after(0, function()
		op(name, args)
	end)
end
toast.action("dictation.retry", function()
	op("retry")
end)

local PREFIX = "Voice Recording: "
local function prefixed(text: string): boolean
	return string.sub(text, 1, #PREFIX - 1) == string.sub(PREFIX, 1, -2)
end

local binding: any = nil
local bindings: { any } = {}
local pending: any = nil
local send_pressed = false
local function find(id: string?): any
	if id == nil then return binding end
	for _, own in bindings do
		if own.id == id then return own end
	end
	return nil
end

local function valid(p: any): boolean
	if binding == nil or p.binding ~= binding or binding.key() ~= p.key or binding.blocked() then return false end
	if binding.value:peek() ~= p.text then return false end
	local el = binding.editor:peek()
	if el == nil then return false end
	local a, b = el:selection_bytes()
	return a == p.a and b == p.b
end
-- The editor of the composer bound as `id` ("main": the window's), or nil
-- while none is mounted (screens/chat/store's `replace` edits through it).
function M.editor_of(id: string): any
	for _, b in bindings do
		if b.id == id then
			return b.editor:peek()
		end
	end
	return nil
end

-- A locked (or recovered) recording's dictation point, in bytes of its
-- draft: { serial, target, key, origin, ends = { [index] = byte }, text (the
-- draft as last seen), used (items inserted), send, done }.
local live: any = nil
function M.live(): any
	return live
end

-- `pos` after the draft's [at, old) became [at, new).
local function shift(pos: number, at: number, old: number, new: number): number
	if pos < at then return pos end
	if pos >= old then return pos + (new - old) end
	return new
end
-- The draft changed under the recording (typing, a paste): its point moves
-- with the text.
local function follow(l: any, now: string)
	local before = l.text
	if before == now then return end
	local n, m = #before, #now
	local p = 0
	while p < n and p < m and string.byte(before, p + 1) == string.byte(now, p + 1) do p += 1 end
	local s = 0
	while s < n - p and s < m - p and string.byte(before, n - s) == string.byte(now, m - s) do s += 1 end
	local old, new = n - s, m - s
	l.origin = shift(l.origin, p, old, new)
	for i, e in l.ends do l.ends[i] = shift(e, p, old, new) end
	l.text = now
end
-- Where segment `index` goes: after the last one before it in the draft.
local function place(l: any, index: number): number
	local best, at = -1, l.origin
	for i, e in l.ends do
		if i < index and i > best then best, at = i, e end
	end
	return at
end
local function insert(l: any, b: any, item: any): boolean
	local el = b.editor:peek()
	if el == nil then return false end
	follow(l, b.value:peek())
	local at = math.clamp(place(l, item.index), 0, #l.text)
	local text = (string.gsub(string.gsub(item.text or "", "^%s+", ""), "%s+$", ""))
	if text == "" then
		l.ends[item.index] = at
		return true
	end
	local before = if at > 0 then string.sub(l.text, at, at) else ""
	local after = string.sub(l.text, at + 1, at + 1)
	if before ~= "" and not string.find(before, "%s") then text = " " .. text end
	if after ~= "" and not string.find(after, "%s") then text = text .. " " end
	local a, c = el:selection_bytes()
	-- The recording's first words: the prefix at the draft's start too, in
	-- the same paste (what's before the point is pasted again as it was).
	local pre = if l.prefixed or prefixed(l.text) then "" else PREFIX
	local from = if pre == "" then at else 0
	l.inserting = true
	el:set_selection_bytes(from, at)
	-- One paste is one native undo step.
	local ok = el:replace_selection(pre .. string.sub(l.text, from + 1, at) .. text)
	l.inserting = false
	if not ok then
		el:set_selection_bytes(a or at, c or at)
		return false
	end
	l.prefixed = true
	local m, n = #pre, #text
	for i, e in l.ends do
		l.ends[i] = if e > at or (e == at and i > item.index) then e + m + n else e + m
	end
	l.origin = if l.origin > at then l.origin + m + n else l.origin + m
	l.ends[item.index] = at + m + n
	-- (The draft's state hears of the paste after this: what it will say.)
	l.text = pre .. string.sub(l.text, 1, at) .. text .. string.sub(l.text, at + 1)
	-- The person's selection moves with the text.
	local function moved(x: number?): number
		if x == nil then return at + m + n end
		return if x >= at then x + m + n else x + m
	end
	el:set_selection_bytes(moved(a), moved(c))
	return true
end
-- A locked recording that's done and all in its draft: its journal is marked
-- delivered (kept a week, not offered again), and a Send pressed meanwhile
-- goes on. All: as many texts as its state says it handed over (its last
-- words come with "done", in either signal first), and the host marks only
-- the `used` ones.
local function settle(l: any)
	local s = M.state:peek()
	local t = M.texts:peek()
	local came = if t.serial == l.serial then #(t.items or {}) else 0
	if not l.done or l.used < math.max(came, s.texts or 0) then return end
	live = nil
	-- A recording whose writer failed: its words are in the draft, and it
	-- isn't sent; what it couldn't write is offered at the next start. (Read
	-- before the cancel, whose answer replaces the state.)
	once_in_draft("cancel", { delivered = true, serial = l.serial, used = l.used })
	if s.ended == "failed" then
		say(s.error)
		return
	end
	if l.send then
		ui.after(0, function()
			local b = find(l.target)
			if b and b.key() == l.key and not b.blocked() and b.send then b.send() end
		end)
	end
end
-- Insert what came and isn't in the draft yet, while the draft is there.
local function pump()
	local l = live
	if l == nil then return end
	local t = M.texts:peek()
	if t.serial ~= l.serial then return end
	local b = find(l.target)
	if b == nil or b.key() ~= l.key or b.blocked() then return end
	local items = t.items or {}
	while l.used < #items do
		local item = items[l.used + 1]
		if not insert(l, b, item) then return end
		l.used += 1
		once_in_draft("inserted", { serial = l.serial, index = item.index })
	end
	settle(l)
end
M.pump = pump
ui.effect(function()
	M.texts:get()
	pump()
end)

local function point(serial: number, b: any): any
	local el = b.editor:peek()
	local x, y = el:selection_bytes()
	return { serial = serial, target = b.id, key = b.key(), origin = math.max(x or 0, y or 0), ends = {}, text = b.value:peek(), used = 0, send = false, done = false }
end
-- The held recording becomes a locked one, its point the caret.
local function lock()
	local p = pending
	pending = nil
	local b = if p then p.binding else nil
	if p == nil or b == nil or b.editor:peek() == nil then
		op("cancel")
		return
	end
	live = point(p.serial, b)
	op("lock")
	pump()
end

-- Ends a held recording (a change to its draft, leaving it); a locked one
-- isn't the draft's to end.
function M.cancel()
	if live then return end
	local capturing = pending ~= nil or M.active:peek()
	pending = nil
	if capturing then op("cancel") end
end
-- The person's ×: a held recording is thrown away; a locked one ends, what
-- it recorded kept (offered at the next start).
function M.discard()
	if live then
		live = nil
		op("cancel")
		return
	end
	local capturing = pending ~= nil or M.active:peek()
	pending = nil
	if capturing then op("cancel", { discard = true }) end
end
function M.begin(serial: number, target: string?)
	if target then binding = find(target) end
	pending = nil
	live = nil
	if binding == nil or binding.blocked() then op("cancel") return end
	local el = binding.editor:peek()
	if el == nil then op("cancel") return end
	local a, b = el:selection_bytes()
	if a == nil or b == nil then op("cancel") return end
	el:focus()
	pending = { serial = serial, since = ui.now(), binding = binding, key = binding.key(), text = binding.value:peek(), a = a, b = b, send = false }
	ui.invoke("dictation.guard", { target = binding.id })
end
function M.before_send(target: string?): boolean
	if live and (M.active:peek() or M.state:peek().phase == "kept") then
		if target and live.target ~= target then return false end
		-- (Kept segments wait for Retry: Send doesn't wait for them.)
		if M.state:peek().phase == "kept" then return false end
		live.send = true
		if M.state:peek().phase == "listening" then op("stop") end
		return true
	end
	if pending and target and pending.binding.id ~= target then
		M.cancel()
		return false
	end
	if pending and M.active:peek() then
		if not valid(pending) then M.cancel() return true end
		pending.send = true
		op("stop")
		return true
	end
	return M.active:peek()
end

-- An unfinished recording, offered: { recording, target }. Later: not again
-- this run.
local offered = ui.state("dictation_offered", nil :: any)
local later = false
local function offer(recording: any, target: string?)
	local b = find(target) or binding
	if b == nil then return end
	offered:set({ recording = recording, target = b.id })
	b.offer_open:set(true)
end
local function recover()
	local o = offered:peek()
	offered:set(nil)
	if o == nil then return end
	local b = find(o.target)
	if b == nil or b.editor:peek() == nil or b.blocked() then return end
	ui.call("dictation.call", { op = "recover", id = o.recording.id }):after(function(r: any)
		live = point(r.serial, b)
		-- (Its state may have come on before this answer: all it had was
		-- transcribed already.)
		local s = M.state:peek()
		if s.serial == r.serial and s.phase == "done" then live.done = true end
		if s.serial == r.serial and (s.phase == "cancelled" or s.phase == "failed") then live = nil return end
		pump()
	end, function(err: any)
		say(message(err))
	end)
end
local function discard_offered()
	local o = offered:peek()
	offered:set(nil)
	if o == nil then return end
	ui.call("dictation.call", { op = "discard", id = o.recording.id }):after(function() end, function(err: any)
		say(message(err))
	end)
end
local function length(seconds: number?): string
	local s = math.floor(seconds or 0)
	return `{s // 60}:{string.format("%02d", s % 60)}`
end
M.length = length

-- Holding. A tap locks the recording: it goes on until stopped.
local TAP = 300
local starting, held, since = false, false, 0
-- When the press let go before the start answered (a slow start is no hold).
local up: number? = nil
local from_shortcut = ui.state("dictation_shortcut_held", false)
local function finish()
	local was = held
	held = false
	from_shortcut:set(false)
	-- (The start's answer decides, when it comes.)
	if was and starting then up = ui.now() end
	if not was or starting then return end
	if pending and M.active:peek() then
		if ui.now() - since < TAP then lock() else op("stop") end
	end
end
local function start(combo: string?, target: string?, click: boolean?)
	-- (A device without dictation has no Voice page to send to.)
	if keys.hidden("shell.dictate") then return end
	-- (Not on yet: Settings → Voice says how.)
	if not prefs.dictation:peek() then route.settings("voice") return end
	-- A locked recording: the microphone or the shortcut again stops it.
	if live and M.active:peek() then
		if M.state:peek().phase == "listening" then op("stop") end
		return
	end
	if starting or M.active:peek() then return end
	starting, held, since, up = true, not click, ui.now(), nil
	from_shortcut:set(not click and combo ~= nil and string.find(combo, "+", 1, true) ~= nil)
	local device = prefs.dictation_input:peek()
	local b = find(target)
	ui.call("dictation.call", {
		op = "start", device = if device == "system" then nil else device, hold = combo, target = target,
		key = if b then b.key() else nil, fresh = later,
	}):after(function(r: any)
		starting = false
		if r.phase == "recover" then
			held = false
			from_shortcut:set(false)
			offer(r.recording, target)
			return
		end
		M.begin(r.serial, target)
		if click then
			lock()
		elseif not held and pending then
			if (up or ui.now()) - since < TAP then lock() else op("stop") end
		end
	end, function(err: any)
		starting, held = false, false
		from_shortcut:set(false)
		local why = message(err)
		-- (Cancelled while the microphone opened: nothing to say.)
		if why == "no_model" then route.settings("voice") elseif why ~= "cancelled" then say(why) end
	end)
end
-- A Command chord may produce no key-up on macOS. Modifier state still
-- changes, including when the window loses focus.
ui.effect(function()
	if not from_shortcut:get() then return end
	local m = ui.modifiers
	local cmd = if string.find(ui.shortcut_text("cmd"), "⌘", 1, true) then m.meta:get() else m.control:get()
	local ctrl, alt, shift = m.control:get(), m.alt:get(), m.shift:get()
	local combo = keys.combo("shell.dictate")
	if (string.find(combo, "cmd+", 1, true) and not cmd)
		or (string.find(combo, "ctrl+", 1, true) and not ctrl)
		or (string.find(combo, "alt+", 1, true) and not alt)
		or (string.find(combo, "shift+", 1, true) and not shift) then finish() end
end)
-- (None where the device has no dictation: keys leaves it out.)
local command = keys.get("shell.dictate") :: any
if command then
	ui.command {
		id = command.id, title = keys.title(command), menu = command.menu, key = keys.key(command.id),
		run = function() start(keys.combo(command.id)) end,
	}
end
local function Mic(target: string): Node
	local released = -1000
	return Button {
		id = "dictation-microphone",
		label = function(): string
			return ui.t(if M.active:get() and M.state:get().locked then "chat.dictation.stop" else "chat.dictation.hold"):get()
		end,
		tone = "ghost", shape = "pill", size = "sm", icon = true,
		on_press = function() start(nil, target) end,
		on_release = function() released = ui.now(); finish() end,
		on_key = function(e)
			if e.key == "Escape" then M.discard(); return true end
			if e.key == "Enter" or e.key == "Space" then if not e["repeat"] then start(e.key, target) end; return true end
			return false
		end,
		on_key_up = function(e)
			if e.key == "Enter" or e.key == "Space" then finish(); return true end
			return false
		end,
		-- An accessible click has no held press: it starts a locked
		-- recording, and stops it.
		on_click = function()
			if ui.now() - released < 100 then return end
			if M.active:peek() then
				if M.state:peek().phase == "listening" then op("stop") end
			else
				start(nil, target, true)
			end
		end,
		Icon { name = "microphone", size = 18 },
	}
end

-- What happened to a recording that the person should hear about, once each.
local told: any = { serial = -1, kept = 0 }
local function notices(s: any)
	if s.serial == nil then return end
	if told.serial ~= s.serial then told = { serial = s.serial, kept = 0 } end
	if s.warning and not told.warning then
		told.warning = true
		toast.show {
			title = ui.t("chat.dictation.warning_title", { n = math.max(1, math.floor(s.warning / 60 + 0.5)) }):get(),
			body = ui.t("chat.dictation.warning_body"):get(), tone = "warning",
		}
	end
	if s.ended == "limit" and not told.limit then
		told.limit = true
		toast.show { title = ui.t("chat.dictation.limit_title"):get(), body = ui.t("chat.dictation.limit_body"):get(), tone = "warning" }
	end
	if s.ended == "device" and not told.device then
		told.device = true
		toast.show { title = ui.t("chat.dictation.device_title"):get(), body = ui.t("chat.dictation.device_body"):get(), tone = "warning" }
	end
	if (s.dropped or 0) > 0 and not told.dropped then
		told.dropped = true
		toast.show { title = ui.t("chat.dictation.dropped_title"):get(), body = ui.t("chat.dictation.dropped_body"):get(), tone = "warning" }
	end
	if s.login and not told.login then
		told.login = true
		toast.show { title = ui.t("chat.dictation.login_title"):get(), body = s.login, tone = "warning" }
	end
	local kept = if s.segments then s.segments.kept or 0 else 0
	if s.phase == "kept" and kept > told.kept then
		told.kept = kept
		toast.show {
			title = ui.t("chat.dictation.kept_title", { n = kept }):get(), body = s.kept_error, tone = "warning",
			action = { label = ui.t("chat.dictation.retry"):get(), run = "dictation.retry" },
		}
	elseif kept < told.kept then
		told.kept = kept
	end
end

-- The recording bar's words: how far its segments are.
local function detail(): string
	local s = M.state:get()
	local g = s.segments
	if not (s.locked and g) then return "" end
	local parts = { ui.t("chat.dictation.segments", { done = g.done or 0, waiting = g.waiting or 0 }):get() }
	if (g["local"] or 0) > 0 then table.insert(parts, ui.t("chat.dictation.local", { n = g["local"] }):get()) end
	if (g.kept or 0) > 0 then table.insert(parts, ui.t("chat.dictation.kept", { n = g.kept }):get()) end
	if s.warning and s.phase == "listening" then
		local left = math.max(0, (s.limit or 1800) - (s.seconds or 0))
		table.insert(parts, ui.t("chat.dictation.left", { time = length(left) }):get())
	end
	return table.concat(parts, " · ")
end
local function warning(): boolean
	local s = M.state:get()
	return s.warning ~= nil or s.ended == "limit"
end

-- What ds.Composer takes as dictation.
function M.bind(value: any, key: () -> string, blocked: () -> boolean, id: string): any
	local own: any = {
		editor = ui.ref(), value = value, key = key, blocked = blocked, id = id,
		dictating = active_for(id),
		mic = function(): Node return Mic(id) end,
		levels = M.levels, phase = M.phase,
		status = function(): string
			local p = M.state:get().phase
			return ui.t(if p == "finalizing" then "chat.dictation.transcribing" elseif p == "starting" then "chat.dictation.starting" else "ds.composer.listening"):get()
		end,
		-- The bar: the time recorded (the host's), how far its segments are,
		-- and whether the limit is near.
		clock = function(): string return length(M.state:get().seconds) end,
		detail = detail,
		warning = warning,
		cancel = M.discard,
		on_change = function() if pending then M.cancel() end end,
		on_caret = function() if pending and not valid(pending) then M.cancel() end end,
		-- (Pressing Send takes the focus; that's no reason to stop. A locked
		-- recording goes on without the focus.)
		on_blur = function() if not send_pressed and pending then M.cancel() end end,
		on_send_press = function()
			send_pressed = true
			ui.after(0, function() send_pressed = false end)
		end,
		on_key_up = function(e: any): boolean
			local hold = M.state:peek().hold
			if not (pending and hold) or type(e.key) ~= "string" then return false end
			if string.lower(e.key) ~= string.lower(string.match(hold, "([^+]+)$") or hold) then return false end
			finish()
			return true
		end,
		before_send = function(): boolean return M.before_send(id) end,
		offer_open = ui.state(`dictation_offer_open:{id}`, false),
		-- `send`: the composer's own, set as it's built.
	}
	-- The offer of an unfinished recording, beside the composer.
	own.extra = function(): Node
		return Dialog {
			open = own.offer_open,
			title = ui.t("chat.dictation.recover_title"),
			body = function(): string
				local o = offered:get()
				local r = if o then o.recording else {}
				return ui.t("chat.dictation.recover_body", { length = length(r.left_seconds or r.seconds), n = r.segments or 0 }):get()
			end,
			confirm = { label = ui.t("chat.dictation.recover_insert"), on_click = recover },
			aside = { label = ui.t("chat.dictation.recover_discard"), on_click = discard_offered },
			cancel = ui.t("chat.dictation.recover_later"),
		}
	end
	own.on_focus = function()
		if binding ~= own then
			if pending then M.cancel() end
			binding = own
		end
	end
	table.insert(bindings, own)
	if binding == nil then binding = own end
	ui.effect(function()
		value:get()
		key()
		local no = blocked()
		if pending and pending.binding == own and (no or not valid(pending)) then M.cancel() end
	end)
	-- A locked recording's draft: its point follows edits, and what waited
	-- (the draft was away) goes in as it's back.
	ui.effect(function()
		local now = value:get()
		local k = key()
		local l = live
		if l and l.target == id and not l.inserting and k == l.key then
			follow(l, now)
			pump()
		end
	end)
	-- Closed without a choice: later.
	ui.effect(function()
		if own.offer_open:get() then return end
		local o = offered:peek()
		if o and o.target == id then
			offered:set(nil)
			later = true
		end
	end)
	ui.effect(function()
		if ui.window.active:get() == false and pending then M.cancel() end
	end)
	ui.on_cleanup(function()
		local at = table.find(bindings, own)
		if at then table.remove(bindings, at) end
		if binding == own then
			binding = nil
			M.cancel()
		end
	end)
	return own
end

ui.effect(function()
	local s = M.state:get()
	notices(s)
	local l = live
	if l then
		if s.serial ~= l.serial then
			live = nil
		elseif s.phase == "done" then
			-- (Its last words came before it: in, then it ends.)
			l.done = true
			pump()
		elseif s.phase == "cancelled" or s.phase == "failed" then
			live = nil
			if s.phase == "failed" then say(s.error) end
		end
		return
	end
	local p = pending
	if p == nil then return end
	if s.serial ~= p.serial then M.cancel() return end
	if s.phase == "final" then
		local ok = valid(p)
		pending = nil
		-- (The draft changed: the recording stays, offered at the next start.)
		if not ok then op("cancel") return end
		local text = s.text or ""
		-- The writer failed: the words it got go in, nothing is sent, and the
		-- error is said; its journal stays offered for what it couldn't write.
		local failed = s.ended == "failed"
		if failed then
			p.send = false
			say(s.error)
		end
		if not string.find(text, "%S") then
			if not failed then toast.show { title = ui.t("chat.dictation.no_speech"):get(), tone = "warning" } end
			-- (Nothing to insert: its audio is kept a week all the same.)
			op("cancel", { delivered = true })
			return
		end
		-- One paste is one native undo operation, selection replaced included;
		-- the prefix too, with what's before the selection pasted again.
		local el = p.binding.editor:peek()
		local a, b = math.min(p.a, p.b), math.max(p.a, p.b)
		local pre = if prefixed(p.text) then "" else PREFIX
		if pre ~= "" then el:set_selection_bytes(0, b) end
		local applied = el:replace_selection(if pre == "" then text else pre .. string.sub(p.text, 1, a) .. text)
		if not applied then op("cancel") return end
		if p.send then
			-- (The paste reaches the draft's state after this effect. Retiring
			-- the words waits too: it runs this effect again, which would stop
			-- the timer.)
			local expected = pre .. string.sub(p.text, 1, a) .. text .. string.sub(p.text, b + 1)
			ui.after(0, function()
				if binding == p.binding and binding.key() == p.key and not binding.blocked() and binding.value:peek() == expected then
					binding.send()
				end
				op("cancel", { delivered = true, serial = p.serial })
			end)
			return
		end
		-- The words are in the draft: its audio is kept a week, not offered again.
		once_in_draft("cancel", { delivered = true, serial = p.serial })
	elseif s.phase == "failed" or s.phase == "cancelled" then
		pending = nil
		if s.phase == "failed" then say(s.error) end
	end
end)
return M
