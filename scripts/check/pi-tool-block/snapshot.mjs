// What the engine reads in-process for a hidden fork (HiddenRun::zend_tools):
// Zend's server as the source chat sees it, {name, instructions, tools}.
// Here: asked of a stub server once, before any run. Usage:
//   node snapshot.mjs <name> <out> <command> <args...>
import {spawn} from 'node:child_process';
import {writeFileSync} from 'node:fs';
import {createInterface} from 'node:readline';

const [name, out, command, ...args] = process.argv.slice(2);
const child = spawn(command, args, {stdio: ['pipe', 'pipe', 'inherit']});
const waiting = new Map();
createInterface({input: child.stdout}).on('line', line => {
  const msg = JSON.parse(line);
  waiting.get(msg.id)?.(msg.result);
});
const rpc = (id, method) => new Promise(resolve => {
  waiting.set(id, resolve);
  child.stdin.write(JSON.stringify({jsonrpc: '2.0', id, method, params: {}}) + '\n');
});
const init = await rpc(1, 'initialize');
const {tools} = await rpc(2, 'tools/list');
writeFileSync(out, JSON.stringify({name, instructions: init.instructions ?? '', tools}));
child.kill();
