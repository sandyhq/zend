// Improve prompt (apps/zgx/plugins-dev/improve-prompt): a draft in a local Pi
// chat, improved through a hidden fork on the mock model, shown in the strip
// above the composer, then accepted, undone, and improved again and
// discarded. The strip's assertions are what the owner saw wrong
// (2026-12-02): it must take room above the composer instead of drawing over
// the transcript, be opaque, show its buttons' labels, and keep Original and
// Improved apart.
import {IMPROVED, LAST_LINE} from '../lib/provider.mjs';
import {crop, ink, opacity} from '../lib/png.mjs';

export const plugins = ['apps/zgx/plugins-dev/improve-prompt'];

const DRAFT = 'fix the parser bug, the last token gets lost';
const FIELD = '#chat-composer >> role:textbox';
const LAST = JSON.stringify(LAST_LINE);
const fmt = b => b ? `${b.x},${b.y} ${b.w}x${b.h}` : 'none';
const has = b => b && b.w > 0 && b.h > 0;
const within = (a, b) => a.x >= b.x - 0.5 && a.y >= b.y - 0.5 && a.x + a.w <= b.x + b.w + 0.5 && a.y + a.h <= b.y + b.h + 0.5;
const disjoint = (a, b) => a.x + a.w <= b.x || b.x + b.w <= a.x || a.y + a.h <= b.y || b.y + b.h <= a.y;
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
// What the composer's field draws once its lines are laid out (a line just
// made shows hidden for a frame or so): `want` as soon as it draws it, else
// what it draws after 5 seconds.
async function holds(t, want) {
  let now = t.drawn(FIELD);
  for (let i = 0; i < 25 && now !== want; i++) { await t.sleep(200); now = t.drawn(FIELD); }
  return now;
}
// The drafts the mock model was asked to rewrite (what stands between
// <draft> and </draft> in a request).
function asked(t) {
  return t.requests().map(r => {
    let text = r.last;
    try { const parts = JSON.parse(r.last); if (Array.isArray(parts)) text = parts.map(p => p.text ?? '').join(''); } catch {}
    const m = text.match(/<draft>\n([\s\S]*?)\n<\/draft>/);
    return m ? m[1] : null;
  }).filter(d => d !== null);
}
// A button shows its label: a shown text node saying it inside the button's
// box, and ink inside the button's rounded shape on the window's picture
// (its corners show what is behind it, not its label). Measured on the
// window's picture: a node drawn alone loses a translucent fill, and with it
// the ground its label stands out from.
function label(t, window, id, words) {
  const b = t.box(id);
  if (has(b)) t.shoot(id, words.toLowerCase());
  const node = has(b) ? t.textIn(id, words) : null;
  if (node) node.ok = has(node.box) && within(node.box, b);
  const pic = has(b) && window ? crop(window, b) : null;
  const share = pic ? ink(pic, {radius: b.h / 2}) : 0;
  t.check(`the ${words} button shows its label`, !!node?.ok && share >= 0.02,
    `box ${fmt(b)}, text node ${node ? `${node.id} "${node.text}" ${fmt(node.box)}${node.ok ? '' : ' (not inside it)'}` : 'none inside it'}, ink ${(share * 100).toFixed(1)}% inside its rounded shape`);
}
// The corner's radius of an opaque rounded box from its picture: where its
// diagonal first turns opaque (0.293 of the radius on a circle's arc), at
// most 32 points. A box that never turns opaque gets the largest, and fails
// its opacity on its middle anyway.
function cornerRadius(img, scale) {
  const most = Math.round(32 * scale);
  for (let d = 0; d <= Math.min(img.width, img.height) / 2; d++)
    if (img.rgba[(d * img.width + d) * 4 + 3] === 255) return Math.min(most, Math.ceil((d + 1) / 0.293));
  return most;
}
// The transcript's last line is where it can be read: inside the transcript's
// box and above `floor` (the strip's top, or the dock's).
function lastLine(t) { return t.box(LAST); }

