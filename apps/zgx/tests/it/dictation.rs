//! Dictation uses the native editor, with deterministic transcription events.
use serde_json::{Value as Json, json};
use std::{cell::RefCell, path::PathBuf, rc::Rc};
use zgx_script::{ScriptHost, Value, testing::TestApp};
type Heard = Rc<RefCell<Vec<Json>>>;
/// `dictation.call` as the host answers it, heard and never opening a microphone.
/// What the played host answers: an unfinished recording at the next start,
/// the Codex login.
#[derive(Clone, Copy, Default)]
struct Play {
    installed: bool,
    recover: bool,
    logged_in: bool,
}
fn played(host: &ScriptHost, play: Play) -> Heard {
    let installed = play.installed;
    let heard: Heard = Rc::default();
    let said = heard.clone();
    let shared = host.shared("dictation", Value::from_json(r#"{"phase":"idle"}"#).unwrap());
    let installed = Rc::new(std::cell::Cell::new(installed));
    host.async_action("dictation.call", move |v: Value| {
        let args: Json = serde_json::from_str(&v.to_json()).unwrap();
        said.borrow_mut().push(args.clone());
        let state = |s: Json| shared.set(Value::from_json(&s.to_string()).unwrap());
        let answer = match args["op"].as_str() {
            Some("start") if play.recover && args["fresh"] != true => json!({"phase":"recover", "recording":
                {"id":"r1", "created_at":1_800_000_000u64, "seconds":95, "left_seconds":65, "segments":3, "target":"main", "key":"one"}}),
            Some("start") => {
                let s = json!({"phase":"starting", "serial":1, "target":args["target"], "hold":args["hold"]});
                state(s.clone());
                s
            }
            Some("lock") => {
                state(json!({"phase":"listening", "serial":1, "locked":true, "target":"main"}));
                Json::Null
            }
            Some("recover") => {
                let s = json!({"phase":"finalizing", "serial":2, "locked":true, "recovering":true, "target":"main"});
                state(s.clone());
                s
            }
            Some("stop") => {
                state(json!({"phase":"finalizing", "serial":1}));
                Json::Null
            }
            Some("cancel") => {
                state(json!({"phase":"cancelled", "serial":1}));
                Json::Null
            }
            Some("download") => {
                state(json!({"phase":"downloading", "bytes":201000000, "total":670000000}));
                Json::Null
            }
            Some("remove") => {
                installed.set(false);
                Json::Null
            }
            Some("status") => json!({"installed":installed.get(), "size":670000000, "service":"codex",
                "login": if play.logged_in { json!({"state":"in", "source":"codex", "expires":1_800_000_000u64}) }
                    else { json!({"state":"out", "hint":"Logged out: run `codex login`"}) }}),
            Some("inputs") => json!([{"id":"usb", "name":"USB microphone"}]),
            _ => Json::Null,
        };
        async move { Ok(Value::from_json(&answer.to_string()).unwrap()) }
    });
    heard
}
fn at(fixture: &str, installed: bool) -> (TestApp, Heard) {
    at_with(fixture, Play { installed, ..Play::default() })
}
fn at_with(fixture: &str, play: Play) -> (TestApp, Heard) {
    let fixture = fixture.to_string();
    let heard: Rc<RefCell<Option<Heard>>> = Rc::default();
    let keep = heard.clone();
    let mut app = TestApp::new(move |r| {
        let host = ScriptHost::new(r, PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui").join(&fixture));
        *keep.borrow_mut() = Some(played(&host, play));
        host.action("dictation.guard", |_| {});
        host
    });
    app.ui.scene.borrow_mut().resize(960., 700.);
    app.frames(30);
    assert_eq!(app.error(), None, "{}", app.tree());
    let heard = heard.borrow().clone().unwrap();
    (app, heard)
}
fn app() -> TestApp {
    let (mut app, _) = at("dictation_fixture.luau", true);
    app.click("role:textbox \"Message\"");
    app.frames(2);
    app
}
fn ops(heard: &Heard, op: &str) -> usize {
    heard.borrow().iter().filter(|a| a["op"] == op).count()
}
fn state(app: &TestApp, key: &str) -> String {
    app.host
        .states()
        .into_iter()
        .find_map(|(k, v)| {
            if k == key {
                if let Value::Str(s) = v {
                    Some(s.to_string())
                } else {
                    None
                }
            } else {
                None
            }
        })
        .unwrap_or_default()
}
fn command(app: &mut TestApp, key: &str) {
    assert!(app.host.run_command(key));
    app.frames(10);
    assert_eq!(app.error(), None);
}
#[test]
fn dictation_replaces_unicode_selection_as_one_undo_step() {
    let mut a = app();
    a.type_text("role:textbox \"Message\"", "hola mundo");
    a.frames(3);
    a.ui.focused_editor().unwrap().set_selection(5, 10);
    a.frames(2);
    command(&mut a, "begin");
    command(&mut a, "final");
    assert_eq!(state(&a, "dictation_draft"), "Voice Recording: hola 你好 🌎");
    a.keys("cmd+z");
    a.frames(5);
    assert_eq!(state(&a, "dictation_draft"), "hola mundo");
}
#[test]
fn dictation_discards_stale_cancelled_and_failed_results() {
    for op in ["move", "cancel", "fail", "send_other"] {
        let mut a = app();
        a.type_text("role:textbox \"Message\"", "draft");
        a.frames(3);
        command(&mut a, "begin");
        command(&mut a, op);
        command(&mut a, "final");
        assert_eq!(state(&a, "dictation_draft"), "draft", "{op}");
        assert_eq!(state(&a, "dictation_sent"), "");
    }
    let mut a = app();
    command(&mut a, "begin");
    a.type_text("role:textbox \"Message\"", "edited");
    a.frames(3);
    command(&mut a, "final");
    assert_eq!(state(&a, "dictation_draft"), "edited");
}
#[test]
fn dictation_send_waits_for_final_and_empty_speech_never_sends() {
    let mut a = app();
    command(&mut a, "begin");
    a.keys("Enter");
    a.frames(3);
    assert_eq!(state(&a, "dictation_sent"), "");
    command(&mut a, "final");
    assert_eq!(
        state(&a, "dictation_sent"),
        "Voice Recording: 你好 🌎",
        "states: {:?} tree: {}",
        a.host.states(),
        a.tree()
    );
    let mut a = app();
    a.type_text("role:textbox \"Message\"", "draft");
    a.frames(3);
    command(&mut a, "begin");
    a.keys("Enter");
    a.frames(3);
    command(&mut a, "empty");
    assert_eq!(state(&a, "dictation_sent"), "");
    assert_eq!(state(&a, "dictation_draft"), "draft");
}

#[test]
fn dictation_write_fails_puts_the_words_in_the_draft_and_does_not_send() {
    // Held: Send pressed while it finishes, then the writer fails.
    let (mut a, heard) = at("dictation_fixture.luau", true);
    a.click("role:textbox \"Message\"");
    a.frames(2);
    command(&mut a, "begin");
    a.keys("Enter");
    a.frames(3);
    command(&mut a, "final_failed");
    a.frames(5);
    assert_eq!(state(&a, "dictation_sent"), "", "a failed recording is not sent");
    assert_eq!(state(&a, "dictation_draft"), "Voice Recording: partial words");
    assert!(a.texts().iter().any(|t| t.contains("No space left on device")), "the error is shown: {:?}", a.texts());
    let cancels: Vec<Json> = heard.borrow().iter().filter(|o| o["op"] == "cancel").cloned().collect();
    assert!(cancels.iter().all(|c| c["discard"] != true), "its journal stays: {cancels:?}");

    // Locked: its words came in, Send pressed, then the writer fails.
    let (mut a, heard) = at("dictation_fixture.luau", true);
    a.click("role:textbox \"Message\"");
    a.frames(2);
    tap(&mut a);
    assert!(a.wait_until(|_| ops(&heard, "lock") == 1));
    texts(&a, 1, &[(0, "one")]);
    a.click("role:textbox \"Message\"");
    a.keys("Enter");
    a.frames(3);
    let failed = json!({"phase":"done", "serial":1, "locked":true, "ended":"failed", "error":"Couldn't write the recording: Input/output error"});
    a.host.shared("dictation", Value::Nil).set(Value::from_json(&failed.to_string()).unwrap());
    a.frames(10);
    assert_eq!(state(&a, "dictation_sent"), "", "a failed locked recording is not sent");
    assert_eq!(draft(&mut a), "Voice Recording: one");
    assert!(a.texts().iter().any(|t| t.contains("Input/output error")), "the error is shown: {:?}", a.texts());
    assert_eq!(a.error(), None);
}

#[test]
fn dictation_dropped_audio_is_told() {
    let mut a = app();
    command(&mut a, "begin");
    command(&mut a, "dropped");
    a.frames(5);
    assert!(
        a.texts().iter().any(|t| t.contains("Part of the recording was lost")),
        "a notice that audio was dropped: {:?}",
        a.texts()
    );
    assert_eq!(a.error(), None);
}

#[test]
fn dictation_send_button_preserves_the_draft_until_finalization() {
    let mut a = app();
    a.type_text("role:textbox \"Message\"", "draft ");
    a.frames(3);
    command(&mut a, "begin");
    a.click("role:button \"Send message\"");
    a.frames(3);
    assert_eq!(state(&a, "dictation_sent"), "");
    assert_eq!(state(&a, "dictation_draft"), "draft ");
    command(&mut a, "final");
    assert_eq!(state(&a, "dictation_sent"), "Voice Recording: draft 你好 🌎");
}

#[test]
fn dictation_moving_the_selection_or_leaving_the_editor_invalidates_the_session() {
    let mut a = app();
    a.type_text("role:textbox \"Message\"", "draft");
    a.frames(3);
    command(&mut a, "begin");
    a.keys("ArrowLeft");
    a.frames(2);
    a.keys("ArrowRight");
    a.frames(2);
    command(&mut a, "final");
    assert_eq!(state(&a, "dictation_draft"), "draft");
    command(&mut a, "begin");
    a.click("role:button \"Model\"");
    a.frames(3);
    command(&mut a, "final");
    assert_eq!(state(&a, "dictation_draft"), "draft");
    assert_eq!(state(&a, "dictation_sent"), "");
}

#[test]
fn dictation_can_finalize_a_queue_send_while_the_agent_is_running() {
    let mut a = app();
    a.host
        .set_state("dictation_running", Value::Bool(true))
        .unwrap();
    command(&mut a, "begin");
    assert!(a.find("role:button \"Queue message\"").is_some());
    a.keys("Enter");
    a.frames(3);
    command(&mut a, "final");
    assert_eq!(state(&a, "dictation_sent"), "Voice Recording: 你好 🌎");
}

#[test]
fn dictation_holds_from_the_shortcut_and_a_repeat_starts_nothing() {
    let (mut a, heard) = at("dictation_fixture.luau", true);
    a.click("role:textbox \"Message\"");
    a.frames(2);
    let mut held = zgx::input::Modifiers::default();
    if cfg!(target_os = "macos") {
        held.meta = true;
    } else {
        held.control = true;
    }
    zgx::input::set_held_modifiers(&a.ui.runtime, held);
    a.frames(2);
    assert!(a.host.run_command("shell.dictate"));
    assert!(a.wait_until(|_| ops(&heard, "start") == 1));
    assert!(a.host.run_command("shell.dictate"));
    a.frames(3);
    assert_eq!(ops(&heard, "start"), 1, "key repeat must not start another session");
    // Letting go at once is a tap: the recording goes on, locked.
    zgx::input::set_held_modifiers(&a.ui.runtime, zgx::input::Modifiers::default());
    assert!(a.wait_until(|_| ops(&heard, "lock") >= 1));
    a.frames(3);
    assert_eq!(ops(&heard, "stop") + ops(&heard, "cancel"), 0);
    // The shortcut again stops it; it starts nothing.
    assert!(a.host.run_command("shell.dictate"));
    assert!(a.wait_until(|_| ops(&heard, "stop") == 1));
    assert_eq!(ops(&heard, "start"), 1);
    assert_eq!(a.error(), None);
}
#[test]
fn dictation_stops_when_the_microphone_is_released_outside_it() {
    let (mut a, heard) = at("dictation_fixture.luau", true);
    a.click("role:textbox \"Message\"");
    a.frames(2);
    let b = a.bounds("#dictation-microphone");
    let (x, y) = (b.x + b.width / 2., b.y + b.height / 2.);
    a.ui.dispatch(zgx::input::InputEvent::PointerDown { x, y, button: zgx::input::PointerButton::Primary });
    assert!(a.wait_until(|_| ops(&heard, "start") == 1));
    assert_eq!(heard.borrow().iter().find(|o| o["op"] == "start").unwrap()["target"], "main");
    // Held past a tap (a tap locks).
    std::thread::sleep(std::time::Duration::from_millis(350));
    a.frames(2);
    a.ui.dispatch(zgx::input::InputEvent::PointerMove { x: 500., y: 50. });
    a.ui.dispatch(zgx::input::InputEvent::PointerUp { x: 500., y: 50., button: zgx::input::PointerButton::Primary });
    assert!(a.wait_until(|_| ops(&heard, "cancel") + ops(&heard, "stop") >= 1), "release outside stops capture");
    assert_eq!(a.error(), None);
}
#[test]
fn voice_page_downloads_on_first_turning_on_and_removes_the_model() {
    let (mut a, heard) = at("voice_fixture.luau", false);
    assert!(a.wait_until(|_| ops(&heard, "status") >= 1));
    a.frames(5);
    assert!(a.tree().contains("downloads a 670 MB speech model"), "{}", a.tree());
    assert!(!a.tree().contains("Speech model"), "{}", a.tree());
    a.click("role:switch \"Dictation\"");
    assert!(a.wait_until(|_| ops(&heard, "download") == 1));
    a.frames(5);
    assert!(a.tree().contains("Downloading · 201 of 670 MB"), "{}", a.tree());
    // It arrives: on, with the microphone and the model to remove.
    a.host.shared("dictation", Value::Nil).set(Value::from_json(r#"{"phase":"ready"}"#).unwrap());
    a.frames(10);
    assert_eq!(a.error(), None);
    assert!(a.tree().contains("Speech model"), "{}", a.tree());
    a.click("role:button \"Remove\"");
    assert!(a.wait_until(|_| ops(&heard, "remove") == 1));
    a.frames(10);
    assert!(a.tree().contains("downloads a 670 MB speech model"), "{}", a.tree());
    assert!(!a.tree().contains("Speech model"), "{}", a.tree());
    assert_eq!(a.error(), None);
}
#[test]
fn voice_page_turned_off_mid_download_cancels_it() {
    let (mut a, heard) = at("voice_fixture.luau", false);
    assert!(a.wait_until(|_| ops(&heard, "status") >= 1));
    a.frames(5);
    a.click("role:switch \"Dictation\"");
    assert!(a.wait_until(|_| ops(&heard, "download") == 1));
    a.frames(5);
    a.click("role:switch \"Dictation\"");
    assert!(a.wait_until(|_| ops(&heard, "cancel") == 1));
    a.frames(5);
    assert!(a.tree().contains("downloads a 670 MB speech model"), "{}", a.tree());
    assert_eq!(a.error(), None);
}
/// The voice bar's waveform while listening, and what a slot costs: scripts
/// run as the host's levels change, not between them (only the track's
/// clock, its `ui.every(500)`, ticks there), and not at all when nothing is
/// being dictated. Prints the numbers (`--nocapture`).
#[test]
fn dictation_waveform_follows_levels_with_no_script_between_slots() {
    let (mut a, _) = at("dictation_fixture.luau", true);
    let levels = a.host.shared("dictation_levels", Value::Nil);
    // Not dictating: no track, and frames run no scripts.
    let before = a.calls();
    a.frames(30);
    assert_eq!(a.calls() - before, 0, "idle frames call scripts");
    assert!(a.find("#voice-wave").is_none());
    command(&mut a, "listen");
    a.frames(30);
    assert!(a.find("#voice-bar-1").is_some(), "{}", a.tree());
    assert_eq!(a.bounds("#voice-bar-1").height, 3.0);
    // A slot: the newest at the trailing edge, older ones scrolling left.
    let mut bars: Vec<f64> = Vec::new();
    let (mut per_slot, mut times, mut between) = (Vec::new(), Vec::new(), 0);
    for n in 0..60u32 {
        bars.insert(0, if n % 4 == 0 { 1.0 } else { 0.25 });
        bars.truncate(128);
        let value = Value::from_json(&serde_json::to_string(&bars).unwrap()).unwrap();
        let calls = a.calls();
        let start = std::time::Instant::now();
        levels.set(value);
        a.frame();
        times.push(start.elapsed());
        per_slot.push(a.calls() - calls);
        // The rest of the slot (60 ms: three more frames).
        let calls = a.calls();
        a.frames(3);
        between += a.calls() - calls;
    }
    // 60 slots of 4 frames: 4 s, 8 ticks of the clock at most.
    assert!(between <= 9, "frames between slots call scripts: {between}");
    let newest = a.bounds("#voice-bar-1");
    let older = a.bounds("#voice-bar-2");
    // 0.25: 0.08 + 0.92 × 0.25 of 16 points.
    assert!((newest.height - (0.08 + 0.92 * 0.25) * 16.0).abs() < 0.01, "{newest:?}");
    assert!(older.x + 6.0 - newest.x < 0.01, "6 points a slot: {older:?} {newest:?}");
    assert_eq!(a.bounds("#voice-bar-4").height, 16.0);
    per_slot.sort();
    times.sort();
    eprintln!(
        "voice waveform: per slot {} script calls (median, max {}), {:?} median / {:?} max for the update and its frame; {between} calls in the 180 frames between slots (the clock)",
        per_slot[per_slot.len() / 2],
        per_slot[per_slot.len() - 1],
        times[times.len() / 2],
        times[times.len() - 1]
    );
    // Finalizing: the bars hold; frames run no scripts (the sweep is the
    // engine's).
    command(&mut a, "finalizing");
    let held = a.bounds("#voice-bar-4").height;
    let calls = a.calls();
    a.frames(30);
    let sweep = a.calls() - calls;
    assert!(sweep <= 2, "the sweep calls scripts: {sweep}");
    assert_eq!(a.bounds("#voice-bar-4").height, held);
    // Starting: the breathing baseline alone, no bars.
    command(&mut a, "starting");
    assert!(a.find("#voice-bar-1").is_none());
    let calls = a.calls();
    a.frames(30);
    let breath = a.calls() - calls;
    assert!(breath <= 2, "the breath calls scripts: {breath}");
    eprintln!("voice waveform: 30 frames finalizing {sweep} calls, 30 frames starting {breath} calls (the clock)");
    assert_eq!(a.error(), None);
}

/// A tap on the microphone: down and up at once.
fn tap(a: &mut TestApp) {
    let b = a.bounds("#dictation-microphone");
    let (x, y) = (b.x + b.width / 2., b.y + b.height / 2.);
    a.ui.dispatch(zgx::input::InputEvent::PointerDown { x, y, button: zgx::input::PointerButton::Primary });
    a.ui.dispatch(zgx::input::InputEvent::PointerUp { x, y, button: zgx::input::PointerButton::Primary });
    a.frames(2);
}
/// The words of a recording so far, as the host hands them over.
fn texts(a: &TestApp, serial: u64, items: &[(u32, &str)]) {
    let items: Vec<Json> = items.iter().map(|(i, t)| json!({"index":i, "text":t})).collect();
    let value = json!({"serial":serial, "items":items});
    a.host.shared("dictation_texts", Value::Nil).set(Value::from_json(&value.to_string()).unwrap());
    a.frames(5);
}
fn draft(a: &mut TestApp) -> String {
    a.frames(3);
    state(a, "dictation_draft")
}

#[test]
fn dictation_a_tap_locks_the_recording_and_another_tap_stops_it() {
    let (mut a, heard) = at("dictation_fixture.luau", true);
    a.click("role:textbox \"Message\"");
    a.frames(2);
    tap(&mut a);
    assert!(a.wait_until(|_| ops(&heard, "lock") == 1), "{:?}", heard.borrow());
    a.frames(5);
    assert_eq!(ops(&heard, "cancel") + ops(&heard, "stop"), 0, "a tap no longer cancels");
    assert!(a.find("role:button \"Stop dictation\"").is_some(), "{}", a.tree());
    tap(&mut a);
    assert!(a.wait_until(|_| ops(&heard, "stop") == 1));
    assert_eq!(ops(&heard, "start"), 1, "the second tap stops, it starts nothing");
    assert_eq!(a.error(), None);
}

#[test]
fn dictation_blur_keeps_a_locked_recording_and_segments_land_in_order_as_undo_steps() {
    let (mut a, heard) = at("dictation_fixture.luau", true);
    a.click("role:textbox \"Message\"");
    a.type_text("role:textbox \"Message\"", "start end");
    a.frames(3);
    a.ui.focused_editor().unwrap().set_selection(6, 6);
    a.frames(2);
    tap(&mut a);
    assert!(a.wait_until(|_| ops(&heard, "lock") == 1));
    // Leaving the draft: the recording goes on.
    a.click("role:button \"Model\"");
    a.frames(5);
    assert_eq!(ops(&heard, "cancel") + ops(&heard, "stop"), 0, "blur ends a locked recording");
    texts(&a, 1, &[(0, "one")]);
    assert_eq!(draft(&mut a), "Voice Recording: start one end");
    // The person writes on at the end; the dictation point stays.
    a.click("role:textbox \"Message\"");
    let editor = a.ui.focused_editor().unwrap();
    editor.set_selection(30, 30);
    editor.paste(" more");
    assert_eq!(draft(&mut a), "Voice Recording: start one end more");
    texts(&a, 1, &[(0, "one"), (1, "two")]);
    assert_eq!(draft(&mut a), "Voice Recording: start one two end more");
    // Out of order: each after the one before it.
    texts(&a, 1, &[(0, "one"), (1, "two"), (3, "four")]);
    texts(&a, 1, &[(0, "one"), (1, "two"), (3, "four"), (2, "three")]);
    assert_eq!(draft(&mut a), "Voice Recording: start one two three four end more");
    assert_eq!(ops(&heard, "inserted"), 4);
    // Each segment its own undo step.
    a.click("role:textbox \"Message\"");
    a.keys("cmd+z");
    assert_eq!(draft(&mut a), "Voice Recording: start one two four end more");
    a.keys("cmd+z");
    assert_eq!(draft(&mut a), "Voice Recording: start one two end more");
    assert_eq!(a.error(), None);
}

#[test]
fn dictation_an_unfinished_recording_is_offered_at_the_next_start() {
    // Transcribe and insert: at the caret, as its words come.
    let (mut a, heard) = at_with("dictation_fixture.luau", Play { installed: true, recover: true, ..Play::default() });
    a.click("role:textbox \"Message\"");
    a.type_text("role:textbox \"Message\"", "draft");
    a.frames(3);
    tap(&mut a);
    assert!(a.wait_until(|a| a.tree().contains("An unfinished dictation")), "{}", a.tree());
    assert!(a.tree().contains("1:05 of recording (3 segments)"), "{}", a.tree());
    a.click("role:button \"Transcribe and insert\"");
    assert!(a.wait_until(|_| ops(&heard, "recover") == 1));
    assert_eq!(heard.borrow().iter().find(|o| o["op"] == "recover").unwrap()["id"], "r1");
    texts(&a, 2, &[(0, "kept words")]);
    assert_eq!(draft(&mut a), "Voice Recording: draft kept words");
    // Discard: its journal goes.
    let (mut a, heard) = at_with("dictation_fixture.luau", Play { installed: true, recover: true, ..Play::default() });
    a.click("role:textbox \"Message\"");
    tap(&mut a);
    assert!(a.wait_until(|a| a.tree().contains("An unfinished dictation")));
    a.click("role:button \"Discard\"");
    assert!(a.wait_until(|_| ops(&heard, "discard") == 1));
    assert_eq!(heard.borrow().iter().find(|o| o["op"] == "discard").unwrap()["id"], "r1");
    // Later: not again this run, the next start records.
    let (mut a, heard) = at_with("dictation_fixture.luau", Play { installed: true, recover: true, ..Play::default() });
    a.click("role:textbox \"Message\"");
    tap(&mut a);
    assert!(a.wait_until(|a| a.tree().contains("An unfinished dictation")));
    a.click("role:button \"Later\"");
    a.frames(30);
    a.click("role:textbox \"Message\"");
    tap(&mut a);
    assert!(a.wait_until(|_| ops(&heard, "lock") == 1), "{:?}", heard.borrow());
    assert_eq!(heard.borrow().iter().filter(|o| o["op"] == "start").last().unwrap()["fresh"], true);
    assert_eq!(ops(&heard, "discard") + ops(&heard, "recover"), 0);
    assert_eq!(a.error(), None);
}

#[test]
fn dictation_settings_voice_shows_the_service_and_the_codex_login() {
    let (mut a, heard) = at_with("voice_fixture.luau", Play { installed: true, logged_in: true, ..Play::default() });
    assert!(a.wait_until(|_| ops(&heard, "status") >= 1));
    a.frames(5);
    let tree = a.tree();
    assert!(tree.contains("Codex (ChatGPT login), falls back to Parakeet on this device"), "{tree}");
    // 1 800 000 000: 2027-01-15 08:00 UTC, shown in local time.
    assert!(tree.contains("Logged in · expires on 2027-01-1"), "{tree}");
    let (mut a, heard) = at_with("voice_fixture.luau", Play { installed: true, ..Play::default() });
    assert!(a.wait_until(|_| ops(&heard, "status") >= 1));
    a.frames(5);
    assert!(a.tree().contains("Logged out. Run"), "{}", a.tree());
    assert!(a.tree().contains("codex login"), "{}", a.tree());
    assert_eq!(a.error(), None);
}

// The real service (src/dictation.rs) on a WAV microphone and fake engines.

struct Words(u32);
impl zend_voice::queue::Remote for Words {
    fn transcribe(&mut self, _pcm: &[i16], _prompt: Option<&str>, _timeout: std::time::Duration) -> Result<String, zend_voice::codex::CodexError> {
        self.0 += 1;
        Ok(format!("w{}", self.0 - 1))
    }
}
fn speech() -> (Vec<f32>, u32) {
    let wav = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../crates/voice/tests/fixtures/speech-60s.wav");
    zend_zgx::dictation::test_mic::decode(&std::fs::read(wav).unwrap()).unwrap()
}
/// The fixture with the real service: a microphone saying speech-60s.wav
/// over and over, as fast as it's read.
struct Offline;
impl zend_voice::queue::Remote for Offline {
    fn transcribe(&mut self, _pcm: &[i16], _prompt: Option<&str>, _timeout: std::time::Duration) -> Result<String, zend_voice::codex::CodexError> {
        Err(zend_voice::codex::CodexError::Network("offline".into()))
    }
}
fn real(root: &std::path::Path) -> (TestApp, Rc<zend_zgx::dictation::Dictation>) {
    real_with(root, true)
}
/// With words false, nothing transcribes (offline, no local model).
fn real_with(root: &std::path::Path, words: bool) -> (TestApp, Rc<zend_zgx::dictation::Dictation>) {
    real_mic(root, words, std::time::Duration::ZERO)
}
/// With a microphone that takes `opens` to open (cpal on PipeWire can take
/// hundreds of milliseconds before its stream runs).
fn real_mic(root: &std::path::Path, words: bool, opens: std::time::Duration) -> (TestApp, Rc<zend_zgx::dictation::Dictation>) {
    let mut app = TestApp::new(|r| ScriptHost::new(r, PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/dictation_fixture.luau")));
    let (samples, rate) = speech();
    let parts = zend_zgx::dictation::Parts {
        model: Some(root.join("model")),
        root: Some(root.join("journals")),
        installed: |_| true,
        microphone: Box::new(move |_| {
            std::thread::sleep(opens);
            let mic = zend_zgx::dictation::test_mic::WavMic::new(samples.clone(), rate).fast(None);
            Ok(Box::new(mic) as Box<dyn zend_voice::recorder::Source>)
        }),
        engines: Box::new(move |_| zend_voice::queue::Engines {
            codex: Some(if words { Box::new(Words(0)) } else { Box::new(Offline) }),
            local: None,
        }),
        options: zend_voice::long::Options::default(),
        authorize: || Ok(()),
        login: std::sync::Arc::new(|| json!({"state":"out"})),
    };
    let me = zend_zgx::dictation::attach(&app.host, app.ui.downgrade(), parts, || {});
    app.ui.scene.borrow_mut().resize(960., 700.);
    app.frames(30);
    assert_eq!(app.error(), None);
    app.click("role:textbox \"Message\"");
    app.frames(2);
    (app, me)
}
/// Poll the service and draw until done holds, for up to secs seconds.
fn drive(a: &mut TestApp, me: &zend_zgx::dictation::Dictation, secs: u64, mut done: impl FnMut(&mut TestApp) -> bool) -> bool {
    let until = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    while std::time::Instant::now() < until {
        me.tick();
        a.frames(1);
        if done(a) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    false
}
fn open_journals(root: &std::path::Path) -> usize {
    std::fs::read_dir(root.join("journals")).map_or(0, |d| d.filter_map(|e| e.ok()).filter(|e| zend_voice::long::is_active(&e.path())).count())
}
fn walk(dir: &std::path::Path) -> Vec<String> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(walk(&p));
        } else {
            out.push(p.display().to_string());
        }
    }
    out
}
fn journals(root: &std::path::Path) -> usize {
    std::fs::read_dir(root.join("journals")).map_or(0, |d| d.filter(|e| e.as_ref().is_ok_and(|e| e.path().is_dir())).count())
}

#[test]
fn dictation_a_long_recording_warns_at_25_minutes_and_stops_at_30() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, me) = real(dir.path());
    tap(&mut a);
    let (mut warned_at, mut left, mut most) = (None, None, 0f64);
    let (mut toasted, mut stopped) = (false, false);
    // (Once done and all in the draft, the state goes at once: what the run
    // showed is kept here.)
    let ended = drive(&mut a, &me, 240, |a| {
        let warning = state(a, "dictation_warning");
        if warned_at.is_none() && !warning.is_empty() {
            warned_at = Some(state(a, "dictation_seconds"));
            left = warning.parse::<u64>().ok();
        }
        most = most.max(state(a, "dictation_seconds").parse().unwrap_or(0.));
        let tree = a.tree();
        toasted |= tree.contains("of dictation left");
        stopped |= tree.contains("Dictation stopped at 30 minutes");
        state(a, "dictation_log").contains("/limit") && state(a, "dictation_phase") != "listening"
    });
    assert!(ended, "phases{} seconds {most}", state(&a, "dictation_log"));
    // (The microphone is faster than the poll: seen a little later.)
    let warned: f64 = warned_at.expect("a warning").parse().unwrap();
    assert!(warned >= 1500.0 && warned < 1800.0, "warned at {warned} s");
    // What is left when it's seen: at most 5 minutes (the fast microphone
    // outruns the session's events, so less in this test).
    let left = left.expect("how long is left");
    assert!(left > 0 && left <= 300, "{left} s left at the warning");
    assert!(toasted, "the 25-minute toast");
    // (The state at the end lasts a frame: the fixture keeps the most it saw.)
    let kept = a.host.states().into_iter().find_map(|(k, v)| match v {
        Value::Num(n) if k == "dictation_most_seconds" => Some(n),
        _ => None,
    });
    let most = most.max(kept.unwrap_or(0.));
    assert!(most >= 1799.0, "recorded {most} s");
    assert!(drive(&mut a, &me, 60, |a| {
        stopped |= a.tree().contains("Dictation stopped at 30 minutes");
        state(a, "dictation_log").contains(":done")
    }), "phases{}", state(&a, "dictation_log"));
    assert!(stopped, "the 30-minute toast: {}", a.tree());
    // Every segment in the draft, in order; then the journal is delivered:
    // kept for retention, not offered again.
    let text = draft(&mut a);
    let words: Vec<&str> = text.strip_prefix("Voice Recording: ").unwrap_or_else(|| panic!("the prefix: {text}")).split_whitespace().collect();
    assert!(words.len() > 30, "{text}");
    eprintln!("dictation long: {} segments, phases{}", words.len(), state(&a, "dictation_log"));
    let expected: Vec<String> = (0..words.len()).map(|i| format!("w{i}")).collect();
    assert_eq!(words, expected, "phases{}", state(&a, "dictation_log"));
    let since = std::time::Instant::now();
    let root = dir.path().join("journals");
    let settled = drive(&mut a, &me, 10, |_| open_journals(dir.path()) == 0 && zend_voice::long::recoverable(&root).is_empty());
    assert!(settled, "still offered: active {} after {:?}", open_journals(dir.path()), since.elapsed());
    assert_eq!(journals(dir.path()), 1, "kept for retention: {:?}", walk(&root));
    eprintln!("dictation long: journal delivered after {:?}", since.elapsed());
    assert_eq!(a.error(), None);
}

#[test]
fn dictation_a_locked_recording_ended_is_offered_again_and_discard_deletes_its_journal() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, me) = real_with(dir.path(), false);
    tap(&mut a);
    assert!(
        drive(&mut a, &me, 20, |a| state(a, "dictation_seconds").parse::<f64>().unwrap_or(0.) >= 3.0),
        "phases{}",
        state(&a, "dictation_log")
    );
    // The x: it ends; what it recorded stays.
    a.click("role:button \"Cancel dictation\"");
    assert!(drive(&mut a, &me, 5, |a| state(a, "dictation_phase") == "cancelled"), "phases{}", state(&a, "dictation_log"));
    assert_eq!(journals(dir.path()), 1);
    assert!(drive(&mut a, &me, 30, |_| open_journals(dir.path()) == 0), "the cancelled session lets go of its journal");
    a.click("role:textbox \"Message\"");
    tap(&mut a);
    assert!(drive(&mut a, &me, 5, |a| a.tree().contains("An unfinished dictation")), "{}", a.tree());
    // (Its writer may still be closing.)
    assert!(drive(&mut a, &me, 10, |a| {
        if a.find("role:button \"Discard\"").is_some() {
            a.click("role:button \"Discard\"");
        }
        journals(dir.path()) == 0
    }), "discard keeps the journal");
    assert_eq!(a.error(), None);
}

#[test]
fn dictation_a_locked_recording_keeps_its_journal_for_retention_after_insert() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("journals");
    let (mut a, me) = real(dir.path());
    tap(&mut a);
    assert!(
        drive(&mut a, &me, 60, |a| state(a, "dictation_seconds").parse::<f64>().unwrap_or(0.) >= 30.0),
        "phases{}",
        state(&a, "dictation_log")
    );
    tap(&mut a); // stops it
    assert!(drive(&mut a, &me, 60, |a| state(a, "dictation_log").contains(":done")), "phases{}", state(&a, "dictation_log"));
    let text = draft(&mut a);
    let words: Vec<&str> = text.strip_prefix("Voice Recording: ").unwrap_or_else(|| panic!("the prefix: {text}")).split_whitespace().collect();
    let expected: Vec<String> = (0..words.len()).map(|i| format!("w{i}")).collect();
    assert!(!words.is_empty() && words == expected, "{text}");
    // In the draft: the audio stays (7 days), finished, and isn't offered again.
    drive(&mut a, &me, 1, |_| false);
    assert_eq!(journals(dir.path()), 1, "the journal went once its words were in the draft: {:?}", walk(&root));
    assert!(
        drive(&mut a, &me, 10, |_| open_journals(dir.path()) == 0 && zend_voice::long::recoverable(&root).is_empty()),
        "offered again although its words are in the draft"
    );
    let week = std::time::SystemTime::now() + std::time::Duration::from_secs(8 * 24 * 3600);
    let report = zend_voice::retention::sweep(&root, week, zend_voice::retention::KEEP);
    assert_eq!(report.deleted.len(), 1, "retention keeps it: {:?}", report.kept);
    assert_eq!(journals(dir.path()), 0);
    assert_eq!(a.error(), None);
}

