import base64
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest

class Recording(unittest.TestCase):
    def test_refuses_file_not_matching_reviewed_artifact(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            script = root / 'tools/runtime-identity/record-grok.py'
            script.parent.mkdir(parents=True)
            shutil.copy(Path(__file__).resolve().parents[1] / 'record-grok.py', script)
            identities = root / 'crates/transports/data/reviewed_runtimes.json'
            identities.parent.mkdir(parents=True)
            identities.write_text(json.dumps([{'runtime_id': 'xai.grok', 'os': 'linux', 'arch': 'x86_64', 'runtime_version': '2.0.21', 'binary_hash': ''}]))
            releases = root / 'crates/artifacts/data/reviewed_releases.json'
            releases.parent.mkdir(parents=True)
            sri = 'sha512-' + base64.b64encode(hashlib.sha512(b'expected').digest()).decode()
            releases.write_text(json.dumps([{'runtime_id':'xai.grok','version':'2.0.21','artifacts':[{'os':'linux','arch':'x86_64','sri':sri}]}]))
            candidate = root / 'candidate'
            candidate.write_bytes(b'other')
            result = subprocess.run(['python3', str(script), str(candidate)], capture_output=True)
            self.assertNotEqual(result.returncode, 0)
            self.assertEqual(json.loads(identities.read_text())[0]['binary_hash'], '')
            candidate.write_bytes(b'expected')
            result = subprocess.run(['python3', str(script), str(candidate)], capture_output=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(json.loads(identities.read_text())[0]['binary_hash'], hashlib.sha256(b'expected').hexdigest())
