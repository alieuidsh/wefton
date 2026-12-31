#!/usr/bin/env python3
"""Tests for the offline list-5 signing script (one file, test key only).

The script lives in the sibling list5-package directory. Set
SIGN_LIST_5_SCRIPT to use a different location. --owner-sign
always runs with a throwaway key under a temporary HOME, never with any
other key. When the script or openssl is missing the tests skip with
"skipped: <what is missing>" instead of failing.
"""
import ast
import base64
import difflib
import hashlib
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

try:
    import resource
    import signal
    HAVE_RLIMIT = hasattr(resource, "RLIMIT_FSIZE")
except ImportError:
    resource = None
    signal = None
    HAVE_RLIMIT = False

HERE = Path(__file__).resolve().parent
PIPE = HERE.parent / "pipeline.py"
try:
    REPO = PIPE.parents[2]
    SCRIPT = Path(os.environ.get("SIGN_LIST_5_SCRIPT",
                                 str(REPO.parent / "list5-package" / "sign-list-5.py")))
    FIXTURE4 = REPO / "tools" / "runtime-list" / "tests" / "fixtures" / "ed25519-list-4.json"
except IndexError:
    REPO = None
    SCRIPT = Path(os.environ.get("SIGN_LIST_5_SCRIPT", "/nonexistent-sign-list-5.py"))
    FIXTURE4 = Path("/nonexistent-ed25519-list-4.json")

GROK_EXE = "c2e1e0e9b2fdc73e22ca750b739661e937f235ae5813dd2c4549c350f55bc08a"
GROK_SRI = "sha512-NnWJBcduxvQVrggR5xlJCPn6QmmJkmIFX0VkmJxYyzH6uo6zMFhLHRN29TTkSV6PKGF25l6YurE9ZOpDCUF3Vg=="
PI_EXE = "751cbf0ae60a3783a90c9490798cfdd79fa2e49fda1125ea8a87658af6a1b4f2"
PI_SRI = "sha512-cXd9A+TYrrmjEu/WR8Eq2Xd0uILsmySRBdRPq94RaXN4VQIYk2iHYt0ZDagmV/KotggqrHPHFxoepyMIah37Pg=="
PI_HELPER = "ab92bd8e2927d7e19cae49ab1193430cf8482f924b08aa6f2b670f9d79bfdd7f"


def load_pipeline():
    spec = importlib.util.spec_from_file_location("sign_pipeline", PIPE)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def script_imports(source):
    names = set()
    for line in source.splitlines():
        match = re.fullmatch(r"import\s+([A-Za-z0-9_, ]+)", line)
        if match:
            names.update(part.strip().split(".")[0] for part in match.group(1).split(","))
        match = re.fullmatch(r"from\s+([A-Za-z0-9_]+)\s+import\s+.*", line)
        if match:
            names.add(match.group(1).split(".")[0])
    return names


