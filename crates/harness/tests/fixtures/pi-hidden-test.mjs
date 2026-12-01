// Loads one of the extensions a hidden fork's Pi was started with (the text
// the fake Pi recorded), against a stub of Pi's extension API, and prints
// what it did as one JSON line. Modes:
//   server <log>          a stdio MCP server; appends "start <pid>" and "exit <pid>" to <log>
//   stubborn <log>        the same, deaf to SIGTERM and to the end of its input
//   failing <log>         the same, but its tools/list fails
//   bridge <file>         session_start, then before_agent_start, then one tool's execute
//   guard <file>          tool_call, then turn_start, as Pi fires them
//   limits <file>         session_before_compact, then two turns (a retry)
import {appendFileSync} from 'node:fs';
import {createInterface} from 'node:readline';

const [mode, file] = process.argv.slice(2);
if (mode === 'server' || mode === 'stubborn' || mode === 'failing') {
  appendFileSync(file, `start ${process.pid}\n`);
  const bye = () => { appendFileSync(file, `exit ${process.pid}\n`); process.exit(0); };
  process.on('SIGTERM', mode === 'stubborn' ? () => {} : bye);
  if (mode === 'stubborn') setInterval(() => {}, 1000);
  const lines = createInterface({input: process.stdin});
  lines.on('close', mode === 'stubborn' ? () => {} : bye);
  lines.on('line', line => {
    const msg = JSON.parse(line);
    let result;
    if (msg.method === 'initialize') result = {protocolVersion: '2024-11-05', capabilities: {tools: {}}, serverInfo: {name: 'plugin', version: '1'}, instructions: 'Plugin guidance.'};
    else if (msg.method === 'tools/list' && mode === 'failing') {
      process.stdout.write(JSON.stringify({jsonrpc: '2.0', id: msg.id, error: {code: -32603, message: 'no tools today'}}) + '\n');
      return;
    }
    else if (msg.method === 'tools/list') result = {tools: [{name: 'focus', description: 'Focus mode', inputSchema: {type: 'object', properties: {on: {type: 'boolean'}}}}]};
    else if (msg.method === 'tools/call') { appendFileSync(file, 'called\n'); result = {content: [{type: 'text', text: 'ran'}]}; }
    else return;
    process.stdout.write(JSON.stringify({jsonrpc: '2.0', id: msg.id, result}) + '\n');
  });
} else {
  const {default: extension} = await import(file);
  const handlers = {}, tools = [];
  extension({on: (event, fn) => { handlers[event] = fn; }, registerTool: tool => tools.push(tool)});
  const out = {};
  if (mode === 'bridge') {
    try { await handlers.session_start?.({reason: 'startup'}, {}); } catch (error) { out.startFailed = String(error.message); }
    const sections = {};
    handlers.before_agent_start?.({systemPromptOptions: {sections}}, {});
    out.tools = tools.map(({name, label, description, parameters}) => ({name, label, description, parameters}));
    out.sections = sections;
    try { await tools[0].execute('call', {}); out.executed = true; } catch (error) { out.refused = String(error.message); }
    handlers.session_shutdown?.();
  } else if (mode === 'guard') {
    let aborts = 0;
    const ctx = {abort: () => { aborts += 1; }};
    handlers.agent_start?.({}, ctx);
    handlers.turn_start?.({}, ctx);
    out.abortsBefore = aborts;
    out.toolCall = await handlers.tool_call({toolName: 'bash', toolCallId: 'c1', input: {command: 'touch x'}}, ctx);
    out.sentinel = await handlers.tool_call({toolName: 'sentinel', toolCallId: 'c2', input: {}}, ctx);
    handlers.turn_start?.({}, ctx);
    out.abortsAfter = aborts;
    out.tools = tools.length;
  } else if (mode === 'limits') {
    let aborts = 0;
    const ctx = {abort: () => { aborts += 1; }};
    out.compact = (await handlers.session_before_compact?.({type: 'session_before_compact'}, ctx)) ?? null;
    handlers.agent_start?.({}, ctx);
    handlers.turn_start?.({}, ctx);
    out.abortsFirst = aborts;
    handlers.agent_start?.({}, ctx);
    handlers.turn_start?.({}, ctx);
    out.abortsRetry = aborts;
  }
  process.stdout.write(JSON.stringify(out) + '\n');
}
