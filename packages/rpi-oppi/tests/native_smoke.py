"""Run a real rpi turn against a local, scripted Chat Completions endpoint."""
import argparse
import base64
import http.server
import json
from pathlib import Path
import subprocess
import tempfile
import threading


CALLS = [
    ('edit', {'path': 'file.txt', 'edits': [{'oldText': 'alpha', 'newText': 'beta'}]}),
    ('read', {'path': 'chart.png'}),
    ('bash', {'description': 'Print long output and exit with failure',
              'command': "echo FIRST_ERROR; printf '%060000d' 0; echo LAST_ERROR; exit 7"}),
]


PROBES = [
    ('write', {'filename': 'saved.txt', 'contents': '一\ntwo\n'}),
    ('read', {'file_path': 'file.txt', 'start_line': 1, 'lines': 1}),
    ('edit', {'filePath': 'alias.txt', 'edits': [{'old_string': 'first', 'new_string': '1'},
                                                {'old': 'second', 'new': '2'}]}),
    ('bash', {'script': 'echo alias_OK', 'timeoutSeconds': '3'}),
    ('write', {'path': 'missing.txt', 'payload': 'not a valid argument'}),
    ('bash', {'command': "printf 'stale\\rupdated\\r\\n'"}),
    ('bash', {'command': "(sleep 0.35; echo alive > after_timeout) & sleep 2", 'timeout': 0.15}),
    ('bash', {'command': "(sleep 0.35; echo still-running; echo live > after_return) & echo ok"}),
    ('bash', {'command': 'sleep 0.60; echo done'}),
    ('bash', {'command': "printf '%015000d' 1"}),
]


