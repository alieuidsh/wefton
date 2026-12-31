"""Hermetic tests for scripts/fetch-v8-inputs.sh: a fake pins file and a
local HTTP server, no outside traffic, no approved archives needed."""
import functools
import gzip
import hashlib
import http.server
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[3]
FETCH = ROOT / 'scripts' / 'fetch-v8-inputs.sh'

ARCHIVE_NAME = 'fake-archive.a.gz'
BINDINGS_NAME = 'fake-bindings.rs'
ARCHIVE_BYTES = b'fake archive contents for the fetch test\n' * 100
BINDINGS_BYTES = b'// fake bindings\n'


def sha(data):
    return hashlib.sha256(data).hexdigest()


class FetchTests(unittest.TestCase):
    def setUp(self):
        self.work = Path(tempfile.mkdtemp(prefix='fetch-v8-test-'))
        # A script-root layout the fetch script accepts: it reads the pins
        # next to itself, so the copy under test uses the fake pins.
        scripts = self.work / 'layout' / 'scripts'
        engine = self.work / 'layout' / 'engine'
        scripts.mkdir(parents=True)
        engine.mkdir(parents=True)
        shutil.copy(FETCH, scripts / 'fetch-v8-inputs.sh')
        packed = gzip.compress(ARCHIVE_BYTES, mtime=0)
        (engine / 'rusty-v8-pins.txt').write_text(
            'version 0.0.0-test\n'
            'url http://127.0.0.1:1/unused\n'
            f'file-archive {ARCHIVE_NAME}\n'
            f'size-archive-packed {len(packed)}\n'
            f'sha-archive-packed {sha(packed)}\n'
            f'size-archive {len(ARCHIVE_BYTES)}\n'
            f'archive {sha(ARCHIVE_BYTES)}\n'
            f'file-bindings {BINDINGS_NAME}\n'
            f'size-bindings {len(BINDINGS_BYTES)}\n'
            f'bindings {sha(BINDINGS_BYTES)}\n'
        )
        served = self.work / 'served'
        served.mkdir()
        (served / ARCHIVE_NAME).write_bytes(packed)
        (served / BINDINGS_NAME).write_bytes(BINDINGS_BYTES)
        handler = functools.partial(
            http.server.SimpleHTTPRequestHandler, directory=str(served))
        self.httpd = http.server.ThreadingHTTPServer(('127.0.0.1', 0), handler)
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()
        self.base = f'http://127.0.0.1:{self.httpd.server_port}'
        self.fetch = str(scripts / 'fetch-v8-inputs.sh')

    def tearDown(self):
        self.httpd.shutdown()
        self.httpd.server_close()
        shutil.rmtree(self.work, ignore_errors=True)

    def run_fetch(self, dest, base=None):
        return subprocess.run(
            ['sh', self.fetch, str(dest), base or self.base],
            capture_output=True, text=True, timeout=120)

    def test_fetch_checks_unpacks_and_is_idempotent(self):
        dest = self.work / 'dest'
        first = self.run_fetch(dest)
        self.assertEqual(first.returncode, 0, first.stderr)
        self.assertEqual((dest / 'librusty_v8.a').read_bytes(), ARCHIVE_BYTES)
        self.assertEqual((dest / 'src_binding.rs').read_bytes(), BINDINGS_BYTES)
        self.assertFalse((dest / ARCHIVE_NAME).exists())
        printed = dict(
            line[len('export '):].split('=', 1)
            for line in first.stdout.splitlines()
            if line.startswith('export RUSTY_V8_'))
        for key in ('RUSTY_V8_ARCHIVE', 'RUSTY_V8_SRC_BINDING_PATH'):
            self.assertIn(key, printed, first.stdout)
            # Single-quoted, absolute and real: the build runs elsewhere
            # and trusts these.
            value = printed[key]
            self.assertTrue(value.startswith("'") and value.endswith("'"), value)
            value = value[1:-1]
            self.assertTrue(os.path.isabs(value), value)
            self.assertTrue(os.path.isfile(value), value)
        again = self.run_fetch(dest)
        self.assertEqual(again.returncode, 0, again.stderr)

    def test_corrupt_archive_is_refused(self):
        served = self.work / 'served' / ARCHIVE_NAME
        raw = bytearray(served.read_bytes())
        raw[len(raw) // 2] ^= 1
        served.write_bytes(bytes(raw))
        dest = self.work / 'dest-bad'
        result = self.run_fetch(dest)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('sha256', result.stderr)
        self.assertFalse((dest / 'librusty_v8.a').exists())

    def test_unpacked_archive_hash_mismatch_is_refused_without_leftovers(self):
        pins = self.work / 'layout' / 'engine' / 'rusty-v8-pins.txt'
        pins.write_text(pins.read_text().replace(
            f'archive {sha(ARCHIVE_BYTES)}\n', f'archive {sha(b"wrong unpacked archive")}\n'))
        dest = self.work / 'dest-wrong-unpacked'
        result = self.run_fetch(dest)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('unpacked archive failed its sha256 check', result.stderr)
        self.assertFalse(dest.exists())
        self.assertEqual([p for p in self.work.iterdir() if p.name.startswith('.fetch-v8.')], [])

    def test_truncated_packed_archive_is_refused_without_leftovers(self):
        archive = self.work / 'served' / ARCHIVE_NAME
        archive.write_bytes(archive.read_bytes()[:-1])
        dest = self.work / 'dest-truncated'
        result = self.run_fetch(dest)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('wrong size', result.stderr)
        self.assertFalse(dest.exists())
        self.assertEqual([p for p in self.work.iterdir() if p.name.startswith('.fetch-v8.')], [])

    def test_missing_file_is_refused(self):
        (self.work / 'served' / BINDINGS_NAME).unlink()
        dest = self.work / 'dest-missing'
        result = self.run_fetch(dest)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('cannot fetch', result.stderr)

    def test_corrupt_bindings_are_refused(self):
        served = self.work / 'served' / BINDINGS_NAME
        raw = bytearray(BINDINGS_BYTES)
        raw[3] ^= 1
        served.write_bytes(bytes(raw))
        dest = self.work / 'dest-bad-bindings'
        result = self.run_fetch(dest)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('sha256', result.stderr)
        self.assertFalse(dest.exists())

    def test_wrong_size_is_refused(self):
        served = self.work / 'served' / BINDINGS_NAME
        served.write_bytes(BINDINGS_BYTES + b'extra\n')
        dest = self.work / 'dest-bad-size'
        result = self.run_fetch(dest)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('wrong size', result.stderr)
        self.assertFalse(dest.exists())

    def test_failed_fetch_leaves_no_temporary_folder(self):
        (self.work / 'served' / BINDINGS_NAME).unlink()
        dest = self.work / 'dest-failed'
        result = self.run_fetch(dest)
        self.assertNotEqual(result.returncode, 0)
        leftovers = [p for p in self.work.iterdir()
                     if p.name.startswith('.fetch-v8.')]
        self.assertEqual(leftovers, [])
        self.assertFalse(dest.exists())

    def test_existing_wrong_target_is_refused(self):
        dest = self.work / 'dest-wrong'
        dest.mkdir()
        (dest / 'librusty_v8.a').write_bytes(b'not the approved file\n')
        result = self.run_fetch(dest)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('already exists', result.stderr)

    def test_existing_file_target_is_refused(self):
        dest = self.work / 'dest-file'
        dest.write_bytes(b'not a folder\n')
        result = self.run_fetch(dest)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('already exists', result.stderr)

    def test_non_loopback_http_is_refused(self):
        dest = self.work / 'dest-plain'
        result = self.run_fetch(dest, 'http://example.invalid:9/')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('must be https', result.stderr)
        self.assertFalse(dest.exists())

    def test_lookalike_loopback_is_refused(self):
        dest = self.work / 'dest-fake-loop'
        result = self.run_fetch(dest, 'http://localhostevil:9/')
        self.assertNotEqual(result.returncode, 0)
        self.assertIn('must be https', result.stderr)
        self.assertFalse(dest.exists())

    def test_loopback_redirect_is_followed(self):
        served = self.work / 'served'
        real_archive = served / ARCHIVE_NAME
        real_archive.rename(served / 'moved-archive.a.gz')

        import http.server

        class Redirect(http.server.SimpleHTTPRequestHandler):
            def do_GET(self):
                if self.path == f'/{ARCHIVE_NAME}':
                    self.send_response(302)
                    self.send_header('Location', '/moved-archive.a.gz')
                    self.end_headers()
                    return
                return super().do_GET()

            def log_message(self, *args):
                pass

        self.httpd.shutdown()
        self.httpd.server_close()
        handler = functools.partial(Redirect, directory=str(served))
        self.httpd = http.server.ThreadingHTTPServer(('127.0.0.1', 0), handler)
        threading.Thread(target=self.httpd.serve_forever, daemon=True).start()
        base = f'http://127.0.0.1:{self.httpd.server_port}'
        dest = self.work / 'dest-redirect'
        result = self.run_fetch(dest, base)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((dest / 'librusty_v8.a').read_bytes(), ARCHIVE_BYTES)


if __name__ == '__main__':
    unittest.main()