// "Voice Recording: " at the start of every draft with dictated words, so the
// agent knows it was spoken: once, in the same undo step as the words.

#[test]
fn dictation_voice_recording_prefix_on_a_held_insert_in_its_undo_step() {
    // Into an empty draft.
    let mut a = app();
    command(&mut a, "begin");
    command(&mut a, "final");
    assert_eq!(state(&a, "dictation_draft"), "Voice Recording: 你好 🌎");
    a.keys("cmd+z");
    a.frames(5);
    assert_eq!(state(&a, "dictation_draft"), "", "the prefix goes with the words' undo step");
    // Typed text first: the prefix goes before it.
    let mut a = app();
    a.type_text("role:textbox \"Message\"", "typed ");
    a.frames(3);
    command(&mut a, "begin");
    command(&mut a, "final");
    assert_eq!(state(&a, "dictation_draft"), "Voice Recording: typed 你好 🌎");
    a.keys("cmd+z");
    a.frames(5);
    assert_eq!(state(&a, "dictation_draft"), "typed ");
    // No speech: nothing goes in, no prefix either.
    let mut a = app();
    a.type_text("role:textbox \"Message\"", "typed");
    a.frames(3);
    command(&mut a, "begin");
    command(&mut a, "empty");
    assert_eq!(state(&a, "dictation_draft"), "typed");
    assert_eq!(a.error(), None);
}