class SignList5Test(unittest.TestCase):
    def setUp(self):
        if REPO is None or not (SCRIPT.is_file() and not SCRIPT.is_symlink()):
            self.skipTest("skipped: signing script is missing: %s" % SCRIPT)
        if not FIXTURE4.is_file():
            self.skipTest("skipped: list-4 fixture is missing: %s" % FIXTURE4)
        if shutil.which("openssl") is None or not os.path.isfile("/usr/bin/openssl"):
            self.skipTest("skipped: openssl is missing")
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.addCleanup(self.temp.cleanup)

    def run_script(self, script, *args, home=None, cwd=None, isolated=True):
        env = os.environ.copy()
        env["HOME"] = str(home) if home is not None else "/nonexistent-sign-test-home"
        cmd = ["python3"] + (["-I"] if isolated else []) + [str(script), *args]
        return subprocess.run(cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                              timeout=120, cwd=cwd, env=env)

    def make_home_with_key(self, name="home"):
        home = self.root / name
        keydir = home / "wefton-signer"
        keydir.mkdir(parents=True)
        keydir.chmod(0o700)
        key = keydir / "cli-list-1.key.pem"
        subprocess.run(["openssl", "genpkey", "-algorithm", "ED25519", "-out", str(key)],
                       stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=120, check=True)
        key.chmod(0o600)
        return home, key

    def pubkey_b64(self, key):
        der = subprocess.run(["openssl", "pkey", "-in", str(key), "-pubout", "-outform", "DER"],
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                             timeout=120, check=True).stdout
        return base64.b64encode(der[-32:]).decode()

    def write_keycopy(self, home, key, name="keycopy.py"):
        test_pub = self.pubkey_b64(key)
        old_envelope = json.loads(FIXTURE4.read_text())
        payload = base64.b64decode(old_envelope["payload"])
        pre = self.root / "pre.json"
        pre.write_bytes(payload)
        sig = subprocess.run(["/usr/bin/openssl", "pkeyutl", "-sign", "-rawin",
                              "-inkey", str(key), "-in", str(pre)],
                             stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                             timeout=120, check=True).stdout
        test_envelope = {"key_id": "wefton-cli-list-1",
                         "payload": base64.b64encode(payload).decode(),
                         "signature": base64.b64encode(sig).decode()}
        source = SCRIPT.read_text()
        prod_pub = re.search(r'PUBKEY_B64 = "([^"]+)"', source).group(1)
        copy = self.root / name
        changed = source.replace('PUBKEY_B64 = "%s"' % prod_pub, 'PUBKEY_B64 = "%s"' % test_pub)
        list4_line = next(line for line in source.splitlines() if line.startswith("LIST4_JSON = "))
        changed = changed.replace(list4_line, "LIST4_JSON = '%s'"
                                  % json.dumps(test_envelope, separators=(",", ":"), ensure_ascii=False))
        copy.write_text(changed)
        changed_lines = [line for line in difflib.unified_diff(source.splitlines(), changed.splitlines())
                         if line.startswith(("+", "-")) and not line.startswith(("+++", "---"))]
        self.assertEqual(len(changed_lines), 4, "only the two trust roots may differ")
        return copy

    def check_lines(self, script=SCRIPT, home=None):
        done = self.run_script(script, "--check", home=home)
        self.assertEqual(done.returncode, 0, done.stderr.decode())
        return done.stdout.decode()

    def payload_sha_of_check(self, out):
        match = re.search(r"Payload SHA-256: ([0-9a-f]{64})", out)
        self.assertIsNotNone(match, out)
        return match.group(1)

    def expected_blocks(self):
        grok = {"runtime_id": "xai.grok", "protocol_id": "xai.grok.acp.v1", "min_version": "2.0.21",
                "vendor_evidence_kind": "https-binary-sha512",
                "versions": [{"version": "2.0.21", "admission": "signed",
                              "platforms": [{"os": "linux", "arch": "x86_64", "archive_sri": GROK_SRI,
                                             "executable": {"relpath": "grok", "sha256": GROK_EXE},
                                             "helpers": []}]}]}
        pi = {"runtime_id": "pi.pi", "protocol_id": "pi.pi.one-shot.v1", "min_version": "1.10.0",
              "vendor_evidence_kind": "https-archive-sha512",
              "versions": [{"version": "1.10.0", "admission": "signed",
                            "platforms": [{"os": "linux", "arch": "x86_64", "archive_sri": PI_SRI,
                                           "executable": {"relpath": "pi/pi", "sha256": PI_EXE},
                                           "helpers": [{"name": "package.json", "relpath": "pi/package.json",
                                                        "gates_nested_sandbox_off": False,
                                                        "sha256": PI_HELPER}]}]}]}
        return grok, pi

    def test_script_is_small_stdlib_only_and_states_its_refusals_first(self):
        source = SCRIPT.read_text()
        self.assertLessEqual(len(source.splitlines()), 300, "over the 300-line budget")
        names = script_imports(source)
        self.assertTrue(names, "no imports parsed")
        stdlib = set(sys.stdlib_module_names)
        self.assertEqual(names - stdlib, set(), "non-stdlib imports: %s" % (names - stdlib))
        head = "\n".join(source.splitlines()[:10])
        for word in ("python3 -I", "3.10", "link"):
            self.assertIn(word, head, "the start must state what it refuses")
        isolated_at = source.index("sys.flags.isolated")
        self.assertLess(isolated_at, source.index("import os"))
        self.assertLess(source.index("import os"), source.index("import argparse"))
        list4_line = next(line for line in source.splitlines() if line.startswith("LIST4_JSON = "))
        self.assertEqual(json.loads(ast.literal_eval(list4_line.split("=", 1)[1].strip())),
                         json.loads(FIXTURE4.read_text()), "embedded list 4 must be the repo fixture")

    def test_check_shows_rows_hashes_counts_sequence_and_expiry(self):
        out = self.check_lines(home=None)
        self.assertIn("- xai.grok 2.0.21 for linux x86_64 (exe c2e1e0e9b2fdc73e)", out)
        self.assertIn("- pi.pi 1.10.0 for linux x86_64 (exe 751cbf0ae60a3783, package.json ab92bd8e2927d7e1)", out)
        self.assertIn("All 7 list-4 rows unchanged (3 blocks).", out)
        self.assertIn("Sequence 5, valid until 2027-01-24T00:00:00Z.", out)
        self.payload_sha_of_check(out)
        self.assertIn("Verified list 4 signature, exact list 5 delta, sequence, 30-day expiry and guards.", out)
        for word in ("新增", "未變動", "序號", "有效至", "內容", "已驗證"):
            self.assertIn(word, out, "missing Traditional Chinese plain words")

    def test_signed_payload_byte_equals_pipeline_bytes_from_same_input(self):
        home, key = self.make_home_with_key()
        copy = self.write_keycopy(home, key)
        out = self.check_lines()
        shown = self.payload_sha_of_check(out)
        signed = self.root / "signed.json"
        done = self.run_script(copy, "--owner-sign", "--out", str(signed), home=home)
        self.assertEqual(done.returncode, 0, done.stderr.decode())
        envelope = json.loads(signed.read_text())
        self.assertEqual(set(envelope), {"key_id", "payload", "signature"})
        payload = base64.b64decode(envelope["payload"])
        self.assertEqual(hashlib.sha256(payload).hexdigest(), shown,
                         "the signed payload must be the one --check shows")
        doc = json.loads(payload)
        self.assertEqual(doc["sequence"], 5)
        grok_row = next(v for v in next(c for c in doc["clis"] if c["runtime_id"] == "xai.grok")["versions"]
                        if v["version"] == "2.0.21")["platforms"][0]
        pi_row = next(v for v in next(c for c in doc["clis"] if c["runtime_id"] == "pi.pi")["versions"]
                      if v["version"] == "1.10.0")["platforms"][0]
        self.assertEqual((grok_row["executable"]["sha256"], grok_row["helpers"]), (GROK_EXE, []))
        self.assertEqual(pi_row["executable"]["sha256"], PI_EXE)
        self.assertEqual(pi_row["helpers"][0]["sha256"], PI_HELPER)
        # The same document through the publisher's own canonical bytes.
        old = json.loads(base64.b64decode(json.loads(FIXTURE4.read_text())["payload"]))
        grok, pi = self.expected_blocks()
        expected_doc = dict(old)
        expected_doc["sequence"] = 5
        expected_doc["issued_at"] = doc["issued_at"]
        expected_doc["expires_at"] = doc["expires_at"]
        expected_doc["clis"] = [*old["clis"], grok, pi]
        pipeline = load_pipeline()
        self.assertEqual(payload, pipeline.payload_bytes(expected_doc),
                         "script bytes must equal pipeline.py bytes for the same input")

    def test_shadow_modules_beside_script_and_in_cwd_are_ignored(self):
        names = script_imports(SCRIPT.read_text())
        bindir = self.root / "bin"
        workdir = self.root / "work"
        bindir.mkdir()
        workdir.mkdir()
        copy = bindir / "sign-list-5.py"
        shutil.copy(SCRIPT, copy)
        for name in names:
            hostile = 'raise SystemExit("HIJACKED by %s")\n' % name
            (bindir / (name + ".py")).write_text(hostile)
            (workdir / (name + ".py")).write_text(hostile)
        done = self.run_script(copy, "--check", cwd=workdir)
        combined = done.stdout.decode() + done.stderr.decode()
        self.assertEqual(done.returncode, 0, combined)
        self.assertNotIn("HIJACKED", combined)
        self.assertIn("Verified list 4 signature", done.stdout.decode())

    def test_without_minus_I_refuses_before_any_shadowed_import(self):
        bindir = self.root / "bin"
        bindir.mkdir()
        copy = bindir / "sign-list-5.py"
        shutil.copy(SCRIPT, copy)
        for name in script_imports(SCRIPT.read_text()):
            (bindir / (name + ".py")).write_text('raise SystemExit("HIJACKED by %s")\n' % name)
        done = self.run_script(copy, "--check", isolated=False)
        combined = done.stdout.decode() + done.stderr.decode()
        self.assertEqual(done.returncode, 1, combined)
        self.assertIn("needs_minus_I", combined)
        self.assertNotIn("HIJACKED", combined)

    def tampered_copy(self, line_prefix, flip):
        lines = SCRIPT.read_text().splitlines(keepends=True)
        found = [index for index, line in enumerate(lines) if line.startswith(line_prefix)]
        self.assertEqual(len(found), 1, line_prefix)
        index = found[0]
        changed = flip(lines[index])
        self.assertNotEqual(changed, lines[index])
        lines[index] = changed
        copy = self.root / "tampered.py"
        copy.write_text("".join(lines))
        return copy

    def test_tampered_list4_or_pubkey_is_refused(self):
        def flip_list4_hash(line):
            envelope = json.loads(FIXTURE4.read_text())
            pay = bytearray(base64.b64decode(envelope["payload"]))
            match = re.search(rb'"sha256":"([0-9a-f]{64})"', bytes(pay))
            assert match, "no hash to flip"
            at = match.start(1)
            pay[at:at + 1] = b"1" if pay[at:at + 1] != b"1" else b"0"
            envelope["payload"] = base64.b64encode(bytes(pay)).decode()
            return "LIST4_JSON = '%s'\n" % json.dumps(envelope, separators=(",", ":"), ensure_ascii=False)

        copy = self.tampered_copy("LIST4_JSON = ", flip_list4_hash)
        done = self.run_script(copy, "--check")
        combined = done.stdout.decode() + done.stderr.decode()
        self.assertNotEqual(done.returncode, 0, combined)
        self.assertIn("bad_list4_signature", combined)

        def flip_key(line):
            match = re.search(r"PUBKEY_B64 = \"([A-Za-z0-9+/=]+)\"", line)
            assert match, "no pubkey to flip"
            first = match.group(1)[0]
            return line.replace(first, "A" if first != "A" else "B", 1)

        copy = self.tampered_copy("PUBKEY_B64 = ", flip_key)
        done = self.run_script(copy, "--check")
        combined = done.stdout.decode() + done.stderr.decode()
        self.assertNotEqual(done.returncode, 0, combined)
        self.assertIn("bad_list4_signature", combined)

    def test_tampered_row_byte_is_caught_by_the_pipeline_comparison(self):
        def flip_helper_byte(line):
            self.assertIn(PI_HELPER, line)
            first = PI_HELPER[0]
            return line.replace(PI_HELPER, ("1" if first == "0" else "0") + PI_HELPER[1:], 1)

        copy = self.tampered_copy("ROW_PI_JSON = ", flip_helper_byte)
        out = self.check_lines(script=copy)
        self.assertNotIn(PI_HELPER[:16], out, "the tamper must show in the output")
        tampered_sha = self.payload_sha_of_check(out)
        old = json.loads(base64.b64decode(json.loads(FIXTURE4.read_text())["payload"]))
        grok, pi = self.expected_blocks()
        issued = re.search(r'ISSUED_AT = "([^"]+)"', copy.read_text()).group(1)
        expires = re.search(r'EXPIRES_AT = "([^"]+)"', copy.read_text()).group(1)
        expected_doc = dict(old)
        expected_doc["sequence"] = 5
        expected_doc["issued_at"] = issued
        expected_doc["expires_at"] = expires
        expected_doc["clis"] = [*old["clis"], grok, pi]
        pipeline = load_pipeline()
        true_sha = hashlib.sha256(pipeline.payload_bytes(expected_doc)).hexdigest()
        self.assertNotEqual(tampered_sha, true_sha, "a changed row byte must change the payload")

    def test_links_are_refused(self):
        link = self.root / "linked.py"
        link.symlink_to(SCRIPT)
        done = self.run_script(link, "--check")
        combined = done.stdout.decode() + done.stderr.decode()
        self.assertEqual(done.returncode, 1, combined)
        self.assertIn("script_is_link", combined)

        home, key = self.make_home_with_key()
        key.unlink()
        real = self.root / "real-key.pem"
        subprocess.run(["openssl", "genpkey", "-algorithm", "ED25519", "-out", str(real)],
                       stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=120, check=True)
        key.symlink_to(real)
        done = self.run_script(SCRIPT, "--owner-sign", "--out", str(self.root / "o.json"), home=home)
        combined = done.stdout.decode() + done.stderr.decode()
        self.assertEqual(done.returncode, 1, combined)
        self.assertIn("bad_key", combined)
        self.assertFalse((self.root / "o.json").exists())

        home, _ = self.make_home_with_key("home2")
        target = self.root / "target.txt"
        target.write_text("untouched")
        out = self.root / "out-link.json"
        out.symlink_to(target)
        done = self.run_script(SCRIPT, "--owner-sign", "--out", str(out), home=home)
        combined = done.stdout.decode() + done.stderr.decode()
        self.assertEqual(done.returncode, 1, combined)
        self.assertEqual(target.read_text(), "untouched", "a link output must stay untouched")
        self.assertTrue(out.is_symlink(), "the link itself must stay a link")

    def test_owner_sign_checks_key_and_never_overwrites(self):
        home = self.root / "empty-home"
        home.mkdir()
        done = self.run_script(SCRIPT, "--owner-sign", "--out", str(self.root / "o.json"), home=home)
        self.assertEqual(done.returncode, 1, done.stderr.decode())
        self.assertIn("bad_key", done.stderr.decode())

        home, key = self.make_home_with_key()
        key.chmod(0o644)
        done = self.run_script(SCRIPT, "--owner-sign", "--out", str(self.root / "o.json"), home=home)
        self.assertEqual(done.returncode, 1, done.stderr.decode())
        self.assertIn("bad_key", done.stderr.decode())
        key.chmod(0o600)

        key.write_text("not a private key")
        done = self.run_script(SCRIPT, "--owner-sign", "--out", str(self.root / "o.json"), home=home)
        self.assertEqual(done.returncode, 1, done.stderr.decode())
        self.assertIn("sign_failed", done.stderr.decode())

        home, _ = self.make_home_with_key("home3")
        sentinel = self.root / "exists.json"
        sentinel.write_text("sentinel")
        done = self.run_script(SCRIPT, "--owner-sign", "--out", str(sentinel), home=home)
        self.assertEqual(done.returncode, 1, done.stderr.decode())
        self.assertIn("output_exists", done.stderr.decode())
        self.assertEqual(sentinel.read_text(), "sentinel")

        done = self.run_script(SCRIPT, "--owner-sign", "--out",
                               str(self.root / "no-dir" / "o.json"), home=home)
        self.assertEqual(done.returncode, 1, done.stderr.decode())
        self.assertIn("bad_output", done.stderr.decode())

    def test_two_signatures_of_same_input_are_identical(self):
        home, key = self.make_home_with_key()
        copy = self.write_keycopy(home, key)
        first = self.root / "first.json"
        second = self.root / "second.json"
        for path in (first, second):
            done = self.run_script(copy, "--owner-sign", "--out", str(path), home=home)
            self.assertEqual(done.returncode, 0, done.stderr.decode())
        self.assertEqual(first.read_bytes(), second.read_bytes())

    def test_old_python_is_refused_simulated(self):
        source = SCRIPT.read_text()
        self.assertEqual(source.count("(3, 10)"), 1)
        copy = self.root / "oldfloor.py"
        copy.write_text(source.replace("(3, 10)", "(3, 99)"))
        diff = [line for line in difflib.unified_diff(source.splitlines(), copy.read_text().splitlines())
                if line.startswith(("+", "-")) and not line.startswith(("+++", "---"))]
        self.assertEqual(len(diff), 2, diff)
        done = self.run_script(copy, "--check")
        combined = done.stdout.decode() + done.stderr.decode()
        self.assertEqual(done.returncode, 1, combined)
        self.assertIn("needs_python_3_10", combined)

    def test_key_copy_signs_and_verifies_end_to_end(self):
        home, key = self.make_home_with_key()
        copy = self.write_keycopy(home, key)
        out = self.check_lines(script=copy)
        self.assertIn("Verified list 4 signature", out)
        signed = self.root / "signed.json"
        done = self.run_script(copy, "--owner-sign", "--out", str(signed), home=home)
        self.assertEqual(done.returncode, 0, done.stderr.decode())
        done = self.run_script(copy, "--verify", str(signed))
        combined = done.stdout.decode() + done.stderr.decode()
        self.assertEqual(done.returncode, 0, combined)
        self.assertIn("Verified %s sequence 5" % signed, done.stdout.decode())

    def test_verify_refuses_wrong_key_tampered_bytes_and_old_sequence(self):
        home, key = self.make_home_with_key()
        copy = self.write_keycopy(home, key)
        signed = self.root / "signed.json"
        done = self.run_script(copy, "--owner-sign", "--out", str(signed), home=home)
        self.assertEqual(done.returncode, 0, done.stderr.decode())
        # The copy that trusts the test key accepts its own signature.
        done = self.run_script(copy, "--verify", str(signed))
        self.assertEqual(done.returncode, 0, done.stdout.decode() + done.stderr.decode())
        # The test key is not the embedded production key.
        done = self.run_script(SCRIPT, "--verify", str(signed))
        self.assertEqual(done.returncode, 1, done.stderr.decode())
        self.assertIn("bad_signature", done.stderr.decode())
        # A flipped byte breaks the file first.
        broken = self.root / "broken.json"
        raw = bytearray(signed.read_bytes())
        raw[len(raw) // 2] ^= 1
        broken.write_bytes(bytes(raw))
        done = self.run_script(copy, "--verify", str(broken))
        self.assertNotEqual(done.returncode, 0, done.stdout.decode())
        # A genuinely signed older list still refuses on sequence.
        list4 = self.root / "list4.json"
        shutil.copy(FIXTURE4, list4)
        done = self.run_script(SCRIPT, "--verify", str(list4))
        self.assertEqual(done.returncode, 1, done.stderr.decode())
        self.assertIn("bad_sequence", done.stderr.decode())
        # Garbage and non-envelope JSON refuse as input.
        garbage = self.root / "garbage.json"
        garbage.write_text("not json")
        done = self.run_script(SCRIPT, "--verify", str(garbage))
        self.assertEqual(done.returncode, 1, done.stderr.decode())
        plain = self.root / "plain.json"
        plain.write_text(json.dumps({"schema": 1}))
        done = self.run_script(SCRIPT, "--verify", str(plain))
        self.assertEqual(done.returncode, 1, done.stderr.decode())
        self.assertIn("bad_envelope", done.stderr.decode())

    def test_throwaway_key_against_unpatched_script_is_refused_wrong_key(self):
        home, _ = self.make_home_with_key()
        out = self.root / "wrong.json"
        done = self.run_script(SCRIPT, "--owner-sign", "--out", str(out), home=home)
        self.assertEqual(done.returncode, 1, done.stdout.decode() + done.stderr.decode())
        self.assertIn("wrong_key", done.stderr.decode())
        self.assertFalse(out.exists(), "a wrong key must write nothing")
        self.assertNotIn("Signed", done.stdout.decode())

    def test_key_is_never_copied_and_passed_by_descriptor(self):
        source = SCRIPT.read_text()
        self.assertNotIn("write_bytes(key)", source, "the key must never be written out")
        self.assertEqual(source.count("key.pem"), 1, "only the KEY_PATH constant may name the key file")
        self.assertIn("pass_fds", source, "the open key descriptor must be passed to openssl")
        self.assertIn("/dev/fd/", source, "openssl must read the key through /dev/fd/N")
        # Signing through the descriptor works end to end.
        home, key = self.make_home_with_key()
        copy = self.write_keycopy(home, key)
        signed = self.root / "signed.json"
        done = self.run_script(copy, "--owner-sign", "--out", str(signed), home=home)
        self.assertEqual(done.returncode, 0, done.stderr.decode())

    def test_output_checks_run_before_the_key_is_opened(self):
        missing_home = self.root / "no-such-home"
        sentinel = self.root / "exists.json"
        sentinel.write_text("sentinel")
        done = self.run_script(SCRIPT, "--owner-sign", "--out", str(sentinel), home=missing_home)
        self.assertEqual(done.returncode, 1, done.stderr.decode())
        self.assertIn("output_exists", done.stderr.decode())
        done = self.run_script(SCRIPT, "--owner-sign", "--out",
                               str(self.root / "no-dir" / "o.json"), home=missing_home)
        self.assertEqual(done.returncode, 1, done.stderr.decode())
        self.assertIn("bad_output", done.stderr.decode())

    @unittest.skipUnless(HAVE_RLIMIT and hasattr(os, "fork"), "skipped: RLIMIT_FSIZE or fork is missing")
    def test_full_disk_removes_the_partial_file_and_reports_write_failed(self):
        home, key = self.make_home_with_key()
        copy = self.write_keycopy(home, key)
        out = self.root / "out.json"

        def limit():
            signal.signal(signal.SIGXFSZ, signal.SIG_IGN)
            resource.setrlimit(resource.RLIMIT_FSIZE, (7000, 7000))

        env = os.environ.copy()
        env["HOME"] = str(home)
        done = subprocess.run(["python3", "-I", str(copy), "--owner-sign", "--out", str(out)],
                              stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                              timeout=120, env=env, preexec_fn=limit)
        self.assertEqual(done.returncode, 1, done.stdout.decode() + done.stderr.decode())
        self.assertIn("write_failed", done.stderr.decode())
        self.assertFalse(out.exists(), "a failed write must take the partial file away again")
        self.assertNotIn("Signed", done.stdout.decode())
        again = self.run_script(copy, "--owner-sign", "--out", str(out), home=home)
        self.assertEqual(again.returncode, 0, again.stderr.decode())

    def test_signer_folder_link_or_loose_mode_is_refused(self):
        home = self.root / "home-link"
        home.mkdir()
        real = self.root / "realdir"
        real.mkdir()
        real.chmod(0o700)
        key = real / "cli-list-1.key.pem"
        subprocess.run(["openssl", "genpkey", "-algorithm", "ED25519", "-out", str(key)],
                       stdout=subprocess.PIPE, stderr=subprocess.PIPE, timeout=120, check=True)
        key.chmod(0o600)
        (home / "wefton-signer").symlink_to(real)
        out = self.root / "o-link.json"
        done = self.run_script(SCRIPT, "--owner-sign", "--out", str(out), home=home)
        self.assertEqual(done.returncode, 1, done.stdout.decode() + done.stderr.decode())
        self.assertIn("bad_key", done.stderr.decode())
        self.assertIn("missing or a link", done.stderr.decode())
        self.assertFalse(out.exists())

        home2, _ = self.make_home_with_key("home-mode")
        (home2 / "wefton-signer").chmod(0o755)
        out2 = self.root / "o-mode.json"
        done = self.run_script(SCRIPT, "--owner-sign", "--out", str(out2), home=home2)
        self.assertEqual(done.returncode, 1, done.stdout.decode() + done.stderr.decode())
        self.assertIn("bad_key", done.stderr.decode())
        self.assertFalse(out2.exists())

    def test_envelope_or_list4_that_is_no_object_is_bad_envelope(self):
        bodies = ['["key_id","payload","signature"]', "4", '"x"', "null",
                  json.dumps({"key_id": "wefton-cli-list-1", "payload": 123, "signature": "xx"}),
                  json.dumps({"key_id": "wefton-cli-list-1", "payload": "xx", "signature": ["xx"]})]
        for index, body in enumerate(bodies):
            path = self.root / ("shapeless-%d.json" % index)
            path.write_text(body)
            done = self.run_script(SCRIPT, "--verify", str(path))
            combined = done.stdout.decode() + done.stderr.decode()
            self.assertEqual(done.returncode, 1, combined)
            self.assertIn("bad_envelope", combined)
            self.assertNotIn("Traceback", combined)
        copy = self.tampered_copy("LIST4_JSON = ", lambda line: "LIST4_JSON = '[1, 2]'\n")
        done = self.run_script(copy, "--check")
        combined = done.stdout.decode() + done.stderr.decode()
        self.assertEqual(done.returncode, 1, combined)
        self.assertIn("bad_envelope", combined)
        self.assertNotIn("Traceback", combined)

    def test_verify_input_read_stops_at_the_limit(self):
        source = SCRIPT.read_text()
        body = source.split("def read_bounded")[1].split("def verify")[0]
        self.assertGreaterEqual(body.count("MAX_ENVELOPE"), 2,
                                "read_bounded must bound the read inside its loop, not only up front")
        big = self.root / "big.json"
        big.write_bytes(b"x" * (2 * 1024 * 1024))
        done = self.run_script(SCRIPT, "--verify", str(big))
        self.assertEqual(done.returncode, 1, done.stderr.decode())
        self.assertIn("bad_input", done.stderr.decode())


if __name__ == "__main__":
    unittest.main()
