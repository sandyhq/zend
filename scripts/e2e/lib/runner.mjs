// The e2e runner (scripts/e2e/run.sh calls it once the binaries are built):
// for each flow named, a stand-in Zend of its own, then the flow's steps,
// each with a picture and its assertions. See scripts/e2e/README.md.
//
//   node scripts/e2e/lib/runner.mjs <flow> [<flow>...]
//
// env: E2E_BIN (zend-engine, zend-zgx, zgx, rpc_call), PI_BIN (a folder with
// pi), E2E_OUT (default target/e2e), E2E_TEMPLATE (a template folder to run
// the window with). Exit 0 when every assertion passed, 1 when one failed,
// 2 when the stand-in couldn't be set up.
import {spawn, spawnSync} from 'node:child_process';
import {appendFileSync, copyFileSync, cpSync, existsSync, mkdirSync, mkdtempSync, openSync, readFileSync, rmSync, writeFileSync} from 'node:fs';
import {randomUUID} from 'node:crypto';
import {createServer} from 'node:net';
import {tmpdir} from 'node:os';
import {basename, dirname, join, resolve} from 'node:path';
import {fileURLToPath, pathToFileURL} from 'node:url';
import {decode, encode, over} from './png.mjs';

const here = dirname(fileURLToPath(import.meta.url));
const root = resolve(here, '../../..');
const need = k => process.env[k] ?? setup(`${k} is not set`);
const BIN = need('E2E_BIN');
const PI_BIN = need('PI_BIN');
const OUT = resolve(process.env.E2E_OUT ?? join(root, 'target/e2e'));
const TEMPLATE = process.env.E2E_TEMPLATE ? resolve(process.env.E2E_TEMPLATE) : null;

class SetupError extends Error {}
function setup(why) { throw new SetupError(why); }
const sleep = ms => new Promise(r => setTimeout(r, ms));
const until = async (what, fn, ms = 30000, every = 200) => {
  const end = Date.now() + ms;
  for (;;) {
    const v = await fn();
    if (v) return v;
    if (Date.now() > end) setup(`timed out waiting for ${what}`);
    await sleep(every);
  }
};

// --- processes, each in a group of its own, ended together; on a signal
// too (Ctrl+C, the server's runner stopping), with the scratch folder.
const groups = [];
const scratch = new Set();
function start(name, cmd, args, {env, log, cwd} = {}) {
  const out = log ? openLog(log) : 'ignore';
  const child = spawn(cmd, args, {env, cwd, detached: true, stdio: ['ignore', out, out]});
  child.on('error', e => appendFileSync(log ?? '/dev/null', `spawn ${name}: ${e}\n`));
  groups.push(child);
  return child;
}
function openLog(path) { writeFileSync(path, ''); return openSync(path, 'a'); }
// (Idempotent: each call ends the groups it finds and forgets them.)
async function stopAll() {
  const now = groups.splice(0);
  for (const c of now) { try { process.kill(c.detached === false ? c.pid : -c.pid, 'SIGTERM'); } catch {} }
  if (now.length) await sleep(700);
  for (const c of now) { try { process.kill(c.detached === false ? c.pid : -c.pid, 'SIGKILL'); } catch {} }
}
function dropScratch() {
  for (const dir of scratch) if (!process.env.E2E_KEEP) rmSync(dir, {recursive: true, force: true});
  scratch.clear();
}
let stopping = false;
for (const [signal, code] of [['SIGINT', 130], ['SIGTERM', 143], ['SIGHUP', 129]]) {
  process.on(signal, async () => {
    if (stopping) return;
    stopping = true;
    console.error(`== ${signal}: stopping the stand-in`);
    await stopAll();
    dropScratch();
    process.exit(code);
  });
}
// The last word: whatever is still running when node exits goes too.
process.on('exit', () => {
  for (const c of groups) { try { process.kill(c.detached === false ? c.pid : -c.pid, 'SIGKILL'); } catch {} }
});

