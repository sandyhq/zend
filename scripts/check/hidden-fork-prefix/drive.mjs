// The client half of hidden-fork-prefix.sh: with a running engine (own data
// folder, ZEND_HIDDEN_FORK_PROBE=1), a real Pi and the fake provider
// (provider.mjs, its requests in $PROVIDER_LOG), it makes a Pi chat, runs one
// normal turn, then two hidden forks through the HiddenForkProbe RPC, and
// compares what the provider received. Prints the sizes and PASS or FAIL;
// exit 0 pass, 1 fail, 2 setup.
//
// env: ZEND_BIN (zend-engine: \`zend-engine mcp\`), RPC_BIN (examples/rpc_call), PORT, DATA,
// HOME_DIR, AGENT_DIR (Pi's PI_CODING_AGENT_DIR), PROVIDER_LOG, MARKER.
import {spawn, spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {existsSync, readdirSync, readFileSync, statSync} from 'node:fs';
import {join} from 'node:path';

const env = k => process.env[k] ?? (console.error(`setup: ${k} is not set`), process.exit(2));
const [ZEND_BIN, RPC_BIN, PORT, DATA, HOME_DIR, AGENT_DIR, PROVIDER_LOG, MARKER] =
  ['ZEND_BIN', 'RPC_BIN', 'PORT', 'DATA', 'HOME_DIR', 'AGENT_DIR', 'PROVIDER_LOG', 'MARKER'].map(env);

const failures = [];
const check = (ok, what) => { console.log(`${ok ? 'ok  ' : 'FAIL'} ${what}`); if (!ok) failures.push(what); };

// --- Zend's MCP server over stdio, as an agent uses it (the agent token).
const mcp = spawn(ZEND_BIN, ['mcp'], {
  env: {PATH: process.env.PATH, HOME: HOME_DIR, ZEND_DATA_DIR: DATA, ZEND_IPC_PORT: PORT},
  stdio: ['pipe', 'pipe', 'inherit'],
});
const pending = new Map();
let nextId = 1, buffer = '';
mcp.stdout.on('data', d => {
  buffer += d;
  for (let i; (i = buffer.indexOf('\n')) >= 0;) {
    const line = buffer.slice(0, i); buffer = buffer.slice(i + 1);
    if (!line.trim()) continue;
    const msg = JSON.parse(line);
    pending.get(msg.id)?.(msg); pending.delete(msg.id);
  }
});
const rpc = (method, params) => new Promise((resolve, reject) => {
  const id = nextId++;
  const timer = setTimeout(() => reject(new Error(`MCP ${method} timed out`)), 180_000);
  pending.set(id, msg => { clearTimeout(timer); resolve(msg); });
  mcp.stdin.write(JSON.stringify({jsonrpc: '2.0', id, method, params}) + '\n');
});
const tool = async (name, args) => {
  const msg = await rpc('tools/call', {name, arguments: args});
  if (msg.error) throw new Error(`${name}: ${JSON.stringify(msg.error)}`);
  const text = (msg.result.content ?? []).map(c => c.text ?? '').join('');
  if (msg.result.isError) throw new Error(`${name}: ${text}`);
  try { return JSON.parse(text); } catch { return text; }
};

// --- the world, to see that a fork leaves it alone.
const walk = dir => !existsSync(dir) ? [] : readdirSync(dir, {withFileTypes: true}).flatMap(e =>
  e.isDirectory() ? walk(join(dir, e.name)) : [join(dir, e.name)]);
const sessionFiles = () => Object.fromEntries(walk(join(AGENT_DIR, 'sessions')).filter(f => f.endsWith('.jsonl'))
  .map(f => [f, createHash('sha256').update(readFileSync(f)).digest('hex')]));
const requests = () => !existsSync(PROVIDER_LOG) ? [] : readFileSync(PROVIDER_LOG, 'utf8').split('\n').filter(Boolean)
  .map(l => { const r = JSON.parse(l); return {n: r.n, raw: r.raw, body: JSON.parse(r.raw)}; });
const probe = (chatId, instruction) => {
  const r = spawnSync(RPC_BIN, [PORT, DATA, 'HiddenForkProbe', JSON.stringify({chatId, instruction, timeoutMs: 120000})],
    {encoding: 'utf8', timeout: 180_000});
  if (r.status !== 0) return {error: (r.stderr || r.stdout || 'no output').trim()};
  return JSON.parse(r.stdout);
};
const j = v => JSON.stringify(v);
const bytes = v => Buffer.byteLength(typeof v === 'string' ? v : j(v));
const scopes = () => walk(join(DATA, 'hidden-forks'));

let exit = 0;
try {
  await rpc('initialize', {protocolVersion: '2024-11-05', capabilities: {}, clientInfo: {name: 'hidden-fork-prefix', version: '0'}});
  mcp.stdin.write(JSON.stringify({jsonrpc: '2.0', method: 'notifications/initialized'}) + '\n');

  // --- one normal turn.
  const NORMAL = 'NORMAL-TURN: say hello';
  // The model catalog is read from Pi on first use and may say "retry" once.
  let created;
  for (let attempt = 1; ; attempt++) {
    try {
      created = await tool('create_chat', {harness: 'pi', model: 'fake/fake-model', kind: 'chat',
        sandbox: 'danger-full-access', prompt: NORMAL, wait: true, timeout_secs: 120});
      break;
    } catch (e) {
      if (attempt >= 8 || !/retry/.test(String(e))) throw e;
      await new Promise(r => setTimeout(r, 1000));
    }
  }
  const chatId = created.chat_id ?? created.chatId ?? created.id ?? (typeof created === 'string' ? (created.match(/[0-9a-f-]{36}/) ?? [])[0] : undefined);
  if (!chatId) { console.error('setup: no chat id in', j(created).slice(0, 400)); process.exit(2); }
  console.log(`chat ${chatId}`);
  // Let the turn settle: the session file written, the chat idle.
  for (let i = 0; i < 100; i++) {
    const c = await tool('get_chat', {chat: chatId});
    if ((c.status ?? c.sidebarStatus ?? '') !== 'working') break;
    await new Promise(r => setTimeout(r, 200));
  }
  const afterNormal = requests();
  const normal = afterNormal.find(r => j(r.body.messages).includes(NORMAL));
  if (!normal) { console.error(`setup: the provider saw no request with the prompt (${afterNormal.length} requests); engine log has why`); process.exit(2); }
  const stray = afterNormal.filter(r => r !== normal);
  console.log(`normal turn: ${afterNormal.length} provider request(s), request #${normal.n}${stray.length ? `; other requests: ${stray.map(r => r.n)}` : ''}`);
  const known = afterNormal.length;

  const filesBefore = sessionFiles();
  const transcriptBefore = await tool('read_chat', {chat: chatId, limit: 100});
  // The chat ids only: the list also holds times and statuses that move by themselves.
  const chatIds = async () => [...new Set(j(await tool('list_chats', {include_archived: true, limit: 100}))
    .match(/[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}/g) ?? [])].sort();
  const chatsBefore = await chatIds();
  check(chatsBefore.includes(chatId), `the chat list names the source (${chatsBefore.length} chat id(s))`);
  check(Object.keys(filesBefore).length === 1, `the source has one Pi session file (${Object.keys(filesBefore).length})`);

  // --- two hidden forks: a text answer, then an answer that asks for a tool.
  const instructions = [['text', 'Rewrite the draft: FORK-INSTRUCTION'], ['tool', 'Rewrite the draft: FORK-INSTRUCTION TOOLCALL']];
  let seen = known;
  for (const [kind, instruction] of instructions) {
    console.log(`== fork (${kind} answer)`);
    const out = probe(chatId, instruction);
    const all = requests();
    const mine = all.slice(seen);
    seen = all.length;
    console.log(`probe: ${out.error ? `error: ${out.error}` : `text ${j(out.text)}, usage ${j(out.usage)}, ${out.ms} ms`}`);
    if (kind === 'text') check(!out.error, 'the probe answered');
    check(mine.length === 1, `the fork made exactly 1 provider request (${mine.length})`);
    const fork = mine[0];
    if (fork) {
      const a = normal.body, b = fork.body;
      const sys = m => m.filter(x => x.role === 'system' || x.role === 'developer');
      check(j(sys(a.messages)) === j(sys(b.messages)) && sys(a.messages).length > 0,
        `system prompt byte-equal (${bytes(sys(a.messages))} bytes)`);
      check(Array.isArray(a.tools) && a.tools.length > 0 && j(a.tools) === j(b.tools),
        `tools byte-equal (${(a.tools ?? []).length} tools, ${bytes(a.tools ?? [])} bytes)`);
      const rest = x => { const {messages, ...r} = x; return j(r); };
      check(rest(a) === rest(b), `the other request fields byte-equal (${rest(a)})`);
      const prefix = a.messages.every((m, i) => j(m) === j(b.messages[i]));
      check(prefix, `the normal turn's ${a.messages.length} messages are a byte prefix of the fork's ${b.messages.length} (${bytes(a.messages)} of ${bytes(b.messages)} message bytes)`);
      check(b.messages.length === a.messages.length + 2 && b.messages.at(-2)?.role === 'assistant' && j(b.messages.at(-2)).includes('reply'),
        `the fork adds the first answer and the instruction only`);
      check(j(b.messages.at(-1)).includes('FORK-INSTRUCTION'), 'the last message is the instruction');
      console.log(`sizes: request bodies normal ${bytes(normal.raw)} B, fork ${bytes(fork.raw)} B`);
    }
    check(!existsSync(MARKER), 'no tool ran (the marker file does not exist)');
    check(scopes().length === 0, `the scope folder is gone (${scopes().length} file(s) left under hidden-forks)`);
  }

  // --- the source is as it was.
  const filesAfter = sessionFiles();
  check(j(filesAfter) === j(filesBefore), `the source's session file is byte-identical, no new session file (${Object.keys(filesAfter).length} file)`);
  const transcriptAfter = await tool('read_chat', {chat: chatId, limit: 100});
  check(j(transcriptAfter) === j(transcriptBefore), "the source chat's transcript is unchanged");
  const chatsAfter = await chatIds();
  check(j(chatsAfter) === j(chatsBefore), `the chat list has the same chats (no new chat): ${chatsAfter.length}`);
} catch (e) {
  console.log(`FAIL: ${e.stack ?? e}`);
  failures.push(String(e));
  exit = 1;
} finally {
  mcp.kill();
}
if (failures.length) { console.log(`hidden-fork-prefix (this Pi): FAIL (${failures.length})`); process.exit(1); }
console.log('hidden-fork-prefix (this Pi): PASS');
process.exit(exit);