def run(binary, plugin, mode, gate=None):
    requests = []
    calls = CALLS if mode == "preview" else CALLS + PROBES

    if mode == 'settings':
        calls = [('bash', {'cmd': 'echo "$OPPI_TEST"; sleep 2'}),
                 ('bash', {'command': "printf '%0900d' 1", 'timeout_sec': '2'})]
    if gate:
        calls = [('write', {'file': 'denied.txt', 'text': 'blocked'}),
                 ('bash', {'cmd': 'touch denied-bash'})]

    class Provider(http.server.BaseHTTPRequestHandler):
        def log_message(self, *_):
            pass

        def do_POST(self):
            i = len(requests)
            requests.append(json.loads(self.rfile.read(int(self.headers['Content-Length']))))
            delta = {'role': 'assistant'}
            if i < len(calls):
                name, args = calls[i]
                delta['tool_calls'] = [{'index': 0, 'id': f'call_{i}', 'type': 'function',
                                        'function': {'name': name, 'arguments': json.dumps(args)}}]
            else:
                delta['content'] = 'smoke-complete'
            self.send_response(200)
            self.send_header('Content-Type', 'text/event-stream')
            self.end_headers()
            for content, reason in [(delta, None), ({}, 'tool_calls' if i < len(calls) else 'stop')]:
                chunk = {'id': f'turn{i}', 'object': 'chat.completion.chunk', 'created': 1,
                         'model': 'local', 'choices': [{'index': 0, 'delta': content, 'finish_reason': reason}]}
                self.wfile.write(('data: ' + json.dumps(chunk) + '\n\n').encode())
            self.wfile.write(b'data: [DONE]\n\n')

    with tempfile.TemporaryDirectory() as directory, http.server.ThreadingHTTPServer(('127.0.0.1', 0), Provider) as server:
        root = Path(directory)
        agent = root / 'agent'
        agent.mkdir()
        (root / 'alias.txt').write_text('first\nsecond\n')
        (root / 'AGENTS.md').write_text('fixture-project-instruction')
        (root / 'file.txt').write_text('alpha\n')
        (root / 'chart.png').write_bytes(base64.b64decode(
            'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII='))
        fixture = {'api': 'openai-completions', 'apiKey': 'local-fixture',
                   'baseUrl': f'http://127.0.0.1:{server.server_port}/v1',
                   'models': [{'id': 'local', 'input': ['text', 'image'], 'contextWindow': 128000, 'maxTokens': 2048}]}
        (agent / 'models.json').write_text(json.dumps({'providers': {'fixture': fixture}}))
        env = {'HOME': directory, 'TMPDIR': directory, 'PATH': '/usr/bin:/bin',
               'RPI_CODING_AGENT_DIR': str(agent), 'NO_PROXY': '*', 'TERM': 'dumb'}
        extra = []
        if mode != 'base':
            env.update(OPPI_MODE=mode, OPPI_OUTPUT_DIR=str(root / 'logs'))
            extra = ['--extension', plugin]
        if mode == 'settings':
            env.update(OPPI_MODE='full', OPPI_BASH_TIMEOUT='0.2', OPPI_MAX_OUTPUT_CHARS='600')
            (agent / 'settings.json').write_text(json.dumps({
                'shellPath': '/bin/bash', 'shellCommandPrefix': 'export OPPI_TEST=prefix_ok'}))
        if gate:
            env['RPI_PERMISSION_GATE'] = '1'
            extra.extend(['--extension', gate])
        thread = threading.Thread(target=server.serve_forever)
        thread.start()
        try:
            cli = subprocess.run([binary, '--local-only', *extra, '--append-system-prompt', 'fixture-appended-rule', '--no-skills',
                                  '--no-prompt-templates', '--no-session', '--mode', 'json', '--tools', 'edit,read,bash,write', '--provider',
                                  'fixture', '--model', 'local', '--thinking', 'off', '-p', 'Exercise preview tools'],
                                 cwd=root, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30)
        finally:
            server.shutdown()
            thread.join()
        assert cli.returncode == 0 and 'smoke-complete' in cli.stdout, cli.stderr + cli.stdout
        assert len(requests) == len(calls)+1
        messages = requests[-1]['messages']
        tools = requests[0]['tools']
        assert {t['function']['name'] for t in tools} == {'bash', 'write', 'read', 'edit'}
        assert '__rpi' not in json.dumps(tools)
        system = messages[0]['content']
        assert 'fixture-project-instruction' in system and 'fixture-appended-rule' in system
        results = [m['content'] for m in messages if m['role'] == 'tool']
        if mode == 'settings':
            assert '0.2s' in system and '600 characters' in system, system
            assert 'prefix_ok' in results[0] and 'timed out after 0.2s' in results[0], results[0]
            assert '300 chars omitted' in results[1] and 'Full output:' in results[1], results[1]
            saved, = (root / 'logs').glob('*.full.log')
            assert saved.read_text() == '0' * 899 + '1' and saved.stat().st_mode & 0o077 == 0
            print('PASS configured timeout, prefix, preview length and private output directory')
            return
        if gate:
            assert all('blocked tool' in text for text in results) and len(results) == 2, results
            assert not (root / 'denied.txt').exists() and not (root / 'denied-bash').exists()
            print('PASS permission gate blocked aliased write and bash without an approval UI')
            return
        assert (root / 'file.txt').read_text() == 'beta\n'
        events = [json.loads(s) for s in cli.stdout.splitlines() if s.startswith('{')]
        completed = [e for e in events if e['type'] == 'tool_execution_end']
        assert completed[2]['isError'] and completed[2]['result']['details']['exit_code'] == 7
        assert 'diff' in completed[0]['result']['details']
        edit, image, bash = [json.dumps(m) for m in results[:3]]
        assert 'data:image/png' in json.dumps(messages) and 'exited with code 7' in bash, bash[-240:]
        if mode != 'base':
            assert 'Diff:' in edit and 'alpha' in edit and 'beta' in edit, edit
            assert 'chart.png' in image, image
            assert all(x in bash for x in ('FIRST_ERROR', 'LAST_ERROR', 'Full output:')), bash[:240] + bash[-360:]
            assert len(bash) < 13000, len(bash)
        if mode == 'preview':
            print('PASS real edit, image and failed Bash results reached the model')
            return
        write, read, batch, script, missing, progress, timeout, background, _, medium = results[3:]
        assert not (root / 'missing.txt').exists()
        flags = {
            'aliases': sum([(root / 'saved.txt').exists(), read.startswith('beta'),
                            (root / 'alias.txt').read_text() == '1\n2\n', script.strip() == 'alias_OK']),
            'timeout_survived': (root / 'after_timeout').exists(),
            'return_survived': (root / 'after_return').exists(),
            'progress_collapsed': 'stale' not in progress and 'updated' in progress,
            'updates': sum(e['type'] == 'tool_execution_update' for e in events),
            'system_chars': len(system),
            'schema_chars': len(json.dumps(tools, separators=(',', ':'))),
            'long_error_chars': len(results[2]),
            'medium_chars': len(medium),
        }
        print(mode, json.dumps(flags))
        if mode == 'full':
            assert flags['updates'] == 0
            assert all(not e['isError'] for e in completed[3:7])
            assert completed[9]['isError'] and completed[9]['result']['details']['failure_kind'] == 'timeout'
            assert 'autonomous coding agent' in system and '300s' in system and '12000' in system
            assert '300s' in json.dumps(tools)
            assert (root / 'saved.txt').read_text() == '一\ntwo\n' and '2 lines, 8 bytes' in write, write
            assert (root / 'alias.txt').read_text() == '1\n2\n' and flags['aliases'] == 4, (write, read, batch, script)
            assert 'write takes' in missing and 'payload' in missing and 'content' in missing, missing
            assert flags['progress_collapsed'], progress
            assert 'timed out' in timeout and 'larger timeout' in timeout, timeout
            assert flags['timeout_survived'] and flags['return_survived'], (timeout, background)
            assert 'grep -n' in medium and 'sed -n' in medium and len(medium) < 13000
            logs = sorted(p.stat().st_size for p in (root / 'logs').glob('*.full.log'))
            assert logs == [15000, 60023], logs


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--rpi', type=Path, required=True)
    parser.add_argument('--extension', type=Path, required=True)
    parser.add_argument('--compare', action='store_true')
    parser.add_argument('--gate', type=Path, help='Also verify permission-gate denial in full mode')
    args = parser.parse_args()
    for mode in (['base', 'full', 'settings'] if args.compare else ['preview']):
        run(args.rpi.resolve(strict=True), args.extension.resolve(strict=True), mode)
    if args.gate:
        run(args.rpi.resolve(strict=True), args.extension.resolve(strict=True), 'full', args.gate.resolve(strict=True))