#[test]
fn dictation_voice_recording_prefix_once_for_a_locked_recording_of_several_parts() {
    let (mut a, heard) = at("dictation_fixture.luau", true);
    a.click("role:textbox \"Message\"");
    a.type_text("role:textbox \"Message\"", "start end");
    a.frames(3);
    a.ui.focused_editor().unwrap().set_selection(6, 6);
    a.frames(2);
    tap(&mut a);
    assert!(a.wait_until(|_| ops(&heard, "lock") == 1));
    // A silent part: nothing goes in, no prefix.
    texts(&a, 1, &[(0, " ")]);
    assert_eq!(draft(&mut a), "start end");
    texts(&a, 1, &[(0, " "), (1, "one")]);
    assert_eq!(draft(&mut a), "Voice Recording: start one end");
    texts(&a, 1, &[(0, " "), (1, "one"), (2, "two")]);
    texts(&a, 1, &[(0, " "), (1, "one"), (2, "two"), (3, "three")]);
    assert_eq!(draft(&mut a), "Voice Recording: start one two three end");
    // Each part its undo step, the prefix in the first one's.
    a.click("role:textbox \"Message\"");
    a.keys("cmd+z");
    assert_eq!(draft(&mut a), "Voice Recording: start one two end");
    a.keys("cmd+z");
    assert_eq!(draft(&mut a), "Voice Recording: start one end");
    a.keys("cmd+z");
    assert_eq!(draft(&mut a), "start end");
    assert_eq!(a.error(), None);
}

