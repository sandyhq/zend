// The mock model for the e2e flows: an OpenAI-compatible endpoint that Pi
// talks to (named in the run's own models.json), free and offline. It logs
// each request to $PROVIDER_LOG ({n, last}: the last message's text) and
// streams a canned answer: for an Improve prompt request (its message holds
// <draft>), IMPROVED below; for anything else, "Mock reply <n>." plus a few
// lines, so a transcript has something to show. Prints its port once
// listening.
import {appendFileSync} from 'node:fs';
import {createServer} from 'node:http';

export const IMPROVED = [
  'Fix the off-by-one error in the parser\'s token loop (src/parser.rs).',
  'Add a regression test that feeds a three-token input and checks that the last token is kept.',
  'Run the parser tests and report which ones changed.',
].join('\n');

// Long enough to fill the chat page, so whatever draws over the transcript's
// end hides a line of it. LAST_LINE closes the reply.
export const LAST_LINE = 'That is the end of the mock reply.';
const REPLY = n => [`Mock reply ${n}. The mock model answers every turn of this run.`, '',
  '- It never calls a tool.', '- It costs nothing.',
  ...Array.from({length: 24}, (_, i) => `- Filler line ${i + 1}, so the transcript scrolls.`), '', LAST_LINE].join('\n');

const log = process.env.PROVIDER_LOG;
let n = 0;

const chunk = (delta, finish) => ({id: 'mock', object: 'chat.completion.chunk', created: 0, model: 'mock-model',
  choices: [{index: 0, delta, finish_reason: finish ?? null}]});
const text = m => typeof m?.content === 'string' ? m.content : JSON.stringify(m?.content ?? '');

const server = createServer((req, res) => {
  let raw = '';
  req.on('data', d => { raw += d; });
  req.on('end', () => {
    if (!req.url.endsWith('/chat/completions')) { res.writeHead(404).end(); return; }
    n += 1;
    const body = JSON.parse(raw);
    const last = text(body.messages[body.messages.length - 1]);
    if (log) appendFileSync(log, JSON.stringify({n, last: last.slice(0, 2000)}) + '\n');
    const answer = last.includes('<draft>')
      ? IMPROVED
      : REPLY(n);
    const frames = [chunk({role: 'assistant', content: answer}), chunk({}, 'stop'),
      {id: 'mock', object: 'chat.completion.chunk', created: 0, model: 'mock-model', choices: [],
        usage: {prompt_tokens: 10, completion_tokens: 20, total_tokens: 30}}];
    res.writeHead(200, {'content-type': 'text/event-stream', 'cache-control': 'no-cache'});
    for (const frame of frames) res.write(`data: ${JSON.stringify(frame)}\n\n`);
    res.end('data: [DONE]\n\n');
  });
});

if (import.meta.url === `file://${process.argv[1]}`) {
  server.listen(0, '127.0.0.1', () => { console.log(server.address().port); });
}
