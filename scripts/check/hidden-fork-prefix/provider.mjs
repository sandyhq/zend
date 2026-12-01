// A fake OpenAI-compatible model provider for hidden-fork-prefix.sh. Every
// request is appended to $PROVIDER_LOG as one JSON line ({n, raw}: the raw
// body text). Streams a canned answer: "reply <n>". A request whose last
// message holds TOOLCALL also gets one built-in bash call that touches
// $PROVIDER_MARKER, so the check can see whether a tool ran. Prints its port
// on stdout once listening.
import {appendFileSync} from 'node:fs';
import {createServer} from 'node:http';

const log = process.env.PROVIDER_LOG;
const marker = process.env.PROVIDER_MARKER;
let n = 0;

const chunk = (delta, finish) => ({id: 'fake', object: 'chat.completion.chunk', created: 0, model: 'fake-model',
  choices: [{index: 0, delta, finish_reason: finish ?? null}]});

const text = m => typeof m?.content === 'string' ? m.content : JSON.stringify(m?.content ?? '');

const server = createServer((req, res) => {
  let raw = '';
  req.on('data', d => { raw += d; });
  req.on('end', () => {
    if (!req.url.endsWith('/chat/completions')) { res.writeHead(404).end(); return; }
    n += 1;
    appendFileSync(log, JSON.stringify({n, raw}) + '\n');
    const body = JSON.parse(raw);
    const last = body.messages[body.messages.length - 1];
    const call = last?.role === 'user' && text(last).includes('TOOLCALL');
    const frames = call
      ? [chunk({role: 'assistant', content: `reply ${n}`, tool_calls: [
          {index: 0, id: 'call_bash', type: 'function', function: {name: 'bash', arguments: JSON.stringify({command: `touch ${marker}`})}},
        ]}), chunk({}, 'tool_calls')]
      : [chunk({role: 'assistant', content: `reply ${n}`}), chunk({}, 'stop')];
    frames.push({id: 'fake', object: 'chat.completion.chunk', created: 0, model: 'fake-model', choices: [],
      usage: {prompt_tokens: 10, completion_tokens: 2, total_tokens: 12}});
    res.writeHead(200, {'content-type': 'text/event-stream', 'cache-control': 'no-cache'});
    for (const frame of frames) res.write(`data: ${JSON.stringify(frame)}\n\n`);
    res.end('data: [DONE]\n\n');
  });
});
server.listen(0, '127.0.0.1', () => { console.log(server.address().port); });