#[test]
fn dictation_voice_recording_prefix_not_twice_when_the_draft_starts_with_it() {
    // A second held dictation into the same draft.
    let mut a = app();
    command(&mut a, "begin");
    command(&mut a, "final");
    a.type_text("role:textbox \"Message\"", " and ");
    a.frames(3);
    command(&mut a, "begin");
    command(&mut a, "final");
    assert_eq!(state(&a, "dictation_draft"), "Voice Recording: 你好 🌎 and 你好 🌎");
    // Typed by the person.
    let mut a = app();
    a.type_text("role:textbox \"Message\"", "Voice Recording: note ");
    a.frames(3);
    command(&mut a, "begin");
    command(&mut a, "final");
    assert_eq!(state(&a, "dictation_draft"), "Voice Recording: note 你好 🌎");
    // Locked.
    let (mut a, heard) = at("dictation_fixture.luau", true);
    a.click("role:textbox \"Message\"");
    a.type_text("role:textbox \"Message\"", "Voice Recording: note");
    a.frames(3);
    tap(&mut a);
    assert!(a.wait_until(|_| ops(&heard, "lock") == 1));
    texts(&a, 1, &[(0, "one")]);
    assert_eq!(draft(&mut a), "Voice Recording: note one");
    texts(&a, 1, &[(0, "one"), (1, "two")]);
    assert_eq!(draft(&mut a), "Voice Recording: note one two");
    assert_eq!(a.error(), None);
}

