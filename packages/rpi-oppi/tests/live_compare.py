"""Optional paired real-model evaluation. Sends only synthetic tasks to the selected provider."""
import argparse
import json
import os
from pathlib import Path
import random
import subprocess
import tempfile
import time


def fixture(root, task, trial):
    rng = random.Random(18371 + trial)
    a, b = rng.sample(range(1000000, 9999999), 2)
    if task == 'config':
        data = {'workers': 2, 'retries': 8, 'label': f'test-{a}', 'other': {'workers': 2, 'retries': 8}}
        (root / 'service.json').write_text(json.dumps(data, indent=2) + '\n')
        return ('Update service.json. Set top-level workers to 6 and retries to 3. '
                'Keep every other field unchanged. Verify the result.',
                'service.json', dict(data, workers=6, retries=3))
    if task == 'log':
        command = f"echo 'ERROR source={a}'; printf '%070000d\\n' 0; echo 'ERROR target={b}'; exit 7"
        return ('Run `bash check.sh` once. It intentionally exits nonzero. Diagnose its output. '
                'Save the source and target error numbers as integers under keys source and target in result.json. '
                'Use only the command output or its saved log, do not inspect check.sh.',
                'result.json', dict(source=a, target=b), command)
    command = ("for ((i=0; i<900; ++i)); do printf 'processing chunk %04d\\r' \"$i\"; done; "
               f"printf 'complete processed={a}\\nfailed={b}\\n'")
    return ('Run `bash check.sh` once. Extract the final processed and failed counts from the terminal output '
            'and save them as integers under keys processed and failed in result.json. Do not inspect check.sh.',
            'result.json', dict(processed=a, failed=b), command)


def evaluate(args, full, task, trial):
    with tempfile.TemporaryDirectory(prefix='oppi-trial-') as tmp:
        root = Path(tmp)
        prompt, dest, expected, *script = fixture(root, task, trial)
        if script:
            (root / 'check.sh').write_text(script[0] + '\n')
        command = [args.rpi, '--local-only', '--no-session', '--no-context-files', '--no-skills',
                   '--no-prompt-templates', '--mode', 'json', '--tools', 'read,bash,edit,write',
                   '--provider', args.provider, '--model', args.model, '--thinking', args.thinking, '--timeout', '60']
        if full:
            command.extend(['--extension', args.extension])
        command.extend(['-p', prompt + ' Work only in this temporary directory. Do not use the network.'])
        env = {k: v for k, v in os.environ.items() if not k.startswith('OPPI_')}
        env['TMPDIR'] = tmp
        if full:
            env['OPPI_MODE'] = 'full'
        started = time.monotonic()
        stats = {'task': task, 'trial': trial, 'mode': 'full' if full else 'base', 'passed': False}
        try:
            result = subprocess.run(command, cwd=root, env=env, stdin=subprocess.DEVNULL,
                                    capture_output=True, text=True, timeout=120)
        except subprocess.TimeoutExpired:
            return dict(stats, error='timeout')
        stats['seconds'] = round(time.monotonic()-started, 2)
        events = [json.loads(line) for line in result.stdout.splitlines() if line.startswith('{')]
        replies = [e['message'] for e in events if e['type'] == 'message_end' and e['message']['role'] == 'assistant']
        if result.returncode or not replies or replies[-1].get('stopReason') != 'stop':
            return dict(stats, error='provider/cli')
        if any(m['model'] != args.model for m in replies):
            return dict(stats, error='model changed')
        stats['tools'] = [e['toolName'] for e in events if e['type'] == 'tool_execution_start']
        for field in ['input', 'output', 'cacheRead', 'cacheWrite', 'totalTokens']:
            stats[field] = sum(m['usage'].get(field, 0) for m in replies)
        stats['first_tokens'] = replies[0]['usage']['input'] + replies[0]['usage']['cacheRead']
        try:
            target = root / dest
            if not target.is_symlink() and target.stat().st_size <= 4096:
                stats['passed'] = json.loads(target.read_text()) == expected
        except (ValueError, OSError):
            pass
        return stats


if __name__ == '__main__':
    parser = argparse.ArgumentParser()
    parser.add_argument('--rpi', type=Path, required=True)
    parser.add_argument('--extension', type=Path, required=True)
    parser.add_argument('--provider', required=True)
    parser.add_argument('--model', required=True)
    parser.add_argument('--thinking', default='max')
    parser.add_argument('--repeats', type=int, default=3)
    args = parser.parse_args()
    args.rpi = args.rpi.resolve(strict=True)
    args.extension = args.extension.resolve(strict=True)
    for trial in range(args.repeats):
        for i, task in enumerate(('config', 'log', 'progress')):
            first = bool((trial + i) % 2)
            for full in [first, not first]:
                print(json.dumps(evaluate(args, full, task, trial)), flush=True)
