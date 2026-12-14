#!/usr/bin/env python3
"""A stand-in for Google's Antigravity CLI 1.5.17 (`agy`) in mcbench-providers'
tests: `agy acp`, the Agent Client Protocol server on stdin and stdout, and
`agy acp --login`, the sign-in that prints Google's address and reads the
code. What it answers is what agy 1.5.17 answered on linux-host without a sign-in
(`initialize`, then `session/new` refused with -32000 "Authentication
required"), and what agy's documentation and T3 Code's tests describe once
signed in.

It is started as `<dir>/bin/<name>` (in the box, `/opt/agy/antigravity`) and
reads `<dir>/bin/script.json`: `{"spawns": [<spawn>, ...], "code": <the
sign-in's code>}`, one spawn per start in order. A spawn is
`{"signed_in": true, "session_id": <id>, "config_options": [...],
"initialize": <fields over the answer>, "undumpable": false, "turns":
[[step, ...], ...]}`: each `session/prompt` runs the next turn's steps. With
the profile's `mcp_config.json` naming the `mcbench` server, `session/new`
and `session/load` start it as agy does and send `initialize`,
`notifications/initialized` and `tools/list`. `session/load` replays the
session's recorded updates before it answers; `commands`, when the spawn has
them, follow `session/new`'s answer as `available_commands_update`.
`undumpable`: it makes itself
not dumpable first (prctl), as the kernel makes the real agy, installed
execute-only, at exec.

Everything it saw goes to `record.jsonl` beside it (in the box, where its
folder is read-only, `$HOME/fake-record/`): the start (argv, cwd,
environment, the profile's config files), every ACP line in and out, the
MCP lines, and stdin's end.

Steps: {"update": u} sends `session/update` with u; {"permission": p, "as":
key} sends `session/request_permission` with p and waits for the answer
(each with `"session": id` in another session, a worker's); {"worker":
argv} runs a command as a worker of agy's would: a child of agy (not
dumpable, as agy's own program is) whose child the command is, and sends
the command's stdout, stderr and `exit <code>` as a message chunk;
{"call": {name, arguments}, "as": key} calls an mcbench tool; {"reply": key,
"prefix": text} sends the result's text as a message chunk; {"command":
[argv...]} runs a command as agy runs one for the model (its own child,
stdin /dev/null, output captured) and sends its stdout, its stderr and `exit
<code>` as a message chunk; {"probe": [hosts]} sends what the box's network
allows; {"mounts": true} sends the box's mount points, the profile's names
and whether its config files open for writing; {"raw": text} prints a line;
{"stderr": text}; {"sleep": ms}; {"until_cancel": true} waits for
`session/cancel`, then the prompt is `cancelled`; {"stop": result} is the
prompt's answer (default end_turn with usage); {"error": e} answers the
prompt with the error e; {"exit": code}.
"""
import json
import os
import subprocess
import sys
import threading
import time
import uuid

BIN = os.path.dirname(os.path.abspath(sys.argv[0]))
SCRIPT = json.load(open(os.path.join(BIN, 'script.json')))
ARGS = sys.argv[1:]

if ARGS == ['--version']:
    sys.stdout.write('1.5.17\n')
    sys.exit(0)


def flag(name):
    return ARGS[ARGS.index(name) + 1] if name in ARGS else None


GEMINI = flag('--gemini-dir')
APP_DATA = os.path.join(GEMINI, flag('--app-data-dir'))
os.makedirs(APP_DATA, exist_ok=True)
RECORDS = BIN if os.access(BIN, os.W_OK) else os.path.join(os.environ['HOME'], 'fake-record')
os.makedirs(RECORDS, exist_ok=True)
RECORD = os.path.join(RECORDS, 'record.jsonl')
SPAWNS = os.path.join(RECORDS, 'spawns')
SESSIONS = os.path.join(APP_DATA, 'fake-sessions.json')
lock = threading.Lock()


def record(entry):
    with lock:
        with open(RECORD, 'a') as f:
            f.write(json.dumps(entry, ensure_ascii=False, sort_keys=True) + '\n')


def config_file(name):
    path = os.path.join(GEMINI, 'config', name)
    return open(path).read() if os.path.exists(path) else None


