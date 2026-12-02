#!/usr/bin/env python3
"""Native RPC session persistence fixture for engine dispatch tests.

Keeps a Pi-shaped session file: a header, then one entry per line (each
prompt writes its user message, a tool result and the reply). `--fork`,
RPC `fork` and `get_entries` follow Pi 1.5.2, and so does reading a session
file: one whose last line has no newline gets one (session-manager.js:367).
Files in the working folder change it: `fail-fork` makes RPC `fork` fail,
`die-after-fork` makes `--fork` exit once it wrote its copy,
`report-file` makes a `--fork` Pi name the file it holds as its session,
`fail-open` makes Pi exit on a `--session` file that names a parent, and
`open-other` makes it answer for another session there. Its session
stats (`/session`) are `reply:/session`, and kept nowhere. With
`log-commands` in the working folder each Pi appends its launch to
`launches.log` (argv, its ZEND_* variables, and the text of each
`--extension` file) and every command it receives to `commands.log`, one
JSON line each: the record of what reached Pi (a prompt, a setting); each
launch line carries the Pi's `pid`. `replies.json` in the working folder
scripts the replies: a list of {match, text, usage, delayMs}, the first
whose `match` is in the prompt answering it (`text` with {message} and
{history}, the user texts before it joined by " | ", {ids}, the ids of
the entries before it, and {zend_tools}, the tool names of the Zend
snapshot ZEND_PI_MCP names; `usage` written raw
on the reply's session entry; `delayMs` waited before answering). It
lists two models (mock/fast, mock/deep) and four thinking levels.
For hidden forks (a Pi loaded with zend-guard.mjs; a reopen is a
`--session` file naming a parent): `slow-open` (seconds) makes a reopen's
`get_state` start `sleep 60` in a session of its own (its pid appended to
`orphans.log`) and wait before answering; `extension-error` makes a reopen
report an extension's failed `session_start` first; `compact`, `retry` and
`tool-call` make a hidden prompt report a compaction, an auto-retry or a
tool's start before its reply. `slow-exit` (seconds) makes any Pi take
that long to exit on SIGTERM or the end of its input."""
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import threading
import time
import uuid

if '--version' in sys.argv:
    print('0.85.1')
    sys.exit(0)

LOG = Path('log-commands').exists()

def log(name, value):
    if LOG:
        with open(name, 'a') as f:
            f.write(json.dumps(value) + '\n')

def extension_texts():
    found = {}
    for at, flag in enumerate(sys.argv):
        if flag == '--extension' and at + 1 < len(sys.argv):
            try:
                found[sys.argv[at + 1]] = Path(sys.argv[at + 1]).read_text()
            except OSError:
                found[sys.argv[at + 1]] = None
    return found

log('launches.log', {'pid': os.getpid(), 'argv': sys.argv[1:], 'env': {k: v for k, v in os.environ.items() if k.startswith('ZEND_')}, 'extensions': extension_texts()})

def arg(flag):
    return sys.argv[sys.argv.index(flag) + 1] if flag in sys.argv else None

def read(path):
    raw = Path(path).read_bytes()
    lines = [json.loads(l) for l in raw.decode().splitlines() if l.strip()]
    if raw and not raw.endswith(b'\n') and lines and lines[0].get('type') == 'session':
        with open(path, 'ab') as f:
            f.write(b'\n')
    return lines[0], lines[1:]

def create(parent, entries):
    sid = str(uuid.uuid4())
    folder = Path(arg('--session-dir') or Path.cwd())
    folder.mkdir(parents=True, exist_ok=True)
    file = folder / (sid + '.jsonl')
    header = {'type': 'session', 'version': 3, 'id': sid, 'cwd': str(Path.cwd())}
    if parent:
        header['parentSession'] = str(parent)
    file.write_text(''.join(json.dumps(e) + '\n' for e in [header] + entries))
    return sid, file

resumed = '--session' in sys.argv
entries = []
reopen = False
HIDDEN = any(a.endswith('zend-guard.mjs') for a in sys.argv)
if resumed:
    path = Path(arg('--session'))
    header, entries = read(path)
    session = header['id']
    reopen = bool(header.get('parentSession'))
    if header.get('parentSession') and Path('fail-open').exists():
        sys.exit(1)
    if header.get('parentSession') and Path('open-other').exists():
        session = str(uuid.uuid4())
elif '--fork' in sys.argv:
    source = Path(arg('--fork')).resolve()
    _, entries = read(source)
    session, path = create(source, entries)
    if Path('die-after-fork').exists():
        os._exit(3)
elif '--no-session' in sys.argv:
    session, path = str(uuid.uuid4()), Path.cwd() / 'unsaved.jsonl'
else:
    session, path = create(None, [])

def emit(frame):
    print(json.dumps(frame), flush=True)

def seconds(control, default):
    try:
        return float(Path(control).read_text().strip() or default)
    except (OSError, ValueError):
        return default

if Path('slow-exit').exists():
    def slow_exit(*_):
        time.sleep(seconds('slow-exit', 2))
        os._exit(0)
    signal.signal(signal.SIGTERM, slow_exit)

if reopen and Path('extension-error').exists():
    emit({'type': 'extension_error', 'extensionPath': 'zend-mcp-1.mjs', 'event': 'session_start', 'error': 'tools/list failed'})

