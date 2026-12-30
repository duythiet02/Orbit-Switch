"""Isolated end-to-end smoke test for Codex Auto Resume.

Usage:
    python tests/codex-resume-smoke.py <codex.exe> <orbit-test-binary> [scenario]

Scenarios: normal (default), --monitor, depleted, refused, queued, duplicate
"""
import base64
import datetime
import hashlib
import itertools
import json
import os
import pathlib
import queue
import subprocess as sp
import sys
import tempfile
import threading
import time
import uuid
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

if len(sys.argv) < 3:
    sys.exit("Usage: python tests/codex-resume-smoke.py <codex.exe> <orbit-test-binary> [scenario]")

P = pathlib.Path
exe = sys.argv[1]
binary = sys.argv[2]
scenario_raw = sys.argv[3] if len(sys.argv) > 3 else 'normal'
scenario = scenario_raw.lstrip('-')
if scenario not in ('normal', 'monitor', 'depleted', 'refused', 'queued', 'duplicate'):
    sys.exit(f"Invalid scenario: {scenario_raw}")
monitor = scenario == 'monitor'

tmp = tempfile.TemporaryDirectory(dir=os.environ['TEMP'], prefix='orbit-resume-', ignore_cleanup_errors=True)
srv = None
ui = None
ps = []
qs = []