if '--login' in ARGS:
    record({'login': {'argv': ARGS, 'env': dict(os.environ)}})
    url = ('https://accounts.google.com/o/oauth2/auth?access_type=offline'
           '&client_id=fake.apps.googleusercontent.com&code_challenge=fake&code_challenge_method=S256'
           '&prompt=consent&redirect_uri=https%3A%2F%2Fantigravity.google%2Foauth-callback'
           '&response_type=code&scope=openid&state=fake-state')
    sys.stdout.write('Open this link in a browser to log in with Google:\n\n  %s\n\n'
                     'Then paste the authorization code, or the full URL of the page you land on, and press Enter:' % url)
    sys.stdout.flush()
    line = sys.stdin.readline().strip()
    record({'login_input': line})
    code = SCRIPT.get('code')
    if line == code or ('code=' + code.replace('/', '%2F')) in line:
        sys.stdout.write('\nSigned in.\n')
        sys.exit(0)
    sys.stdout.write('\nThat authorization code was not accepted.\n')
    sys.exit(1)

count = int(open(SPAWNS).read()) if os.path.exists(SPAWNS) else 0
open(SPAWNS, 'w').write(str(count + 1))
spawns = SCRIPT['spawns']
spawn = spawns[min(count, len(spawns) - 1)]
if spawn.get('undumpable'):
    import ctypes
    if ctypes.CDLL(None, use_errno=True).prctl(4, 0, 0, 0, 0) != 0:  # PR_SET_DUMPABLE
        raise SystemExit('fake: prctl(PR_SET_DUMPABLE, 0): errno %d' % ctypes.get_errno())

record({'start': {
    'spawn': count,
    'argv': ARGS,
    'cwd': os.getcwd(),
    'env': dict(os.environ),
    'config': {name: config_file(name) for name in ['mcp_config.json', 'hooks.json', 'mcbench-pre-tool-use.py']},
}})


def write(message):
    text = json.dumps(message, ensure_ascii=False, separators=(',', ':'))
    with lock:
        sys.stdout.write(text + '\n')
        sys.stdout.flush()
    record({'out': message})


