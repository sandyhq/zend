-- Real composer/editor with deterministic host events; never opens a microphone.
local ds = require("@ds")
ds.setup()
local D = require("@app/screens/chat/dictation")
local prefs = require("@app/screens/settings/prefs")
prefs.dictation:set(true)
local value = ui.state("dictation_draft", "")
local key = ui.state("dictation_target", "one")
local sent = ui.state("dictation_sent", "")
local serial = 0
local function send(text: string) sent:set(text); value:set("") end
local dictation = D.bind(value, function() return key:get() end, function() return false end, "main")
ui.command { id = "begin", run = function()
	serial += 1
	D.begin(serial)
	D.state:set({ serial = serial, phase = "listening", target = "main" })
end }
ui.command { id = "final", run = function() D.state:set({ serial = serial, phase = "final", text = "你好 🌎" }) end }
ui.command { id = "empty", run = function() D.state:set({ serial = serial, phase = "final", text = " " }) end }
ui.command { id = "send_other", run = function() D.before_send("another-composer") end }
ui.command { id = "cancel", run = D.cancel }
ui.command { id = "move", run = function() key:set("two") end }
-- The voice bar's waveform: the host's levels (newest first) and its phases.
ui.command { id = "listen", run = function() D.state:set({ serial = serial, phase = "listening", target = "main" }) end }
ui.command { id = "levels", run = function() D.levels:set({ 1, 0.5, 0 }) end }
ui.command { id = "starting", run = function() D.state:set({ serial = serial, phase = "starting", target = "main" }) end }
ui.command { id = "finalizing", run = function() D.state:set({ serial = serial, phase = "finalizing", target = "main" }) end }
ui.command { id = "fail", run = function() D.state:set({ serial = serial, phase = "failed", error = "Unavailable" }) end }
-- The writer failed (a full disk): the words it got come, then it settles.
ui.command { id = "final_failed", run = function()
	D.state:set({ serial = serial, phase = "final", ended = "failed", error = "Couldn't write the recording: No space left on device", text = "partial words" })
end }
-- The computer fell behind the microphone: samples were lost.
ui.command { id = "dropped", run = function() D.state:set({ serial = serial, phase = "listening", target = "main", dropped = 4800 }) end }
-- What the host says, as strings the test reads.
local seen = {
	phase = ui.state("dictation_phase", ""), ended = ui.state("dictation_ended", ""),
	warning = ui.state("dictation_warning", ""), seconds = ui.state("dictation_seconds", ""),
	log = ui.state("dictation_log", ""), most = ui.state("dictation_most_seconds", 0),
}
local last = ""
ui.effect(function()
	local s = D.state:get()
	seen.phase:set(tostring(s.phase or ""))
	seen.ended:set(tostring(s.ended or ""))
	seen.warning:set(if s.warning then tostring(s.warning) else "")
	seen.seconds:set(if s.seconds then tostring(s.seconds) else "")
	if s.seconds and s.seconds > seen.most:peek() then seen.most:set(s.seconds) end
	-- Each serial's phases, in turn.
	local now = `{s.serial}:{s.phase}{if s.locked then "*" else ""}{if s.ended then "/" .. s.ended else ""}`
	if now ~= last then
		last = now
		seen.log:set(seen.log:peek() .. " " .. now)
	end
end)
return ui.column {
	w_full = true, h_full = true, justify = "end", p = "$space.4",
	ds.Composer {
		running = ui.state("dictation_running", false),
		model = ui.state("dictation_agent_model", nil :: string?),
		effort = ui.state("dictation_effort", nil :: string?), harnesses = {}, models = {},
		dictation = dictation, value = value, on_send = send,
	},
	-- What's said for a moment (the 25- and 30-minute notices), as the shell has it.
	ds.toast.Host {},
}
