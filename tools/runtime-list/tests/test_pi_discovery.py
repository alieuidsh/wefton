import importlib.util
from pathlib import Path
import unittest

path = Path(__file__).resolve().parents[1] / 'pi_discovery.py'
spec = importlib.util.spec_from_file_location('pi_discovery', path)
pi = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pi)

class PiDiscoveryTest(unittest.TestCase):
    def test_registry_latest_is_only_a_candidate(self):
        raw = b'{"name":"@earendil-works/pi-coding-agent","dist-tags":{"latest":"1.10.0"}}'
        self.assertEqual(pi.parse_registry_latest(raw), '1.10.0')
        for raw in (b'{"name":"evil","dist-tags":{"latest":"1.10.0"}}', b'{"name":"@earendil-works/pi-coding-agent","dist-tags":{"latest":"1.0.0/evil"}}'):
            with self.assertRaises(ValueError): pi.parse_registry_latest(raw)

    def test_native_release_candidate_only_accepts_pinned_project_urls(self):
        import json
        doc = {'tag_name': 'v1.10.0', 'draft': False, 'prerelease': False,
               'assets': [{'name': 'pi-linux-x64.tar.gz', 'browser_download_url':
                           'https://github.com/earendil-works/pi/releases/download/v1.10.0/pi-linux-x64.tar.gz'}]}
        candidate = pi.parse_native_release(json.dumps(doc).encode())
        self.assertEqual(candidate['version'], '1.10.0')
        self.assertFalse(candidate['authorized'])
        doc['assets'][0]['browser_download_url'] = 'https://evil.example/a'
        with self.assertRaises(ValueError): pi.parse_native_release(json.dumps(doc).encode())
        doc['tag_name'] = 'v1.10.0/evil'
        with self.assertRaises(ValueError): pi.parse_native_release(json.dumps(doc).encode())

    def test_main_reads_only_native_release(self):
        import contextlib, io, json
        from unittest.mock import patch
        doc = {'tag_name': 'v1.10.0', 'draft': False, 'prerelease': False,
               'assets': [{'name': 'pi-linux-x64.tar.gz', 'browser_download_url':
                           'https://github.com/earendil-works/pi/releases/download/v1.10.0/pi-linux-x64.tar.gz'}]}
        seen = []
        class Opener:
            def open(self, req, timeout):
                seen.append(req.full_url)
                return io.BytesIO(json.dumps(doc).encode())
        out = io.StringIO()
        with patch.object(pi.urllib.request, 'build_opener', return_value=Opener()), contextlib.redirect_stdout(out):
            pi.main()
        self.assertEqual(seen, [pi.NATIVE_RELEASE_URL])
        self.assertEqual(json.loads(out.getvalue())['native_candidate']['version'], '1.10.0')

    def test_native_archive_measured_without_authority(self):
        import hashlib, base64
        version = '1.10.0'
        url = 'https://github.com/earendil-works/pi/releases/download/v1.10.0/pi-linux-x64.tar.gz'
        result = pi.measure_native(version, url, lambda actual, limit: b'fixture')
        self.assertEqual(result['size'], 7)
        self.assertEqual(result['sri'], 'sha512-' + base64.b64encode(hashlib.sha512(b'fixture').digest()).decode())
        self.assertFalse(result['authorized'])
        with self.assertRaises(ValueError):
            pi.measure_native(version, 'https://evil.example/a', lambda *_: b'fixture')

    def test_native_observations_persist_and_skip_early(self):
        import json, tempfile
        doc = {'tag_name': 'v1.10.0', 'draft': False, 'prerelease': False,
               'assets': [{'name': 'pi-linux-x64.tar.gz', 'browser_download_url':
                           'https://github.com/earendil-works/pi/releases/download/v1.10.0/pi-linux-x64.tar.gz'}]}
        metadata = lambda: json.dumps(doc).encode()
        measure = lambda version, url: pi.measure_native(version, url, lambda *_: b'fixture')
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory) / 'state.json'
            self.assertFalse(pi.poll_measured(path, 0, metadata, measure)['eligible'])
            self.assertFalse(pi.poll_measured(path, 1, lambda: self.fail('early'), measure)['looked'])
            self.assertTrue(pi.poll_measured(path, 7200, metadata, measure)['eligible'])

    def test_workflow_persists_native_observations(self):
        workflow = (Path(__file__).resolve().parents[3] / '.github/workflows/runtime-list.yml').read_text()
        self.assertIn('pi_discovery.py --state observation-state.json', workflow)

    def test_native_event_looks_after_coalescing(self):
        import json, tempfile
        doc = {'tag_name':'v1.10.0','draft':False,'prerelease':False,'assets':[{'name':'pi-linux-x64.tar.gz','browser_download_url':'https://github.com/earendil-works/pi/releases/download/v1.10.0/pi-linux-x64.tar.gz'}]}
        seen = []
        def metadata():
            seen.append(1)
            return json.dumps(doc).encode()
        measure = lambda version, url: pi.measure_native(version, url, lambda *_: b'fixture')
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory)/'state'
            pi.poll_measured(path, 0, metadata, measure)
            pi.poll_measured(path, 100, metadata, measure, force_event=True)
            self.assertEqual(len(seen), 1)
            pi.poll_measured(path, 400, metadata, measure, force_event=True)
            self.assertEqual(len(seen), 2)
