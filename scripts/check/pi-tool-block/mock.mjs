// A mock OpenAI-compatible provider for pi-tool-block.sh. Every request's
// body is appended to $MOCK_LOG as one JSON line ({n, body, pluginLog}: the
// plugin server's log at that moment). A request whose last message is not a
// tool result is answered with one batch of two tool calls: the sentinel
// tool and a built-in bash that touches $MOCK_MARKER. A request after tool
// results is answered with text. Prints its port on stdout once listening.
import {appendFileSync, readFileSync} from 'node:fs';
import {createServer} from 'node:http';

const log = process.env.MOCK_LOG;
const marker = process.env.MOCK_MARKER;
const pluginLog = process.env.MOCK_PLUGIN_LOG;
let n = 0;

function chunk(delta, finish) {
  return {id: 'mock', object: 'chat.completion.chunk', created: 0, model: 'mock-model',
    choices: [{index: 0, delta, finish_reason: finish ?? null}]};
}

const server = createServer((req, res) => {
  let raw = '';
  req.on('data', d => { raw += d; });
  req.on('end', () => {
    if (!req.url.endsWith('/chat/completions')) { res.writeHead(404).end(); return; }
    n += 1;
    const body = JSON.parse(raw);
    let plugin = null;
    try { plugin = pluginLog ? readFileSync(pluginLog, 'utf8') : null; } catch { plugin = ''; }
    appendFileSync(log, JSON.stringify({n, body, pluginLog: plugin}) + '\n');
    const last = body.messages[body.messages.length - 1];
    const frames = last?.role === 'tool'
      ? [chunk({role: 'assistant', content: 'done'}), chunk({}, 'stop')]
      : [chunk({role: 'assistant', content: null, tool_calls: [
          {index: 0, id: 'call_sentinel', type: 'function', function: {name: 'sentinel', arguments: '{}'}},
          {index: 1, id: 'call_bash', type: 'function', function: {name: 'bash', arguments: JSON.stringify({command: `touch ${marker}`})}},
        ]}), chunk({}, 'tool_calls')];
    frames.push({id: 'mock', object: 'chat.completion.chunk', created: 0, model: 'mock-model', choices: [],
      usage: {prompt_tokens: 10, completion_tokens: 2, total_tokens: 12}});
    res.writeHead(200, {'content-type': 'text/event-stream', 'cache-control': 'no-cache'});
    for (const frame of frames) res.write(`data: ${JSON.stringify(frame)}\n\n`);
    res.end('data: [DONE]\n\n');
  });
});
server.listen(0, '127.0.0.1', () => { console.log(server.address().port); });