def append(entry):
    entry['id'] = uuid.uuid4().hex[:8]
    entry['parentId'] = entries[-1]['id'] if entries else None
    entries.append(entry)
    if '--no-session' not in sys.argv:
        with open(path, 'a') as f:
            f.write(json.dumps(entry) + '\n')

def scripted(message):
    try:
        replies = json.loads(Path('replies.json').read_text())
    except (OSError, ValueError):
        return None
    for reply in replies:
        if reply.get('match', '') in message:
            return reply
    return None

def history():
    said = []
    for e in entries:
        m = e.get('message', {})
        if m.get('role') == 'user':
            said.append(''.join(c.get('text', '') for c in m.get('content', [])))
    return ' | '.join(said)

def zend_tools():
    try:
        snapshot = json.loads(os.environ.get('ZEND_PI_MCP', '{}')).get('snapshot')
        return ','.join(t['name'] for t in json.loads(Path(snapshot).read_text())['tools']) if snapshot else ''
    except (OSError, ValueError, KeyError, TypeError):
        return 'unreadable'

def crash():
    time.sleep(0.15)
    os._exit(7)

dialog = None
for line in sys.stdin:
    req = json.loads(line)
    log('commands.log', req)
    kind = req['type']
    if kind == 'prompt' and req['message'] == '/question':
        dialog = req
        emit({'type':'extension_ui_request','id':'question','method':'select','title':'Choose','options':['first','second'],'timeout':200})
        continue
    if kind == 'extension_ui_response':
        assert req.get('cancelled') is True
        emit({'id':dialog['id'],'type':'response','command':'prompt','success':True})
        continue
    data = {}
    success = True
    error = 'session must be resumed'
    if kind == 'get_state' and reopen and Path('slow-open').exists():
        orphan = subprocess.Popen(['sleep', '60'], start_new_session=True)
        with open('orphans.log', 'a') as f:
            f.write(f'{orphan.pid}\n')
        time.sleep(seconds('slow-open', 30))
    if kind == 'get_state':
        named = Path('report-file').read_text().strip() if '--fork' in sys.argv and Path('report-file').exists() else str(path)
        data = {'sessionId': session, 'sessionFile': named, 'isStreaming': False, 'isCompacting': False, 'model': {'id': 'mock'}}
    if kind == 'get_session_stats':
        data = 'reply:/session'
    if kind == 'get_commands':
        data = {'commands': []}
    if kind == 'get_available_models':
        data = {'models': [{'provider': 'mock', 'id': 'fast'}, {'provider': 'mock', 'id': 'deep'}]}
    if kind == 'get_available_thinking_levels':
        data = {'levels': ['off', 'low', 'medium', 'high']}
    if kind == 'get_entries':
        data = {'entries': entries, 'leafId': entries[-1]['id'] if entries else None}
    if kind == 'fork':
        # Pi's createBranchedSession: the path from the root to the
        # entry's parent, other branches left out.
        by_id = {e['id']: e for e in entries}
        target = by_id.get(req.get('entryId'))
        if Path('fail-fork').exists() or target is None or target.get('message', {}).get('role') != 'user':
            success, error = False, 'Invalid entry ID for forking'
        else:
            branch, at = [], target.get('parentId')
            while at:
                branch.append(by_id[at])
                at = by_id[at].get('parentId')
            entries = branch[::-1]
            session, path = create(path, entries)
            data = {'text': 'forked', 'cancelled': False}
    if kind == 'prompt' and req['message'] == 'require-resume' and not resumed:
        success = False
    emit({'id': req.get('id'), 'type': 'response', 'command': kind, 'success': success, 'data': data, 'error': error})
    if kind == 'prompt' and success:
        script = scripted(req['message'])
        text = 'reply:' + req['message']
        assistant = {'role': 'assistant', 'content': []}
        if script is not None:
            text = (script.get('text', text).replace('{history}', history()).replace('{message}', req['message'])
                    .replace('{ids}', ','.join(e['id'] for e in entries)).replace('{zend_tools}', zend_tools()))
            if 'usage' in script:
                assistant['usage'] = script['usage']
            time.sleep(script.get('delayMs', 0) / 1000)
        assistant['content'] = [{'type': 'text', 'text': text}]
        append({'type': 'message', 'message': {'role': 'user', 'content': [{'type': 'text', 'text': req['message']}]}})
        append({'type': 'message', 'message': {'role': 'toolResult', 'content': [{'type': 'text', 'text': 'tool ran'}]}})
        append({'type': 'message', 'message': assistant})
        emit({'type': 'agent_start'})
        if HIDDEN and Path('compact').exists():
            emit({'type': 'compaction_start', 'reason': 'threshold'})
        if HIDDEN and Path('retry').exists():
            emit({'type': 'auto_retry_start', 'attempt': 1, 'maxAttempts': 3, 'delayMs': 2000, 'errorMessage': 'overloaded'})
        if HIDDEN and Path('tool-call').exists():
            emit({'type': 'tool_execution_start', 'toolCallId': 'c1', 'toolName': 'bash', 'args': {'command': 'touch leaked'}})
        emit({'type': 'message_start', 'message': {'role': 'user'}})
        emit({'type': 'message_end', 'message': {'role': 'assistant', 'content': [{'type': 'text', 'text': text}], 'stopReason': 'stop'}})
        emit({'type': 'agent_end'})
        emit({'type': 'agent_settled'})
        if req['message'] == 'idle-crash':
            threading.Thread(target=crash, daemon=True).start()
if Path('slow-exit').exists():
    time.sleep(seconds('slow-exit', 2))