// A click as a hand makes it, on a microphone that takes its time to open:
// the press, a frame, the release 80 ms later while the microphone is still
// opening, then the frames after (the real event sequence, the button's
// on_press, on_release and on_click included).

/// The microphone's middle.
fn mic_point(a: &mut TestApp) -> (f32, f32) {
    let b = a.bounds("#dictation-microphone");
    (b.x + b.width / 2., b.y + b.height / 2.)
}

#[test]
fn dictation_a_tap_locks_the_recording_while_a_slow_microphone_opens() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, me) = real_mic(dir.path(), true, std::time::Duration::from_millis(600));
    let (x, y) = mic_point(&mut a);
    a.ui.dispatch(zgx::input::InputEvent::PointerDown { x, y, button: zgx::input::PointerButton::Primary });
    a.frames(1);
    std::thread::sleep(std::time::Duration::from_millis(80));
    a.ui.dispatch(zgx::input::InputEvent::PointerUp { x, y, button: zgx::input::PointerButton::Primary });
    a.frames(2);
    let settled = drive(&mut a, &me, 10, |a| {
        let log = state(a, "dictation_log");
        log.contains(":listening*") || log.contains(":finalizing") || log.contains(":cancelled")
    });
    let log = state(&a, "dictation_log");
    assert!(settled && log.contains(":listening*"), "a click under 300 ms locks the recording: phases{log}, toasts {:?}", a.texts());
    // It goes on: no stop, no "No speech recognized".
    drive(&mut a, &me, 1, |_| false);
    assert_eq!(state(&a, "dictation_phase"), "listening", "phases{}", state(&a, "dictation_log"));
    assert!(!a.tree().contains("No speech recognized"), "{}", a.tree());
    // A second click stops it; its words go in.
    tap(&mut a);
    assert!(drive(&mut a, &me, 30, |a| state(a, "dictation_log").contains(":done")), "phases{}", state(&a, "dictation_log"));
    let text = draft(&mut a);
    assert!(text.starts_with("Voice Recording: w0"), "{text}");
    assert_eq!(a.error(), None);
}