// --- the MCP server, as agents reach Zend.
function mcpClient(env) {
  const mcp = spawn(join(BIN, 'zend-engine'), ['mcp'], {env, stdio: ['pipe', 'pipe', 'ignore']});
  mcp.detached = false;
  groups.push(mcp);
  const pending = new Map();
  let next = 1, buffer = '';
  mcp.stdout.on('data', d => {
    buffer += d;
    for (let i; (i = buffer.indexOf('\n')) >= 0;) {
      const line = buffer.slice(0, i); buffer = buffer.slice(i + 1);
      if (!line.trim()) continue;
      const msg = JSON.parse(line);
      pending.get(msg.id)?.(msg); pending.delete(msg.id);
    }
  });
  const rpc = (method, params) => new Promise((ok, fail) => {
    const id = next++;
    const timer = setTimeout(() => fail(new Error(`MCP ${method} timed out`)), 180_000);
    pending.set(id, msg => { clearTimeout(timer); ok(msg); });
    mcp.stdin.write(JSON.stringify({jsonrpc: '2.0', id, method, params}) + '\n');
  });
  return {
    async init() {
      await rpc('initialize', {protocolVersion: '2024-11-05', capabilities: {}, clientInfo: {name: 'zend-e2e', version: '0'}});
      mcp.stdin.write(JSON.stringify({jsonrpc: '2.0', method: 'notifications/initialized'}) + '\n');
    },
    async tool(name, args) {
      const msg = await rpc('tools/call', {name, arguments: args});
      if (msg.error) throw new Error(`${name}: ${JSON.stringify(msg.error)}`);
      const text = (msg.result.content ?? []).map(c => c.text ?? '').join('');
      if (msg.result.isError) throw new Error(`${name}: ${text}`);
      try { return JSON.parse(text); } catch { return text; }
    },
    close() { mcp.kill(); },
  };
}