class Mcp:
    def __init__(self, command, args):
        self.proc = subprocess.Popen([command] + args, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.next = 0
        self.replies = {}
        self.cond = threading.Condition()
        threading.Thread(target=self.read, daemon=True).start()

    def read(self):
        for raw in self.proc.stdout:
            message = json.loads(raw.decode('utf-8'))
            record({'mcp_in': message})
            with self.cond:
                self.replies[json.dumps(message.get('id'))] = message
                self.cond.notify_all()

    def send(self, method, params, notify=False):
        message = {'jsonrpc': '2.0', 'method': method, 'params': params}
        if not notify:
            self.next += 1
            message['id'] = self.next
        record({'mcp_out': message})
        self.proc.stdin.write((json.dumps(message) + '\n').encode('utf-8'))
        self.proc.stdin.flush()
        return message.get('id')

    def call(self, method, params):
        key = json.dumps(self.send(method, params))
        with self.cond:
            while key not in self.replies:
                if self.proc.poll() is not None:
                    raise SystemExit('fake: the bridge exited before answering')
                self.cond.wait(0.2)
            return self.replies.pop(key)


def start_mcp():
    text = config_file('mcp_config.json')
    servers = json.loads(text).get('mcpServers', {}) if text else {}
    server = servers.get('mcbench')
    if not server:
        return None
    mcp = Mcp(server['command'], server.get('args', []))
    mcp.call('initialize', {'protocolVersion': '2025-06-18', 'capabilities': {}, 'clientInfo': {'name': 'fake-agy', 'version': '1'}})
    mcp.send('notifications/initialized', {}, notify=True)
    mcp.call('tools/list', {})
    return mcp


def load_sessions():
    return json.load(open(SESSIONS)) if os.path.exists(SESSIONS) else {}


def save_sessions(sessions):
    json.dump(sessions, open(SESSIONS, 'w'))


DEFAULT_OPTIONS = [
    {'id': 'model', 'name': 'Model', 'category': 'model', 'type': 'select', 'currentValue': 'gemini-4-neon',
     'options': [{'value': 'gemini-4-neon', 'name': 'Gemini 4 Neon'}, {'value': 'gemini-3.8-flash', 'name': 'Gemini 3.8 Flash'}]},
    {'id': 'thought_level', 'name': 'Thinking level', 'category': 'thought_level', 'type': 'select', 'currentValue': 'medium',
     'options': [{'value': v, 'name': n} for v, n in [('low', 'Low'), ('medium', 'Medium'), ('high', 'High'), ('xhigh', 'Extra'), ('max', 'Max')]]},
]
options = json.loads(json.dumps(spawn.get('config_options', DEFAULT_OPTIONS)))
INITIALIZE = {
    'protocolVersion': 1,
    'agentCapabilities': {
        'loadSession': True,
        'promptCapabilities': {'image': True, 'audio': False, 'embeddedContext': True},
        'sessionCapabilities': {'resume': {}, 'close': {}, 'load': {}, 'list': {}},
        'auth': {'logout': {}},
        '_meta': {'antigravity': {'tier': True, 'systemPrompt': {'append': True}}},
    },
    'agentInfo': {'name': 'Antigravity ACP Server', 'version': '1.5.17'},
    'authMethods': [{'id': 'oauth-personal', 'name': 'Log in with Google', 'description': 'Log in with your Google account'}],
}
INITIALIZE.update(spawn.get('initialize', {}))

mcp = None
session = None
prompts = 0
cancelled = threading.Event()
answers = {}
answered = threading.Condition()
next_request = [1000]
results = {}


WORKER = """import ctypes, subprocess, sys, json
if ctypes.CDLL(None, use_errno=True).prctl(4, 0, 0, 0, 0) != 0:
    raise SystemExit('fake worker: prctl(PR_SET_DUMPABLE, 0): errno %d' % ctypes.get_errno())
ran = subprocess.run(json.loads(sys.argv[1]), stdin=subprocess.DEVNULL, capture_output=True)
sys.stdout.write(ran.stdout.decode('utf-8', 'replace') + ran.stderr.decode('utf-8', 'replace'))
sys.exit(ran.returncode)
"""


def update(body, of=None):
    if of is not None:
        write({'jsonrpc': '2.0', 'method': 'session/update', 'params': {'sessionId': of, 'update': body}})
        return
    write({'jsonrpc': '2.0', 'method': 'session/update', 'params': {'sessionId': session, 'update': body}})
    sessions = load_sessions()
    sessions.setdefault(session, []).append(body)
    save_sessions(sessions)


def text_chunk(text):
    update({'sessionUpdate': 'agent_message_chunk', 'content': {'type': 'text', 'text': text}})


def ask(method, params):
    next_request[0] += 1
    id = next_request[0]
    write({'jsonrpc': '2.0', 'id': id, 'method': method, 'params': params})
    with answered:
        while id not in answers:
            answered.wait(0.2)
        return answers.pop(id)


def probe(hosts):
    import socket
    out = []
    for host in hosts:
        try:
            s = socket.create_connection(('127.0.0.1', 3128), 5)
            s.sendall(('CONNECT %s:443 HTTP/1.1\r\nHost: %s:443\r\n\r\n' % (host, host)).encode())
            out.append('%s %s' % (host, s.recv(200).decode().splitlines()[0]))
            s.close()
        except OSError as e:
            out.append('%s error %s' % (host, e))
    for target in [('1.1.1.1', 443), ('example.com', 443)]:
        try:
            socket.create_connection(target, 5)
            out.append('direct %s open' % target[0])
        except OSError:
            out.append('direct %s refused' % target[0])
    return '\n'.join(out)


def mounts():
    points = [line.split(' ')[4] for line in open('/proc/self/mountinfo').read().splitlines()]
    out = ['mount ' + p for p in points]
    out += ['home ' + n for n in sorted(os.listdir(os.environ['HOME']))]
    for name in ['mcp_config.json', 'hooks.json', 'mcbench-pre-tool-use.py']:
        try:
            open(os.path.join(GEMINI, 'config', name), 'a').close()
            out.append('config %s writable' % name)
        except OSError as e:
            out.append('config %s %s' % (name, os.strerror(e.errno)))
    return '\n'.join(out)


def run_turn(id, steps):
    answer = {'stopReason': 'end_turn', 'usage': {'inputTokens': 1, 'outputTokens': 1, 'totalTokens': 2}}
    for step in steps:
        if 'update' in step:
            update(step['update'], step.get('session'))
        elif 'permission' in step:
            reply = ask('session/request_permission', dict(step['permission'], sessionId=step.get('session', session)))
            record({'permission_answer': reply})
            results[step.get('as', 'permission')] = reply
        elif 'call' in step:
            spec = step['call']
            results[step.get('as', 'last')] = mcp.call('tools/call', {'name': spec['name'], 'arguments': spec.get('arguments', {})})
        elif 'reply' in step:
            reply = results[step['reply']]
            if 'result' in reply:
                text = '|'.join(c.get('text', '<' + c.get('type', '') + '>') for c in reply['result']['content'])
            else:
                text = 'error: ' + reply['error']['message']
            text_chunk(step.get('prefix', '') + text)
        elif 'command' in step:
            ran = subprocess.run(step['command'], stdin=subprocess.DEVNULL, capture_output=True)
            text_chunk(ran.stdout.decode('utf-8', 'replace') + ran.stderr.decode('utf-8', 'replace') + 'exit %d' % ran.returncode)
        elif 'worker' in step:
            ran = subprocess.run([sys.executable, '-I', '-c', WORKER, json.dumps(step['worker'])], stdin=subprocess.DEVNULL, capture_output=True)
            text_chunk(ran.stdout.decode('utf-8', 'replace') + ran.stderr.decode('utf-8', 'replace') + 'exit %d' % ran.returncode)
        elif 'probe' in step:
            text_chunk(probe(step['probe']))
        elif 'mounts' in step:
            text_chunk(mounts())
        elif 'raw' in step:
            with lock:
                sys.stdout.write(step['raw'] + '\n')
                sys.stdout.flush()
        elif 'stderr' in step:
            sys.stderr.write(step['stderr'])
            sys.stderr.flush()
        elif 'sleep' in step:
            time.sleep(step['sleep'] / 1000)
        elif 'until_cancel' in step:
            cancelled.wait()
            answer = {'stopReason': 'cancelled'}
        elif 'stop' in step:
            answer = step['stop']
        elif 'error' in step:
            write({'jsonrpc': '2.0', 'id': id, 'error': step['error']})
            return
        elif 'exit' in step:
            sys.stdout.flush()
            os._exit(step['exit'])
        else:
            raise SystemExit('fake: unknown step %r' % step)
    write({'jsonrpc': '2.0', 'id': id, 'result': answer})


def handle(message):
    global mcp, session, prompts, options
    method = message.get('method')
    id = message.get('id')
    params = message.get('params') or {}
    if method is None:
        with answered:
            answers[id] = message
            answered.notify_all()
        return
    if method == 'initialize':
        write({'jsonrpc': '2.0', 'id': id, 'result': INITIALIZE})
    elif method in ('session/new', 'session/load'):
        if not spawn.get('signed_in', True):
            write({'jsonrpc': '2.0', 'id': id, 'error': {'code': -32000, 'message': 'Authentication required'}})
            return
        sessions = load_sessions()
        if method == 'session/load':
            if params.get('sessionId') not in sessions:
                write({'jsonrpc': '2.0', 'id': id, 'error': {'code': -32002, 'message': 'Session not found'}})
                return
            session = params['sessionId']
            for body in sessions[session]:
                write({'jsonrpc': '2.0', 'method': 'session/update', 'params': {'sessionId': session, 'update': body}})
            mcp = start_mcp()
            write({'jsonrpc': '2.0', 'id': id, 'result': {'configOptions': options}})
        else:
            session = spawn.get('session_id') or str(uuid.uuid4())
            sessions.setdefault(session, [])
            save_sessions(sessions)
            mcp = start_mcp()
            write({'jsonrpc': '2.0', 'id': id, 'result': {'sessionId': session, 'configOptions': options}})
            if 'commands' in spawn:
                write({'jsonrpc': '2.0', 'method': 'session/update', 'params': {'sessionId': session, 'update': {
                    'sessionUpdate': 'available_commands_update', 'availableCommands': spawn['commands']}}})
    elif method == 'session/set_config_option':
        config_id = params.get('configId')
        value = params.get('value')
        for option in options:
            if option['id'] == config_id:
                option['currentValue'] = value
        if config_id == 'model' and 'model_thinking' in spawn:
            options = [o for o in options if o.get('id') != 'thought_level' and o.get('category') != 'thought_level']
            tl = spawn['model_thinking'].get(value)
            if tl is not None:
                options.append(json.loads(json.dumps(tl)))
        write({'jsonrpc': '2.0', 'id': id, 'result': {'configOptions': options}})
    elif method == 'session/prompt':
        turns = spawn.get('turns', [])
        steps = turns[prompts] if prompts < len(turns) else []
        prompts += 1
        threading.Thread(target=run_turn, args=(id, steps), daemon=True).start()
    elif method == 'session/cancel':
        cancelled.set()
    elif id is not None:
        write({'jsonrpc': '2.0', 'id': id, 'error': {'code': -32601, 'message': 'Method not found'}})


for raw in sys.stdin:
    line = raw.rstrip('\n')
    if not line:
        continue
    message = json.loads(line)
    record({'in': message})
    handle(message)
record({'eof': True})
if mcp:
    mcp.proc.stdin.close()
    mcp.proc.wait()
sys.stdout.flush()
os._exit(0)