try:
    base = P(tmp.name)
    home = base / '.codex'
    home.mkdir()
    (base / 'fixture').touch()
    print('test profile', base.name, flush=True)
    env = {
        k: v for k, v in os.environ.items()
        if k.upper() in ('SYSTEMROOT', 'WINDIR', 'PATH', 'PATHEXT', 'COMSPEC', 'PROCESSOR_ARCHITECTURE', 'NUMBER_OF_PROCESSORS')
    }
    env.update({k: str(home) for k in ('USERPROFILE', 'HOME', 'APPDATA', 'LOCALAPPDATA', 'TEMP', 'TMP', 'CODEX_HOME')})

    def cli(*args):
        p = sp.run([exe, *args], cwd=home, env=env, capture_output=True, timeout=20)
        return p.stdout.decode(errors='replace')

    print(cli('--version'))
    requests = []
    usage_requests = []
    context_seen = []
    (home / 'config.toml').write_text('cli_auth_credentials_store = "file"\n[analytics]\nenabled = false\n')

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *args):
            pass

        def do_GET(self):
            if self.path.endswith('/usage'):
                self.send_response(200)
                self.send_header('Content-Type', 'application/json')
                self.end_headers()
                used = 100 if scenario == 'depleted' else 14
                usage_requests.append(used)
                self.wfile.write(json.dumps({
                    'plan_type': 'plus',
                    'rate_limit': {
                        'allowed': used < 100,
                        'limit_reached': used == 100,
                        'primary_window': {
                            'used_percent': used,
                            'limit_window_seconds': 18000,
                            'reset_after_seconds': 100,
                            'reset_at': 1900000000,
                        },
                    },
                }).encode())
                return
            self.send_response(200)
            self.send_header('Content-Type', 'application/json')
            self.end_headers()
            self.wfile.write(json.dumps({
                'accounts': {
                    'orbit-' + x: {
                        'id': 'orbit-' + x,
                        'account_routing_override': 'NO_CONSTRAINT',
                        'workspace_backend_origin': 'https://localhost',
                        'account': {
                            'workspace_backend_origin': 'https://localhost',
                            'account_id': 'orbit-' + x,
                            'plan_type': 'plus',
                            'account_routing_override': 'NO_CONSTRAINT',
                            'structure': 'personal',
                        },
                        'entitlement': {'subscription_plan': 'chatgptplus'},
                    } for x in 'AB'
                },
                'account_ordering': ['orbit-A', 'orbit-B'],
            }).encode())

        def do_POST(self):
            data = self.rfile.read(int(self.headers.get('Content-Length', 0)))
            if not self.path.endswith('/responses'):
                self.send_error(404)
                return
            acct = self.headers.get('chatgpt-account-id')
            if acct not in ('orbit-A', 'orbit-B'):
                self.send_error(403)
                return
            requests.append(acct)
            if monitor and acct == 'orbit-A':
                for _ in range(230):
                    if (base / 'armed').exists():
                        break
                    time.sleep(0.25)
            if b'Continue the original task' in data and acct == 'orbit-B':
                context_seen.append(b'orbit-seed' in data)
                self.send_response(200)
                self.send_header('Content-Type', 'text/event-stream')
                self.end_headers()
                for e in [
                    {'type': 'response.created', 'response': {'id': 'isotest'}},
                    {'type': 'response.output_item.done', 'item': {'type': 'message', 'id': 'm1', 'role': 'assistant', 'content': [{'type': 'output_text', 'text': 'successful continuation'}]}},
                    {'type': 'response.completed', 'response': {'id': 'isotest', 'status': 'completed'}},
                ]:
                    self.wfile.write(('data: ' + json.dumps(e) + '\n\n').encode())
                return
            self.send_response(429)
            self.send_header('Content-Type', 'application/json')
            self.end_headers()
            self.wfile.write(b'{"error":{"type":"usage_limit_reached","message":"usage limit reached","resets_in_seconds":3600}}')

    srv = ThreadingHTTPServer(('127.0.0.1', 0), Handler)
    threading.Thread(target=srv.serve_forever, daemon=True).start()
    with (home / 'config.toml').open('a') as f:
        f.write(
            f'\n[model_providers.localtest]\nname="Local test"\nbase_url="http://127.0.0.1:{srv.server_port}/v1"\n'
            'requires_openai_auth=true\nwire_api="responses"\nrequest_max_retries=0\nstream_max_retries=0\n'
        )

    def start():
        otherenv = env.copy()
        p = sp.Popen(
            [exe, 'app-server', '-c', f'chatgpt_base_url="http://127.0.0.1:{srv.server_port}"'],
            env=otherenv, cwd=home, stdin=sp.PIPE, stdout=sp.PIPE, stderr=sp.DEVNULL,
        )
        ps.append(p)
        notif_q = queue.Queue()
        resp_q = queue.Queue()
        qs.append(notif_q)
        seq = itertools.count(1)

        def read():
            for line in p.stdout:
                try:
                    msg = json.loads(line)
                except ValueError:
                    continue
                if 'id' in msg and 'method' not in msg:
                    resp_q.put(msg)
                else:
                    notif_q.put(msg)

        threading.Thread(target=read, daemon=True).start()

        def rpc(m, args=None):
            req_id = next(seq)
            p.stdin.write(json.dumps({'id': req_id, 'method': m, 'params': args or {}}).encode() + b'\n')
            p.stdin.flush()
            while True:
                r = resp_q.get(timeout=10)
                if r.get('id') == req_id:
                    if 'error' in r:
                        raise RuntimeError(f"{m} failed ({r['error'].get('code')}): {str(r['error'].get('message'))[:150]}")
                    return r['result']

        rpc('initialize', {'clientInfo': {'name': 'orbit_test', 'version': '1'}, 'capabilities': {'experimentalApi': True}})
        p.stdin.write(b'{"method":"initialized"}\n')
        p.stdin.flush()
        return rpc

    def localacct(x):
        payload = {
            'email': x + '@example.invalid',
            'https://api.openai.com/auth': {
                'chatgpt_account_id': 'orbit-' + x,
                'chatgpt_user_id': 'user-' + x,
                'chatgpt_plan_type': 'plus',
            },
        }
        fixture = 'test.' + base64.urlsafe_b64encode(json.dumps(payload).encode()).decode().rstrip('=') + '.notvalid'
        (home / 'auth.json').write_text(json.dumps({
            'auth_mode': 'chatgpt',
            'OPENAI_API_KEY': None,
            'last_refresh': datetime.datetime.now(datetime.timezone.utc).isoformat(),
            'tokens': {
                'account_id': 'orbit-' + x,
                'access_token': fixture,
                'id_token': fixture,
                'refresh_token': 'inactive',
            },
        }))

    def who(rpc):
        return (rpc('account/read', {'refreshToken': False}).get('account') or {}).get('email')

    localacct('B')
    (home / 'auth.json').rename(base / 'backup.json')
    localacct('A')
    a = start()
    print('Initial', who(a))
    s = a('accountSession/list', {'refreshWorkspaceMetadata': False})
    print('switch supported', s.get('supportsChatgptAccountSwitching'))
    print('list', list(s.keys()), [len(v) for v in s.values() if isinstance(v, list)])
    t = a('thread/start', {
        'ephemeral': False, 'modelProvider': 'localtest', 'model': 'gpt-5',
        'cwd': str(home), 'sandbox': 'read-only', 'approvalPolicy': 'never',
    })
    if 'thread' not in t:
        raise AssertionError('Missing thread')
    tid = t['thread']['id']
    assert t.get('modelProvider') == 'localtest'
    (base / 'writer').write_text(str(ps[0].pid))

    def launch():
        global ui
        port = int(srv.server_port)
        if port <= 0 or port > 65535:
            raise AssertionError(f'Invalid test port: {port}')
        ui = sp.Popen([
            'powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File',
            str(P(__file__).with_name('codex-resume-ui.ps1').resolve()),
            '-Base', str(base),
            '-Binary', binary,
            '-Codex', exe,
            '-Button', 'Enable monitoring' if monitor else 'Resume now',
            '-Case', scenario,
            '-Port', str(port),
        ])

    a('turn/start', {'threadId': tid, 'input': [{'type': 'text', 'text': 'orbit-seed'}]})
    if monitor:
        time.sleep(1)
        launch()
    while True:
        msg = qs[0].get(timeout=70)
        if msg.get('method') == 'error':
            print('error', msg['params'].get('willRetry'), str(msg['params']['error'].get('codexErrorInfo'))[:80])
        if msg.get('method') == 'turn/completed':
            print('turn', msg['params']['turn']['status'])
            break
    assert msg['params']['turn']['status'] == 'failed'
    if scenario == 'queued':
        idle = start()
        queued_id = idle('thread/start', {
            'ephemeral': False, 'modelProvider': 'localtest', 'model': 'gpt-5',
            'cwd': str(home), 'sandbox': 'read-only', 'approvalPolicy': 'never',
        })['thread']['id']
        idle('turn/start', {'threadId': queued_id, 'input': [{'type': 'text', 'text': 'pending fixture'}]})
        while qs[-1].get(timeout=10).get('method') != 'turn/completed':
            pass
        ps[-1].stdin.close()
        assert ps[-1].wait(8) == 0
        a('thread/queue/add', {'threadId': queued_id, 'clientUserMessageId': str(uuid.uuid4()), 'input': [{'type': 'text', 'text': 'pending'}]})
        assert a('thread/queue/list', {'threadId': queued_id})['data']
    if scenario == 'duplicate':
        seen = base / 'OrbitDirect/codex-resume'
        seen.mkdir(parents=True)
        key = hashlib.sha256(json.dumps([tid, msg['params']['turn']['id']], separators=(',', ':')).encode()).hexdigest()
        (seen / key).write_text(json.dumps({"state": "committed", "outcome": "completed"}), encoding="utf8")
    if not monitor:
        launch()
    if scenario in ('depleted', 'queued', 'refused', 'duplicate'):
        assert ui.wait(95) == 0
        assert not (base / 'open').exists() and ps[0].poll() is None
        assert (base / 'close').exists() == (scenario == 'refused')
        assert who(a) == 'A@example.invalid'
        if scenario == 'queued':
            assert a('thread/queue/list', {'threadId': queued_id})['data']
        assert usage_requests == [100 if scenario == 'depleted' else 14]
        print('PASS: no switch', scenario)
        sys.exit(0)

    def wait_file(name):
        for _ in range(300):
            if (base / name).exists():
                return (base / name).read_text()
            assert ui.poll() is None, 'UI exited early'
            time.sleep(0.2)
        raise TimeoutError(name)

    assert wait_file('close') == str(ps[0].pid)
    ps[0].stdin.close()
    assert ps[0].wait(8) == 0
    (base / 'closed').touch()
    assert wait_file('open') == tid
    b = start()
    assert who(b) == 'B@example.invalid'
    (base / 'writer').write_text(str(ps[1].pid))
    t2 = b('thread/resume', {'threadId': tid, 'modelProvider': 'localtest', 'approvalPolicy': 'never', 'sandbox': 'read-only'})
    assert t2['thread']['id'] == tid
    assert ui.wait(100) == 0
    time.sleep(2)
    turns = b('thread/read', {'threadId': tid, 'includeTurns': True})['thread']['turns']
    print('Same thread, account B, statuses:', [v['status'] for v in turns])
    assert [v['status'] for v in turns] == ['failed', 'completed']
    assert not b('thread/queue/list', {'threadId': tid})['data']
    assert usage_requests == [14]
    assert context_seen == [True]
    assert requests == ['orbit-A', 'orbit-B']
    assert len(list((base / 'OrbitDirect/codex-resume').iterdir())) == 1
    print('PASS: exactly one continuation')
finally:
    if ui and ui.poll() is None:
        try:
            ui.wait(15)
        except sp.TimeoutExpired:
            try:
                ui.terminate()
                ui.wait(5)
            except Exception:
                try:
                    ui.kill()
                    ui.wait(5)
                except Exception:
                    pass
    for p in ps:
        try:
            if p.stdin:
                p.stdin.close()
        except Exception:
            pass
        try:
            p.wait(3)
        except sp.TimeoutExpired:
            try:
                p.kill()
                p.wait(3)
            except Exception:
                pass
        except Exception:
            pass
    if srv is not None:
        try:
            srv.shutdown()
        except Exception:
            pass
    # WebView child processes may briefly retain cache files after the window exits.
    for attempt in range(10):
        tmp.cleanup()
        if not P(tmp.name).exists():
            break
        time.sleep(0.4)
    else:
        raise RuntimeError("Isolated profile cleanup failed")