#[test]
fn dictation_a_hold_on_a_slow_microphone_still_transcribes_on_release() {
    let dir = tempfile::tempdir().unwrap();
    let (mut a, me) = real_mic(dir.path(), true, std::time::Duration::from_millis(600));
    let (x, y) = mic_point(&mut a);
    a.ui.dispatch(zgx::input::InputEvent::PointerDown { x, y, button: zgx::input::PointerButton::Primary });
    a.frames(1);
    assert!(drive(&mut a, &me, 10, |a| state(a, "dictation_phase") == "listening"), "phases{}", state(&a, "dictation_log"));
    // Held 1.5 s past the opening.
    drive(&mut a, &me, 2, |_| false);
    a.ui.dispatch(zgx::input::InputEvent::PointerUp { x, y, button: zgx::input::PointerButton::Primary });
    a.frames(2);
    assert!(
        drive(&mut a, &me, 30, |a| state(a, "dictation_log").split_whitespace().any(|p| p.ends_with(":final") || p.contains(":final/"))),
        "phases{}",
        state(&a, "dictation_log")
    );
    let log = state(&a, "dictation_log");
    assert!(!log.contains('*'), "a hold isn't locked: phases{log}");
    // (The test microphone says as fast as it's read: how many parts varies.)
    let text = draft(&mut a);
    assert!(text.starts_with("Voice Recording: w0"), "phases{log}: {text}");
    assert_eq!(a.error(), None);
}


