// Control flow: the sidebar's New chat opens an empty chat with its composer.
// It has nothing to do with Improve prompt; it passes on today's window, so a
// red improve-prompt run is the strip's, not the stand-in's.
export const plugins = [];

export async function run(t) {
  t.step('window open');
  t.check('the sidebar shows', t.wait('#shell-sidebar', 20000));
  t.check(`the sidebar lists the seeded chat "${t.chat.title}"`, t.wait(`#shell-sidebar >> "${t.chat.title}"`, 20000));
  t.shoot();

  t.step('new chat');
  const button = t.first('#shell-sidebar >> role:button "New chat"', 'role:button "New chat"', '"New chat"');
  if (!t.check('the sidebar has a New chat button', button)) return;
  t.click(button);
  t.check('a new chat page shows (#chat-home)', t.wait('#chat-home', 15000));
  t.check('its composer has a text field', t.wait('#chat-composer >> role:textbox', 10000));
  t.shoot();
}
