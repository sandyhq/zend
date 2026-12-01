//! A plugin's `zend.compose_replace` in Zend's own composer: the draft
//! rewritten whole is one edit of the field, so one real Ctrl+Z brings the
//! words before it back, and the next undoes the edit before that
//! (screens/chat/store `replace`). The page is the chat fixture
//! (`ui/chat_fixture.luau`), mounted headless; its `plugin_replace_draft`
//! command stands in for screens/plugins handing the request on.

use std::path::PathBuf;

use zgx_script::{ScriptHost, testing::TestApp};

fn ui_dir() -> PathBuf {
    std::env::var_os("ZEND_ZGX_TEST_UI").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("ui"))
}

/// The chat fixture on session `s2`, the message box focused.
fn session() -> TestApp {
    let mut app = TestApp::new(|runtime| ScriptHost::new(runtime, ui_dir().join("chat_fixture.luau")));
    app.ui.scene.borrow_mut().resize(960., 700.);
    app.frames(2);
    assert!(app.host.run_command("go_s2"), "the fixture opens s2");
    app.frames(30);
    app.click(r#"role:textbox "Message""#);
    app.frames(5);
    app
}

#[test]
fn compose_replace_ctrl_z_key() {
    let mut app = session();
    app.type_text(r#"role:textbox "Message""#, "first draft");
    app.frames(5);
    assert!(app.tree().contains(r#"="first draft""#), "{}", app.tree());

    assert!(app.host.run_command("plugin_replace_draft"));
    app.frames(10);
    assert!(app.tree().contains(r#"="Better words""#), "the plugin's text replaced the whole draft: {}", app.tree());

    // One real Ctrl+Z: what was there before the replace.
    app.keys("ctrl+z");
    app.frames(5);
    assert!(app.tree().contains(r#"="first draft""#), "one undo gives the old draft back, not part of it: {}", app.tree());

    // The next one undoes the edit before the replace (the typing).
    app.keys("ctrl+z");
    app.frames(5);
    let tree = app.tree();
    assert!(!tree.contains(r#"="first draft""#), "the second undo goes on to the edit before: {tree}");
    assert!(!tree.contains(r#"="Better words""#), "{tree}");
    assert_eq!(app.error(), None);
}