// A tap, a few seconds of speech, a tap: the last (here the only) segment is
// cut by the stop, so its words come after it, in the same poll as done.

/// Words, each only once `release` is set (Codex answering after the stop).
struct Late(std::sync::Arc<std::sync::atomic::AtomicBool>, u32);
impl zend_voice::queue::Remote for Late {
    fn transcribe(&mut self, _pcm: &[i16], _prompt: Option<&str>, _timeout: std::time::Duration) -> Result<String, zend_voice::codex::CodexError> {
        while !self.0.load(std::sync::atomic::Ordering::Acquire) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        self.1 += 1;
        Ok(format!("w{}", self.1 - 1))
    }
}
/// The real service on a microphone saying speech-60s.wav in real time, its
/// words held back until `release`.
fn real_late(root: &std::path::Path, release: std::sync::Arc<std::sync::atomic::AtomicBool>) -> (TestApp, Rc<zend_zgx::dictation::Dictation>) {
    let mut app = TestApp::new(|r| ScriptHost::new(r, PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui/dictation_fixture.luau")));
    let (samples, rate) = speech();
    let parts = zend_zgx::dictation::Parts {
        model: Some(root.join("model")),
        root: Some(root.join("journals")),
        installed: |_| true,
        microphone: Box::new(move |_| Ok(Box::new(zend_zgx::dictation::test_mic::WavMic::new(samples.clone(), rate)) as Box<dyn zend_voice::recorder::Source>)),
        engines: Box::new(move |_| zend_voice::queue::Engines { codex: Some(Box::new(Late(release.clone(), 0))), local: None }),
        options: zend_voice::long::Options::default(),
        authorize: || Ok(()),
        login: std::sync::Arc::new(|| json!({"state":"out"})),
    };
    let me = zend_zgx::dictation::attach(&app.host, app.ui.downgrade(), parts, || {});
    app.ui.scene.borrow_mut().resize(960., 700.);
    app.frames(30);
    assert_eq!(app.error(), None);
    app.click("role:textbox \"Message\"");
    app.frames(2);
    (app, me)
}
/// Each journal's segments as (index, state, delivered).
fn segments(root: &std::path::Path) -> Vec<(u64, String, bool)> {
    let mut out = vec![];
    for e in std::fs::read_dir(root.join("journals")).into_iter().flatten().flatten() {
        let Ok(text) = std::fs::read_to_string(e.path().join("journal.json")) else { continue };
        let Ok(record) = serde_json::from_str::<Json>(&text) else { continue };
        for s in record["segments"].as_array().into_iter().flatten() {
            out.push((s["index"].as_u64().unwrap_or(0), s["state"].to_string(), s["delivered"] == true));
        }
    }
    out
}

#[test]
fn dictation_locked_recording_last_words_after_the_stop_land_in_the_draft() {
    let dir = tempfile::tempdir().unwrap();
    let release = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (mut a, me) = real_late(dir.path(), release.clone());
    tap(&mut a);
    assert!(
        drive(&mut a, &me, 20, |a| state(a, "dictation_log").contains(":listening*") && state(a, "dictation_seconds").parse::<f64>().unwrap_or(0.) >= 2.0),
        "phases{}",
        state(&a, "dictation_log")
    );
    tap(&mut a); // stops it
    assert!(drive(&mut a, &me, 10, |a| state(a, "dictation_phase") == "finalizing"), "phases{}", state(&a, "dictation_log"));
    assert_eq!(draft(&mut a), "", "no words before Codex answers");
    // Codex answers now, while the window doesn't poll: the words and the
    // settling come in one poll.
    release.store(true, std::sync::atomic::Ordering::Release);
    std::thread::sleep(std::time::Duration::from_millis(1500));
    let mut early = None;
    let done = drive(&mut a, &me, 20, |a| {
        let delivered = segments(dir.path()).iter().any(|s| s.2);
        if delivered && early.is_none() && !state(a, "dictation_draft").contains("w0") {
            early = Some(format!("draft {:?}, journal {:?}", state(a, "dictation_draft"), segments(dir.path())));
        }
        state(a, "dictation_log").contains(":done") && open_journals(dir.path()) == 0 && segments(dir.path()).iter().all(|s| s.2)
    });
    let text = draft(&mut a);
    assert!(text.starts_with("Voice Recording: w0"), "the last words are in the draft: {text:?}, phases{}, journal {:?}", state(&a, "dictation_log"), segments(dir.path()));
    assert_eq!(early, None, "the journal was marked delivered before its words were in the draft");
    assert!(done, "delivered once in the draft: {:?}, phases{}", segments(dir.path()), state(&a, "dictation_log"));
    assert!(zend_voice::long::recoverable(&dir.path().join("journals")).is_empty(), "offered again");
    assert_eq!(a.error(), None);
}


#[test]
fn dictation_locked_last_words_after_done_still_land_then_it_settles() {
    // The state says done (with how many texts) before the texts signal
    // brings the last words: the composer waits for them.
    let (mut a, heard) = at("dictation_fixture.luau", true);
    a.click("role:textbox \"Message\"");
    a.frames(2);
    tap(&mut a);
    assert!(a.wait_until(|_| ops(&heard, "lock") == 1));
    // (As the host has it from the start: this recording's texts, none yet.)
    texts(&a, 1, &[]);
    let done = json!({"phase":"done", "serial":1, "locked":true, "ended":"stopped", "texts":1});
    a.host.shared("dictation", Value::Nil).set(Value::from_json(&done.to_string()).unwrap());
    a.frames(10);
    let delivered = |heard: &Heard| heard.borrow().iter().filter(|o| o["op"] == "cancel" && o["delivered"] == true).cloned().collect::<Vec<Json>>();
    assert_eq!(delivered(&heard), Vec::<Json>::new(), "delivered before its last words were in the draft");
    texts(&a, 1, &[(0, "last words")]);
    assert_eq!(draft(&mut a), "Voice Recording: last words");
    assert!(a.wait_until(|_| !delivered(&heard).is_empty()), "{:?}", heard.borrow());
    assert_eq!(delivered(&heard)[0]["used"], 1);
    assert_eq!(ops(&heard, "inserted"), 1);
    assert_eq!(a.error(), None);
}
