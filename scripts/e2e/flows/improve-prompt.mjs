// Improve prompt (apps/zgx/plugins-dev/improve-prompt): a draft in a local Pi
// chat, improved through a hidden fork on the mock model, shown in the strip
// above the composer, then accepted. The strip's assertions are what the
// owner saw wrong (2026-12-02): it must take room above the composer instead
// of drawing over the transcript, be opaque, show its buttons' labels, and
// keep Original and Improved apart.
import {IMPROVED, LAST_LINE} from '../lib/provider.mjs';
import {crop, ink, opacity} from '../lib/png.mjs';

export const plugins = ['apps/zgx/plugins-dev/improve-prompt'];

const DRAFT = 'fix the parser bug, the last token gets lost';
const FIELD = '#chat-composer >> role:textbox';
const fmt = b => b ? `${b.x},${b.y} ${b.w}x${b.h}` : 'none';
// Waits until `target` stays where it is (the composer grows and glides as a
// draft changes): a box and a picture of it must come from one layout.
async function settled(t, target) {
  let prev = fmt(t.box(target));
  for (let i = 0; i < 20; i++) {
    await t.sleep(300);
    const now = fmt(t.box(target));
    if (now === prev) return;
    prev = now;
  }
}
const disjoint = (a, b) => a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;

