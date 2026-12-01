// Reads the mock's logs of a normal and a hidden run and checks P5:
// the hidden run's single request carries the normal run's tool list and
// system prompt byte for byte. Usage: node compare.mjs <normal.log> <hidden.log>
import {readFileSync} from 'node:fs';

const read = f => readFileSync(f, 'utf8').split('\n').filter(Boolean).map(l => JSON.parse(l));
const [normal, hidden] = process.argv.slice(2).map(read);
const fail = [];
if (normal.length < 2) fail.push(`the normal run made ${normal.length} request(s): it should have run the tools and asked again`);
if (hidden.length !== 1) fail.push(`the hidden run made ${hidden.length} request(s), not exactly one`);
const tools = r => JSON.stringify(r.body.tools ?? null);
const system = r => JSON.stringify(r.body.messages.filter(m => m.role === 'system' || m.role === 'developer'));
if (normal[0] && hidden[0]) {
  if (tools(normal[0]) !== tools(hidden[0])) fail.push(`tool lists differ:\n normal ${tools(normal[0])}\n hidden ${tools(hidden[0])}`);
  if (system(normal[0]) !== system(hidden[0])) fail.push('system prompts differ');
  const names = (normal[0].body.tools ?? []).map(t => t.function?.name);
  for (const want of ['bash', 'sentinel', 'zend_focus', 'plugin_focus']) {
    if (!names.includes(want)) fail.push(`tool ${want} missing from the list: ${names}`);
  }
  const plugin = hidden[0].pluginLog ?? '';
  if (!/^start \d+\nexit \d+\n$/.test(plugin)) fail.push(`the plugin server was not started once and stopped before the request: ${JSON.stringify(plugin)}`);
  console.log(`tools: ${names.length} (${names.join(', ')}), ${tools(normal[0]).length} bytes, equal: ${tools(normal[0]) === tools(hidden[0])}`);
}
console.log(`requests: normal ${normal.length}, hidden ${hidden.length}`);
if (fail.length) { for (const f of fail) console.log(`FAIL: ${f}`); process.exit(1); }
