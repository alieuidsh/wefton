"""Exercise the piped installer with a loopback release server and no external traffic."""
import hashlib
import io
import os
from http.server import BaseHTTPRequestHandler, HTTPServer
from pathlib import Path
import subprocess
import tarfile
import tempfile
import threading
import unittest

SCRIPT = (Path(__file__).resolve().parents[2] / "install.sh").read_bytes()
LATEST = "/latest/download/"
PIN = "/download/v0.1.0/"
NAME = "wefton-0.1.0-x86_64-unknown-linux-gnu.tar.gz"


class Release(BaseHTTPRequestHandler):
    def do_GET(self):
        self.server.requests.append(self.path)
        data = self.server.files.get(self.path)
        if data is None:
            self.send_error(404)
            return
        if data == b"redirect":
            self.send_response(302)
            self.send_header("Location", f"http://127.0.0.1:{self.server.server_port}/bad")
        else:
            self.send_response(200)
        self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        try:
            self.wfile.write(data)
        except ConnectionError:
            pass  # curl rejects oversized responses before reading the body.

    def log_message(self, *args):
        pass


class Download(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = Path(tmp.name)
        self.bin = self.home / ".local/bin/wefton"
        self.record = self.home / ".local/share/wefton/installed"
        self.server = HTTPServer(("127.0.0.1", 0), Release)
        self.server.requests = []
        thread = threading.Thread(target=self.server.serve_forever, args=(0.02,))
        thread.start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(thread.join, 2)
        self.addCleanup(self.server.shutdown)
        self.env = dict(HOME=tmp.name, PATH=f"{tmp.name}:/usr/bin:/bin",
                        TMPDIR=tmp.name, TEST_PORT=str(self.server.server_port))
        # Only this test double knows the port. Keep curl's real redirect policy.
        self.tool("curl", """#!/usr/bin/python3
import os, sys
args = sys.argv[1:]
assert args[0] == '-q'
for flag in ['--proto', '--proto-redir']:
    assert args[args.index(flag)+1] == '=https'
for flag in ['--max-filesize', '--max-time', '--connect-timeout', '--max-redirs']:
    assert int(args[args.index(flag)+1]) > 0
url = args.pop()
base = 'https://github.com/alieuidsh/wefton/releases/'
assert url.startswith(base)
if os.getenv('OFFLINE'):
    sys.exit(6)
args[args.index('--proto')+1] = '=http,https'
os.execv('/usr/bin/curl', ['curl', *args, 'http://127.0.0.1:'+os.environ['TEST_PORT']+'/'+url[len(base):]])
""")
        self.tool("uname", '#!/bin/sh\ncase $1 in -m) echo "${CPU-x86_64}";; *) echo Linux;; esac\n')
        self.release(b"exit 0")

    def tool(self, name, body):
        path = self.home / name
        path.write_text(body)
        path.chmod(0o755)

    def release(self, body, base=LATEST):
        data = b"#!/bin/sh\n" + body + b"\n"
        buf = io.BytesIO()
        with tarfile.open(fileobj=buf, mode="w:gz") as tar:
            entry = tarfile.TarInfo(NAME[:-7] + "/bin/wefton")
            entry.size = len(data)
            tar.addfile(entry, io.BytesIO(data))
        archive = buf.getvalue()
        digest = hashlib.sha256(archive).hexdigest()
        sums = f"{digest}  wefton-0.1.0-aarch64-unknown-linux-gnu.tar.gz\n{digest} *{NAME}\n"
        self.server.files = {base + NAME: archive, base + "SHA256SUMS": sums.encode()}
        return data

    def pipe(self, *args, script=SCRIPT, **env):
        result = subprocess.run([self.shell, "-s", "--", *args], input=script,
                                capture_output=True, timeout=10, env={**self.env, **env})
        self.assertFalse(list(self.home.glob("tmp.*")))
        return result

    def test_install_download(self):
        for self.shell in ["dash", "bash"]:
            for cut in [len(SCRIPT)//2, SCRIPT.rfind(b"\n", 0, -1)+1, len(SCRIPT)-3]:
                self.pipe(script=SCRIPT[:cut])
            self.assertEqual(self.server.requests, [])
            first = self.release(b"exit 0")
            result = self.pipe()
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(self.bin.read_bytes(), first)
            self.assertEqual(result.stdout.decode().splitlines(),
                             [f'export PATH="{self.bin.parent}:$PATH"', "wefton setup"])
            self.assertEqual(self.server.requests, [LATEST+"SHA256SUMS", LATEST+NAME])
            for fault, message in [
                ("offline", "network"), ("404", "release"), ("archive404", "release"),
                ("redirect", "download"), ("sum", "checksum mismatch"),
                ("processor", "processor"), ("glibc", "glibc"), ("duplicate", "archive"),
                ("large", "download"), ("version", "archive"),
            ]:
                with self.subTest(shell=self.shell, fault=fault):
                    before = self.record.read_bytes()
                    self.release(b"exit 1" if fault == "glibc" else b"exit 0")
                    files = self.server.files
                    key = LATEST + "SHA256SUMS"
                    if fault == "404":
                        del files[key]
                    elif fault == "archive404":
                        del files[LATEST+NAME]
                    elif fault == "redirect":
                        files[key] = b"redirect"
                    elif fault == "sum":
                        files[LATEST+NAME] += b"x"
                    elif fault == "duplicate":
                        files[key] *= 2
                    elif fault == "large":
                        files[key] = b"x" * 1048577
                    elif fault == "version":
                        self.server.files = {k.replace(LATEST, PIN): v.replace(b"0.1.0", b"0.1.1")
                                             for k, v in files.items()}
                    args = ["--version", "v0.1.0"] if fault == "version" else []
                    result = self.pipe(*args, OFFLINE="1" if fault == "offline" else "",
                                       CPU="riscv64" if fault == "processor" else "x86_64")
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn(message, result.stderr.decode())
                    self.assertRegex(result.stderr.decode(), "[一-鿿]")
                    self.assertEqual(self.bin.read_bytes(), first)
                    self.assertEqual(self.record.read_bytes(), before)
                    self.assertNotIn("/bad", self.server.requests)
            self.server.requests.clear()
            second = self.release(b"# second\nexit 0", PIN)
            result = self.pipe("--version", "v0.1.0", PATH=f"{self.bin.parent}:"+self.env["PATH"])
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn(b"Updated wefton", result.stdout)
            self.assertIn(b"No further setup is needed", result.stdout)
            self.assertNotIn(b"wefton setup", result.stdout)
            self.assertEqual(self.bin.read_bytes(), second)
            self.assertEqual(self.record.read_text(), f"{hashlib.sha256(second).hexdigest()}  {self.bin}\n")
            self.assertEqual(self.server.requests, [PIN+"SHA256SUMS", PIN+NAME])
            self.bin.unlink()
            self.server.requests.clear()


if __name__ == "__main__":
    unittest.main()
