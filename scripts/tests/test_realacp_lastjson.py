"""Exercise the real rehearsal's output reader without any account or runtime."""
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / 'realacp' / 'real-run.sh'


def read_last(text):
    env = {**os.environ, 'REAL_RUN_SOURCED': '1', 'WEFTON_DATA_DIR': ''}
    return subprocess.run(['bash', '-c', 'source "$1"; lastjson', 'test', str(SCRIPT)],
                          input=text, text=True, capture_output=True, env=env, timeout=5)


class StandaloneProbe(unittest.TestCase):
    def test_only_grok_disables_updates_for_version_and_session(self):
        with tempfile.TemporaryDirectory() as temp:
            cli = Path(temp) / 'fixture'
            cli.write_text("""#!/usr/bin/env python3
import json, os, sys
value = os.environ.get('GROK_DISABLE_AUTOUPDATER', 'unset')
if sys.argv[1] == '--version':
    print(value)
else:
    for line in sys.stdin:
        request = json.loads(line)
        print(json.dumps({'id': request['id'], 'result': {'models': [value]}}), flush=True)
""")
            cli.chmod(0o755)
            for runtime, value in [('grok', '1'), ('copilot', '0')]:
                result = subprocess.run(
                    [sys.executable, SCRIPT.with_name('acp_probe.py'), '--runtime', runtime,
                     '--bin', cli, '--', 'stdio'], capture_output=True, text=True, timeout=10,
                    env=dict(os.environ, GROK_DISABLE_AUTOUPDATER='0'))
                self.assertEqual(result.returncode, 0, result.stderr)
                report = json.loads(result.stdout)
                self.assertEqual(report['version_line'], value)
                self.assertEqual(report['model_ids'], [value])


class LastJson(unittest.TestCase):
    def test_empty_output_is_a_clear_rehearsal_failure(self):
        result = read_last('\n  \n')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('no JSON output', result.stderr)
        self.assertIn('沒有 JSON 輸出', result.stderr)
        self.assertNotIn('Traceback', result.stderr)

    def test_last_nonempty_line_is_kept(self):
        result = read_last('progress\n{"ok":true}\n\n')
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout, '{"ok":true}\n')


if __name__ == '__main__':
    unittest.main()