export async function run(t) {
  t.step('chat open');
  const row = t.first(`#shell-sidebar >> "${t.chat.title}"`, `"${t.chat.title}"`);
  if (!t.check(`the sidebar lists "${t.chat.title}"`, row)) return;
  t.click(row);
  t.check('the chat page shows (#chat-session)', t.wait('#chat-session', 20000));
  t.check('the transcript shows the mock reply', t.wait(LAST, 20000));
  t.shoot();

  t.step('draft typed');
  t.check('the composer has a text field', t.wait(FIELD, 10000));
  t.type(FIELD, DRAFT);
  t.wait(FIELD, 5000, '--text', DRAFT);
  const typed = await holds(t, DRAFT);
  t.check('the composer holds the whole draft', typed === DRAFT, `holds ${JSON.stringify(typed)}`);
  await settled(t, LAST);
  // Where the transcript ends before any strip: the strip must move it.
  const before = lastLine(t);
  t.check("the transcript's last line shows", has(before), fmt(before));
  t.shoot();

  // With a template the Improve prompt row is reached through its Functions
  // panel, and the rewrite is asked of the model: no stand-in for either.
  // Zend's own composer has no zend.composer.functions slot: there the two
  // Functions steps are skipped and the result is set through the plugin's
  // state.
  t.step('functions panel');
  const functions = t.first('role:button "Functions"');
  let viaPanel = false;
  if (t.template) {
    if (!t.check('the composer has a Functions button', functions)) { t.shoot(); return; }
    t.click(functions);
    viaPanel = t.check('the Functions panel shows the Improve prompt row', t.wait('#improve-row', 15000));
    t.shoot();
    if (!viaPanel) return;
  } else {
    const why = "Zend's own composer has no Functions slot";
    t.skip('the composer has a Functions button', why);
    t.skip('the Functions panel shows the Improve prompt row', why);
    t.note("this composer has no Functions panel (slot zend.composer.functions): the plugin's row has nowhere to go");
    t.shoot();
  }

  const asks = asked(t).length;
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
    t.shoot();
  }

  t.step('strip done');
  const done = t.wait('#improve-original', 90000);
  t.check('the strip shows Original and Improved', done);
  if (viaPanel) {
    const drafts = asked(t).slice(asks);
    t.check('the model was asked to rewrite the whole draft', drafts.length === 1 && drafts[0] === DRAFT,
      `asked ${JSON.stringify(drafts)}`);
  }
  if (done) { await settled(t, '#improve-strip'); await settled(t, LAST); }
  const window = t.shoot();
  if (!done) return;
  const strip = t.box('#improve-strip');
  const dock = t.box('#chat-composer-dock');
  const pill = t.box(FIELD);
  const transcript = t.box('#transcript');
  const last = lastLine(t);
  t.check('the strip has a size', has(strip), fmt(strip));
  t.check('the strip takes room in the composer dock (not drawn over the transcript)',
    strip && dock && strip.y >= dock.y - 0.5 && strip.y + strip.h <= dock.y + dock.h + 0.5,
    `strip ${fmt(strip)}, dock ${fmt(dock)}`);
  t.check("the strip sits above the composer's text field, not over it",
    strip && pill && strip.y + strip.h <= pill.y + 0.5, `strip ${fmt(strip)}, text field ${fmt(pill)}`);
  t.check("the transcript's last line stays above the strip (the strip does not cover it)",
    strip && last && transcript && last.y >= transcript.y - 0.5 && last.y + last.h <= strip.y + 0.5,
    `last line ${fmt(last)}, strip ${fmt(strip)}, transcript ${fmt(transcript)}`);
  // The room is the strip's: the line went up by the strip's height at least.
  const moved = before && last ? before.y - last.y : 0;
  t.check("the transcript's last line moved up by the strip's height as it showed",
    strip && before && last && moved >= strip.h - 1,
    `last line ${fmt(before)} before, ${fmt(last)} now: up ${moved}; strip ${strip ? strip.h : 'none'} high`);
  const stripPic = t.shoot('#improve-strip', 'strip');
  const radius = stripPic && strip ? cornerRadius(stripPic, stripPic.width / strip.w) : 0;
  const o = stripPic && opacity(stripPic, {radius});
  t.check('the strip is opaque up to its rounded corners (the transcript does not show through)', o && o.min === 255,
    o ? `least alpha ${o.min}, ${(o.opaque * 100).toFixed(1)}% fully opaque, corners of ${radius} px left out` : 'no picture');
  label(t, window, '#improve-accept', 'Accept');
  label(t, window, '#improve-discard', 'Discard');
  const orig = t.box('#improve-original'), impr = t.box('#improve-improved');
  const origScroll = t.box('#improve-original-scroll'), imprScroll = t.box('#improve-improved-scroll');
  t.check('Original and Improved texts do not overlap', orig && impr && disjoint(orig, impr),
    `original ${fmt(orig)}, improved ${fmt(impr)}`);
  t.check('Original and Improved boxes do not overlap', origScroll && imprScroll && disjoint(origScroll, imprScroll),
    `original ${fmt(origScroll)}, improved ${fmt(imprScroll)}`);

  t.step('accepted');
  if (!t.check('the Accept button is there', t.exists('#improve-accept'))) { t.shoot(); return; }
  t.click('#improve-accept');
  t.wait(FIELD, 10000, '--text', IMPROVED.split('\n')[0]);
  const now = await holds(t, IMPROVED);
  t.check('the composer holds the whole improved text', now === IMPROVED, `holds ${JSON.stringify(now)}`);
  t.check('the strip says the draft was replaced', t.wait('#improve-accepted', 5000));
  const accepted = t.check('the Undo button is offered', t.wait('#improve-undo', 5000));
  if (accepted) { await settled(t, '#improve-undo'); await settled(t, LAST); }
  const shot = t.shoot();
  if (!accepted) return;
  label(t, shot, '#improve-undo', 'Undo');
  {
    const s = t.box('#improve-accepted'), l = lastLine(t);
    t.check('the transcript still ends above the strip', s && l && l.y + l.h <= s.y + 0.5, `last line ${fmt(l)}, strip text ${fmt(s)}`);
  }

  t.step('undone');
  t.click('#improve-undo');
  t.wait(FIELD, 10000, '--text', DRAFT);
  const back = await holds(t, DRAFT);
  t.check('Undo puts the whole original draft back', back === DRAFT, `holds ${JSON.stringify(back)}`);
  t.check('the strip goes with Undo', t.wait('#improve-strip', 5000, '--gone'));
  await settled(t, LAST);
  t.shoot();

  // Improved again, then discarded: the draft stays as it was, the strip
  // goes, and the transcript gets its room back.
  t.step('discarded');
  if (viaPanel) {
    t.click(t.first('role:button "Functions"') ?? 'role:button "Functions"');
    if (!t.check('the Functions panel shows the Improve prompt row again', t.wait('#improve-row', 15000))) { t.shoot(); return; }
    t.click('#improve-row');
  } else {
    const named = String(t.state().text ?? '');
    const name = (named.match(/^\s*(\S*improve\S*::job|\S+::job)\b/m) ?? [])[1] ?? 'job';
    t.set(name, JSON.stringify({id: 2, chat: t.chat.id, draft: DRAFT, phase: 'done', improved: IMPROVED, applied: false}));
  }
  if (!t.check('the strip shows a result again', t.wait('#improve-original', 90000))) { t.shoot(); return; }
  if (!t.check('the Discard button is there', t.exists('#improve-discard'))) { t.shoot(); return; }
  t.click('#improve-discard');
  t.check('the strip goes with Discard', t.wait('#improve-strip', 5000, '--gone'));
  const kept = await holds(t, DRAFT);
  t.check('Discard leaves the whole draft as it was', kept === DRAFT, `holds ${JSON.stringify(kept)}`);
  await settled(t, LAST);
  const after = lastLine(t);
  t.check("the transcript's last line is back where it was before the strip",
    before && after && Math.abs(after.y - before.y) <= 1, `last line ${fmt(before)} before, ${fmt(after)} now`);
  t.shoot();
}