// --- one flow.
async function runFlow(name) {
  const file = join(here, '..', 'flows', `${name}.mjs`);
  if (!existsSync(file)) setup(`no flow ${name} (scripts/e2e/flows/${name}.mjs)`);
  const flow = await import(pathToFileURL(file).href);
  const out = join(OUT, name);
  rmSync(out, {recursive: true, force: true});
  mkdirSync(join(out, 'logs'), {recursive: true});
  const t = mkdtempSync(join(tmpdir(), `zend-e2e-${name}-`));
  scratch.add(t);
  const dirs = {home: join(t, 'home'), apphome: join(t, 'apphome'), data: join(t, 'data'), agent: join(t, 'agent'),
    project: join(t, 'project'), run: join(t, 'run'), tmp: join(t, 'tmp')};
  for (const d of Object.values(dirs)) mkdirSync(d, {recursive: true, mode: 0o700});
  const logs = {xvfb: join(t, 'xvfb.log'), provider: join(t, 'provider.log'), requests: join(t, 'requests.log'),
    engine: join(t, 'engine.log'), app: join(t, 'app.log')};
  const steps = [];
  const record = {flow: name, template: TEMPLATE ? basename(TEMPLATE) : null, steps};
  let current = null;
  const ctx = {name, out, dirs, logs, steps};
  try {
    // A display of its own: never the person's screen.
    const xvfb = spawn('Xvfb', ['-r', '-noreset', '-displayfd', '1', '-screen', '0', '1440x900x24', '-ac', '-nolisten', 'tcp'],
      {detached: true, stdio: ['ignore', 'pipe', 'ignore']});
    groups.push(xvfb);
    const display = ':' + await new Promise((ok, fail) => {
      let s = '';
      xvfb.stdout.on('data', d => { s += d; if (s.includes('\n')) ok(s.trim()); });
      xvfb.on('exit', () => fail(new SetupError('Xvfb did not start')));
      setTimeout(() => fail(new SetupError('Xvfb did not say its display')), 15000);
    });

    // The mock model.
    const provider = spawn('node', [join(here, 'provider.mjs')], {detached: true, stdio: ['ignore', 'pipe', 'ignore'],
      env: {PATH: process.env.PATH, PROVIDER_LOG: logs.requests}});
    groups.push(provider);
    const providerPort = await new Promise((ok, fail) => {
      provider.stdout.once('data', d => ok(String(d).trim()));
      setTimeout(() => fail(new SetupError('the mock provider did not start')), 10000);
    });
    writeFileSync(join(dirs.agent, 'models.json'), JSON.stringify({providers: {mock: {
      baseUrl: `http://127.0.0.1:${providerPort}/v1`, api: 'openai-completions', apiKey: 'mock',
      models: [{id: 'mock-model', reasoning: false}]}}}));
    writeFileSync(join(dirs.agent, 'settings.json'), '{}');

    // The data folder: plugins allowed as a preview arranges it (their
    // folders, own, allowed what they ask), and the template, before
    // anything starts.
    for (const plugin of flow.plugins ?? []) seedPlugin(dirs.data, join(root, plugin));
    if (TEMPLATE) seedTemplate(dirs.data, TEMPLATE);
    // A project: a git folder with one file.
    writeFileSync(join(dirs.project, 'README.md'), '# e2e project\n');
    spawnSync('git', ['init', '-q', dirs.project]);

    const port = await freePort();
    const base = {PATH: `${PI_BIN}:${BIN}:${process.env.PATH}`, LANG: 'C.UTF-8', USER: 'e2e', LOGNAME: 'e2e', SHELL: '/bin/bash',
      XDG_RUNTIME_DIR: dirs.run, TMPDIR: dirs.tmp,
      // No login shell for the agents' environment: the host's profiles stay out of the run.
      ZEND_NO_LOGIN_SHELL: '1'};
    const engineEnv = {...base, HOME: dirs.home, ZEND_DATA_DIR: dirs.data, ZEND_IPC_PORT: String(port),
      PI_CODING_AGENT_DIR: dirs.agent, PI_OFFLINE: '1', PI_SKIP_VERSION_CHECK: '1'};
    start('engine', join(BIN, 'zend-engine'), ['headless'], {env: engineEnv, log: logs.engine});
    await until('the engine', () => existsSync(logs.engine) && readFileSync(logs.engine, 'utf8').includes('IPC server listening'), 60000, 300);

    // Its project and a local Pi chat with one finished turn.
    const rpc = (method, params) => {
      const r = spawnSync(join(BIN, 'rpc_call'), [String(port), dirs.data, method, JSON.stringify(params)], {encoding: 'utf8', timeout: 60000});
      if (r.status !== 0) setup(`${method}: ${(r.stderr || r.stdout).trim()}`);
      try { return JSON.parse(r.stdout); } catch { return r.stdout.trim(); }
    };
    let chat = null;
    if (flow.chat !== false) {
      const mcp = mcpClient({PATH: engineEnv.PATH, HOME: dirs.home, ZEND_DATA_DIR: dirs.data, ZEND_IPC_PORT: String(port)});
      try {
        await mcp.init();
        // A project is a space on this device, as the window's folder picker makes it.
        const devices = (await mcp.tool('list_devices', {})).devices ?? [];
        const device = devices.find((d) => d.local)?.id;
        if (!device) setup(`no local device in ${JSON.stringify(devices).slice(0, 300)}`);
        const spaceId = randomUUID();
        rpc('Mutate', {op: 'createSpace', spaceId, deviceId: device, path: dirs.project, name: 'project', gitDetected: true});
        await until('the project to list', async () =>
          ((await mcp.tool('list_projects', {})).projects ?? []).some((p) => p.id === spaceId), 15000, 300);
        let created;
        for (let attempt = 1; ; attempt++) {
          try {
            created = await mcp.tool('create_chat', {harness: 'pi', model: 'mock/mock-model', kind: 'chat', project: spaceId,
              title: 'E2E chat', prompt: 'Say hello, then list two facts about the parser.', wait: true, timeout_secs: 120});
            break;
          } catch (e) {
            if (attempt >= 8 || !/retry/i.test(String(e))) throw e;
            await sleep(1000);
          }
        }
        const id = created.chat_id ?? created.chatId ?? created.id ?? (JSON.stringify(created).match(/[0-9a-f]{8}-[0-9a-f-]{27}/) ?? [])[0];
        if (!id) setup(`no chat id in ${JSON.stringify(created).slice(0, 300)}`);
        await until('the seeded turn to settle', async () => {
          const c = await mcp.tool('get_chat', {chat: id});
          return (c.status ?? c.sidebarStatus ?? '') !== 'working';
        }, 60000, 300);
        chat = {id, title: 'E2E chat'};
      } finally { mcp.close(); }
    }

    // The window, drawn on that display and never mapped (ZGX_OFFSCREEN),
    // serving `zgx inspect`.
    for (const app of ['zend-zgx', 'zend']) {
      const d = join(dirs.apphome, '.local/share', app);
      mkdirSync(d, {recursive: true});
      for (const m of ['onboarded', 'welcomed']) writeFileSync(join(d, m), '');
    }
    const appEnv = {...base, HOME: dirs.apphome, DISPLAY: display, ZGX_CHECK: '0', ZGX_OFFSCREEN: '1', ZGX_POPUP_WINDOWS: '0',
      ZGX_ACCESSIBILITY: '0', ZGX_INSPECT_SOCKET: '1', ZGX_CLIPBOARD: 'memory',
      ZEND_ZGX_ENGINE_SPAWN: '0', ZEND_ZGX_ENGINE_PORT: String(port), ZEND_ZGX_ENGINE_DATA: dirs.data, ZEND_ZGX_PLUGIN_LOG: '1',
      ZEND_IPC_PORT: String(port), ZEND_DATA_DIR: dirs.data,
      // Its interface from this checkout: a debug build looks where it was built (the container's /src).
      ZEND_ZGX_UI: join(root, 'apps/zgx/ui'),
      // X client libraries this machine lacks, taken from the build container (run.sh).
      ...(existsSync(join(BIN, 'lib')) ? {LD_LIBRARY_PATH: join(BIN, 'lib')} : {})};
    const app = start('window', join(BIN, 'zend-zgx'), ['main'], {env: appEnv, log: logs.app});
    const sock = join(dirs.tmp, `zgx-inspect-${process.getuid()}`, `${app.pid}.sock`);
    await until('the window\'s inspect socket', () => existsSync(sock) || app.exitCode !== null, 90000, 300);
    if (app.exitCode !== null) setup(`the window exited (${app.exitCode}); app.log has why`);

    const inspect = makeInspect(app.pid, {...base, HOME: dirs.apphome});
    try {
      await until('the window\'s first view', () => inspect.ok('find', '#shell-sidebar'), 90000, 500);
    } catch (e) {
      // What it shows instead, for whoever reads the logs.
      const tree = inspect.run('tree', '--depth', '8');
      writeFileSync(join(out, 'logs', 'first-view.tree.txt'), tree.text ?? tree.error ?? JSON.stringify(tree));
      inspect.run('snapshot', inspect.rootTarget(), '--out', join(out, '00-first-view.png'));
      throw e;
    }

    // A snapshot draws one node alone (`Ui::draw`: Linux can't read the
    // window's last frame), and a popover (a menu, the Functions panel) is
    // drawn in a layer of its own over the window, not in its root: each
    // popover shown is drawn alone too and put over the root's picture at
    // its box. (The host's toasts are left out: in a stand-in that's the
    // template preview's bar, which the person's kept template doesn't
    // have.)
    const withPopovers = (img, tree, root, file) => {
      const BOX = /^(\s*)@(\d+) (.*?) ?(-?\d+(?:\.\d+)?),(-?\d+(?:\.\d+)?) (\d+(?:\.\d+)?)x(\d+(?:\.\d+)?)((?: [a-z]+)*)$/;
      const lines = tree.split('\n').map(l => l.match(BOX)).filter(Boolean)
        .map(m => ({indent: m[1].length, id: '@' + m[2], what: m[3], x: +m[4], y: +m[5], w: +m[6], h: +m[7],
          hidden: / hidden\b/.test(m[8])}));
      const top = lines.find(l => root.startsWith('@') ? l.id === root : l.what === root || l.what.startsWith(root + ' '));
      if (!top) return img;
      const scale = img.width / top.w;
      let inside = null, open = null, out = img;
      const drawn = [];
      for (const l of lines) {
        if (l === top) { inside = l.indent; continue; }
        if (inside === null) continue;
        if (l.indent <= inside) break;
        if (open !== null && l.indent > open) continue;
        open = null;
        if (l.hidden || !(l.w > 0 && l.h > 0) || !/^(#\S+ )?(dialog|menu)\b/.test(l.what)) continue;
        open = l.indent;
        const part = file.replace(/\.png$/, `.${l.id.slice(1)}.png`);
        const r = inspect.run('snapshot', l.id, '--out', part);
        // One that closed between the tree and its picture (a tooltip fading)
        // isn't in the window's picture either.
        if (!r.ok && /doesn't show/.test(r.error ?? '')) { t.note(`popover ${l.id} ${l.what} closed before its picture`); continue; }
        if (!r.ok || !existsSync(part)) { t.check(`a picture of the popover ${l.id}`, false, r.error ?? r.text); continue; }
        try { out = over(out, decode(part), (l.x - top.x) * scale, (l.y - top.y) * scale); drawn.push(`${l.id} ${l.what} ${l.x},${l.y} ${l.w}x${l.h}`); }
        catch (e) { t.check(`a picture of the popover ${l.id}`, false, e.message); }
        rmSync(part, {force: true});
      }
      if (drawn.length) { writeFileSync(file, encode(out)); t.note(`popovers drawn over the window: ${drawn.join('; ')}`); }
      return out;
    };

    // The flow.
    let n = 0;
    const t = {
      chat, display, inspect,
      /** The template the window runs (its folder's name), or null for Zend's own. */
      template: TEMPLATE ? basename(TEMPLATE) : null,
      /** What the mock model was asked so far: [{n, last}], oldest first. */
      requests() {
        if (!existsSync(logs.requests)) return [];
        return readFileSync(logs.requests, 'utf8').split('\n').filter(Boolean).map(l => JSON.parse(l));
      },
      ...inspect.verbs,
      step(title) {
        n += 1;
        current = {n, slug: `${String(n).padStart(2, '0')}-${title.toLowerCase().replace(/[^a-z0-9]+/g, '-').replace(/^-|-$/g, '')}`,
          title, picture: null, checks: [], notes: []};
        steps.push(current);
        console.log(`-- ${current.slug}`);
        return current;
      },
      /** The picture of this step: `target` (the whole window by default)
       *  drawn as it is now, the whole window with its popovers drawn over
       *  it. Returns the decoded picture, or null (a FAIL: every picture a
       *  step asks for must be there). */
      shoot(target = null, suffix = '') {
        const at = target ?? inspect.rootTarget();
        const file = join(out, `${current.slug}${suffix ? '-' + suffix : ''}.png`);
        // The tree beside it, for whoever reads the picture.
        const tree = inspect.run('tree', '--all', '--budget', '1000000');
        writeFileSync(join(out, 'logs', `${current.slug}${suffix ? '-' + suffix : ''}.tree.txt`), tree.text ?? tree.error ?? '');
        const r = inspect.run('snapshot', at, '--out', file);
        let img = null, why = r.error ?? r.text;
        if (r.ok && existsSync(file)) {
          try { img = decode(file); } catch (e) { why = e.message; }
          if (img && !(img.width > 0 && img.height > 0)) { img = null; why = 'an empty picture'; }
        }
        if (!img) { t.check(`a picture of ${at}${suffix ? ` (${suffix})` : ''}`, false, why); return null; }
        if (target === null) img = withPopovers(img, tree.text ?? '', at, file);
        (current.pictures ??= []).push(basename(file));
        if (!current.picture) current.picture = basename(file);
        return img;
      },
      check(what, ok, detail = '') {
        current.checks.push({what, ok: !!ok, detail: String(detail)});
        console.log(`   ${ok ? 'ok  ' : 'FAIL'} ${what}${detail ? ' — ' + detail : ''}`);
        return !!ok;
      },
      /** An assertion that does not apply here: reported as skipped, neither pass nor fail. */
      skip(what, why) {
        current.checks.push({what, ok: true, skipped: true, detail: String(why)});
        console.log(`   skip ${what} — ${why}`);
        return true;
      },
      note(text) { current.notes.push(text); console.log(`   note: ${text}`); },
      sleep,
      /** The first of `targets` that the window has, or null. */
      first(...targets) { return targets.find(x => inspect.ok('find', x)) ?? null; },
    };
    try {
      await flow.run(t);
      // A step whose assertion failed (the flow may stop there): the window
      // as it is now, for whoever reads why.
      if (current?.checks.some(c => !c.ok)) { try { t.shoot(null, 'final'); } catch {} }
    } catch (e) {
      if (e instanceof SetupError) throw e;
      if (!current) t.step('flow');
      t.check(`the flow ran to its end`, false, e.message.split('\n')[0]);
      try { t.shoot(null, 'at-error'); } catch {}
    }
    // Every step declared has its picture.
    for (const s of steps) if (!(s.pictures ?? []).length)
      s.checks.push({what: 'the step has a picture', ok: false, detail: 'none taken'});
  } finally {
    await stopAll();
    for (const [k, p] of Object.entries(logs)) if (existsSync(p)) copyFileSync(p, join(out, 'logs', `${k}.log`));
    writeIndex(out, record);
    if (!process.env.E2E_KEEP) rmSync(t, {recursive: true, force: true});
    else console.log(`kept ${t}`);
    scratch.delete(t);
  }
  const failed = steps.flatMap(s => s.checks.filter(c => !c.ok).map(c => `${s.slug}: ${c.what}`));
  return {failed, record};
}

function makeInspect(pid, env) {
  const zgx = join(BIN, 'zgx');
  const run = (...args) => {
    const r = spawnSync(zgx, ['inspect', '--app', String(pid), '--json', ...args], {env, encoding: 'utf8', timeout: 120000});
    try { const j = JSON.parse(r.stdout); return {...j, code: r.status}; }
    catch { return {ok: false, error: (r.stderr || r.stdout || `exit ${r.status}`).trim(), code: r.status}; }
  };
  const must = (...args) => {
    const r = run(...args);
    if (!r.ok) throw new Error(`zgx inspect ${args.join(' ')}: ${r.error ?? r.text}`);
    return r;
  };
  const BOX = /(-?\d+(?:\.\d+)?),(-?\d+(?:\.\d+)?) (\d+(?:\.\d+)?)x(\d+(?:\.\d+)?)/;
  const inspect = {
    run, must,
    ok: (...args) => run(...args).ok,
    tree: (target, ...more) => must('tree', ...(target ? [target] : []), ...more).text ?? '',
    /** A node's box in window points, {x, y, w, h}, or null. */
    box(target) {
      const r = run('node', target);
      if (!r.ok) return null;
      const m = (r.text ?? '').match(BOX);
      return m ? {x: +m[1], y: +m[2], w: +m[3], h: +m[4]} : null;
    },
    rootTarget() {
      // The app's own root: the window's first nodes are the host's layers (toasts), drawn alone they're empty.
      if (run('find', '#shell').ok) return '#shell';
      const first = (must('tree', '--depth', '1').text ?? '').split('\n').find(l => /^@\d+/.test(l));
      return first ? first.match(/^@\d+/)[0] : '@1';
    },
  };
  inspect.verbs = {
    click: target => must('click', target),
    type: (target, text) => must('type', target, text),
    key: key => must('key', key),
    wait: (target, ms = 20000, ...more) => run('wait', target, '--timeout', String(ms), ...more).ok,
    find: target => run('find', target),
    exists: target => run('find', target).ok,
    tree: inspect.tree,
    box: inspect.box,
    state: (...a) => run('state', ...a),
    set: (name, json) => run('set', name, json),
    /** One of a node's fields as `zgx inspect node` gives it (value: a
     *  field's whole text, up to 200 characters; text: its own or its first
     *  text inside), or null. */
    field(target, key) {
      const r = run('node', target);
      if (!r.ok) return null;
      if (r.data && typeof r.data === 'object' && key in r.data) return String(r.data[key]);
      const line = (r.text ?? '').split('\n').find(l => l.startsWith(`${key}: `));
      return line ? line.slice(key.length + 2) : null;
    },
    /** What a field draws, whole: its text nodes' texts (each whole, up to
     *  400 characters), top to bottom, one line each. (Its `value` is
     *  clipped at 200 characters, its line breaks shown as ⏎.) */
    drawn(target) {
      const r = run('tree', target, '--all', '--budget', '100000');
      if (!r.ok) return null;
      const LINE = /^\s*(@\d+) "(?:.*)" (-?\d+(?:\.\d+)?),(-?\d+(?:\.\d+)?) (\d+(?:\.\d+)?)x(\d+(?:\.\d+)?)$/;
      const lines = (r.text ?? '').split('\n').map(l => l.match(LINE)).filter(Boolean)
        .map(m => ({id: m[1], y: +m[3], x: +m[2]}))
        .sort((a, b) => a.y - b.y || a.x - b.x)
        .map(l => ((run('node', l.id).text ?? '').match(/^text: (.*)$/m) ?? [])[1] ?? '');
      return lines.join('\n');
    },
    /** The text node that draws `words` inside `target` (not `target`
     *  itself, whose name may say them without drawing them), shown, as
     *  {id, text, box}, or null. */
    textIn(target, words) {
      const self = run('node', target);
      const own = ((self.text ?? '').match(/^node: (@\d+)/m) ?? [])[1];
      const r = run('find', `${target} >> ${JSON.stringify(words)}`);
      if (!r.ok) return null;
      const LINE = /^(@\d+) (.*?)(-?\d+(?:\.\d+)?),(-?\d+(?:\.\d+)?) (\d+(?:\.\d+)?)x(\d+(?:\.\d+)?)( hidden)?$/;
      for (const l of (r.text ?? '').split('\n')) {
        const m = l.trim().match(LINE);
        if (!m || m[1] === own || m[7]) continue;
        const id = m[1];
        const text = run('node', id);
        const said = ((text.text ?? '').match(/^text: (.*)$/m) ?? [])[1];
        if (said !== words) continue;
        return {id, text: said, box: {x: +m[3], y: +m[4], w: +m[5], h: +m[6]}};
      }
      return null;
    },
  };
  return inspect;
}

function seedPlugin(data, folder) {
  const manifest = JSON.parse(readFileSync(join(folder, 'zend-plugin.json'), 'utf8'));
  const plugins = join(data, 'plugins');
  mkdirSync(plugins, {recursive: true});
  cpSync(folder, join(plugins, manifest.id), {recursive: true});
  const statePath = join(plugins, '.state.json');
  const state = existsSync(statePath) ? JSON.parse(readFileSync(statePath, 'utf8')) : {own: [], decisions: {}};
  state.own = [...new Set([...(state.own ?? []), manifest.id])];
  state.decisions[manifest.id] = {allowed: true, author_key: null, permissions: [...(manifest.permissions ?? [])].sort(), off: false};
  writeFileSync(statePath, JSON.stringify(state, null, 2));
}

function seedTemplate(data, folder) {
  const manifest = JSON.parse(readFileSync(join(folder, 'zend-template.json'), 'utf8'));
  const id = manifest.id ?? basename(folder);
  const templates = join(data, 'templates');
  mkdirSync(templates, {recursive: true});
  cpSync(folder, join(templates, id), {recursive: true, filter: src => !/\.bak/.test(src)});
  writeFileSync(join(templates, '.active'), id);
}

function freePort() {
  return new Promise(ok => {
    const s = createServer().listen(0, '127.0.0.1', () => { const p = s.address().port; s.close(() => ok(p)); });
  });
}

function writeIndex(out, record) {
  const rows = ['| Step | Picture | Assertion | Result | Detail |', '|---|---|---|---|---|'];
  const tsv = ['step\tpicture\tassertion\tresult\tdetail'];
  const cell = s => String(s ?? '').replace(/\|/g, '\\|').replace(/\n/g, ' ');
  for (const s of record.steps) {
    const pic = (s.pictures ?? []).join(', ') || '(none)';
    const checks = s.checks.length ? s.checks : [{what: '(picture only)', ok: null, detail: s.notes.join('; ')}];
    for (const c of checks) {
      const result = c.skipped ? 'skipped' : c.ok === null ? '' : c.ok ? 'pass' : 'FAIL';
      rows.push(`| ${cell(s.slug)} | ${cell(pic)} | ${cell(c.what)} | ${result} | ${cell(c.detail)} |`);
      tsv.push([s.slug, pic, c.what, result, c.detail].map(v => String(v ?? '').replace(/[\t\n]/g, ' ')).join('\t'));
    }
    if (s.checks.length && s.notes.length) rows.push(`| ${cell(s.slug)} | | note | | ${cell(s.notes.join('; '))} |`);
  }
  const head = [`# e2e: ${record.flow}`, '', `Template: ${record.template ?? "Zend's own"}`, ''];
  writeFileSync(join(out, 'index.md'), [...head, ...rows, ''].join('\n'));
  writeFileSync(join(out, 'index.tsv'), tsv.join('\n') + '\n');
  writeFileSync(join(out, 'index.json'), JSON.stringify(record, null, 2));
}

// --- main.
const flows = process.argv.slice(2);
if (!flows.length) { console.error('usage: runner.mjs <flow> [<flow>...]'); process.exit(2); }
let exit = 0;
const summary = [];
for (const name of flows) {
  console.log(`== flow ${name}${TEMPLATE ? ` (template ${basename(TEMPLATE)})` : ''}`);
  try {
    const {failed} = await runFlow(name);
    if (failed.length) { exit = Math.max(exit, 1); summary.push(`FAIL ${name}:\n${failed.map(f => '  - ' + f).join('\n')}`); }
    else summary.push(`PASS ${name}`);
  } catch (e) {
    await stopAll();
    exit = 2;
    summary.push(`SETUP ${name}: ${e.message}`);
    if (!(e instanceof SetupError)) console.error(e.stack);
  }
  console.log(`pictures and index: ${join(OUT, name)}`);
}
console.log('== summary');
console.log(summary.join('\n'));
process.exit(exit);
