"""Exercise the real rehearsal's output reader without any account or runtime."""
import os
from pathlib import Path
import subprocess
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / 'realacp' / 'real-run.sh'


def read_last(text):
    env = {**os.environ, 'REAL_RUN_SOURCED': '1', 'WEFTON_DATA_DIR': ''}
    return subprocess.run(['bash', '-c', 'source "$1"; lastjson', 'test', str(SCRIPT)],
                          input=text, text=True, capture_output=True, env=env, timeout=5)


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