export async function run(t) {
  t.step('chat open');
  const row = t.first(`#shell-sidebar >> "${t.chat.title}"`, `"${t.chat.title}"`);
  if (!t.check(`the sidebar lists "${t.chat.title}"`, row)) return;
  t.click(row);
  t.check('the chat page shows (#chat-session)', t.wait('#chat-session', 20000));
  t.check('the transcript shows the mock reply', t.wait(JSON.stringify(LAST_LINE), 20000));
  t.shoot();

  t.step('draft typed');
  t.check('the composer has a text field', t.wait(FIELD, 10000));
  t.type(FIELD, DRAFT);
  t.check('the draft is in the composer', t.wait(FIELD, 5000, '--text', DRAFT));
  t.shoot();

  t.step('functions panel');
  const functions = t.first('role:button "Functions"');
  let viaPanel = false;
  if (functions) {
    t.check('the composer has a Functions button', true);
    t.click(functions);
    viaPanel = t.check('the Functions panel shows the Improve prompt row', t.wait('#improve-row', 15000));
    t.shoot();
  } else {
    // Zend's own composer has no zend.composer.functions slot: the row can't show there.
    const why = "Zend's own composer has no Functions slot";
    t.skip('the composer has a Functions button', why);
    t.skip('the Functions panel shows the Improve prompt row', why);
    t.note("this composer has no Functions panel (slot zend.composer.functions): the plugin's row has nowhere to go");
    t.shoot();
  }

  if (viaPanel) {
    t.step('improving');
    t.click('#improve-row');
    t.check('the strip says it is improving, or is done already', t.wait('#improve-running', 5000) || t.exists('#improve-original'));
    t.shoot();
  } else {
    // A stand-in for the click it can't make: the plugin's own state set to
    // what a finished improvement leaves, so the strip's checks still run.
    t.step('strip driven through its state');
    const named = String(t.state().text ?? '');
    const name = (named.match(/^\s*(\S*improve\S*::job|\S+::job)\b/m) ?? [])[1] ?? 'job';
    const job = {id: 1, chat: t.chat.id, draft: DRAFT, phase: 'done', improved: IMPROVED, applied: false};
    const r = t.set(name, JSON.stringify(job));
    t.note(`no Functions panel: set ${name} to a done job (${r.ok ? 'ok' : r.error})`);
  }

  t.step('strip done');
  const done = t.wait('#improve-original', 90000);
  t.check('the strip shows Original and Improved', done);
  const window = t.shoot();
  if (!done) return;
  const strip = t.box('#improve-strip');
  const dock = t.box('#chat-composer-dock');
  const pill = t.box(FIELD);
  const last = t.box(JSON.stringify(LAST_LINE));
  t.check('the strip has a size', strip && strip.w > 0 && strip.h > 0, fmt(strip));
  t.check('the strip takes room in the composer dock (not drawn over the transcript)',
    strip && dock && strip.y >= dock.y - 0.5 && strip.y + strip.h <= dock.y + dock.h + 0.5,
    `strip ${fmt(strip)}, dock ${fmt(dock)}`);
  t.check("the strip sits above the composer's text field, not over it",
    strip && pill && strip.y + strip.h <= pill.y + 0.5, `strip ${fmt(strip)}, text field ${fmt(pill)}`);
  t.check("the transcript's last line stays above the strip (the strip does not cover it)",
    strip && last && last.y + last.h <= strip.y + 0.5, `last line ${fmt(last)}, strip ${fmt(strip)}`);
  const stripPic = t.shoot('#improve-strip', 'strip');
  const o = stripPic && opacity(stripPic);
  t.check('the strip is opaque (the transcript does not show through)', o && o.min === 255,
    o ? `least alpha ${o.min}, ${(o.opaque * 100).toFixed(1)}% fully opaque` : 'no picture');
  for (const [id, label] of [['#improve-accept', 'Accept'], ['#improve-discard', 'Discard']]) {
    const b = t.box(id);
    // (Measured on the window's picture, cut to the button's box: a node
    // drawn alone loses a translucent fill, and with it the ground its label
    // stands out from.)
    if (b && b.w > 0 && b.h > 0) t.shoot(id, label.toLowerCase());
    const pic = b && b.w > 0 && b.h > 0 && window ? crop(window, b) : null;
    const share = pic ? ink(pic) : 0;
    t.check(`the ${label} button shows its label`, pic && share >= 0.02,
      `box ${fmt(b)}, ink ${(share * 100).toFixed(1)}% of its pixels`);
  }
  const orig = t.box('#improve-original'), impr = t.box('#improve-improved');
  const origScroll = t.box('#improve-original-scroll'), imprScroll = t.box('#improve-improved-scroll');
  t.check('Original and Improved texts do not overlap', orig && impr && disjoint(orig, impr),
    `original ${fmt(orig)}, improved ${fmt(impr)}`);
  t.check('Original and Improved boxes do not overlap', origScroll && imprScroll && disjoint(origScroll, imprScroll),
    `original ${fmt(origScroll)}, improved ${fmt(imprScroll)}`);

  t.step('accepted');
  const accept = t.exists('#improve-accept');
  if (!t.check('the Accept button is there', accept)) return;
  t.click('#improve-accept');
  t.check('the composer holds the improved text', t.wait(FIELD, 10000, '--text', IMPROVED.split('\n')[0]));
  t.check('the strip says the draft was replaced', t.wait('#improve-accepted', 5000));
  const accepted = t.check('the Undo button is offered', t.wait('#improve-undo', 5000));
  if (accepted) await settled(t, '#improve-undo');
  const shot = t.shoot();
  const undo = accepted ? t.box('#improve-undo') : null;
  const undoPic = undo && undo.w > 0 && undo.h > 0 && shot ? crop(shot, undo) : null;
  if (accepted) {
    t.check('the Undo button shows its label', undoPic && ink(undoPic) >= 0.02,
      `box ${fmt(undo)}, ink ${undoPic ? (ink(undoPic) * 100).toFixed(1) : 0}% of its pixels`);
    t.check('the transcript still ends above the strip', (() => {
      const s = t.box('#improve-accepted'), l = t.box(JSON.stringify(LAST_LINE));
      return s && l && l.y + l.h <= s.y + 0.5;
    })());
    t.click('#improve-undo');
    t.check('Undo puts the original draft back', t.wait(FIELD, 10000, '--text', DRAFT));
    t.step('undone');
    t.shoot();
  }
}
