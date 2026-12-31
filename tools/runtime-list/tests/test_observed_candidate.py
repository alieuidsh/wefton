import importlib.util
import hashlib
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
import observation_clock as clock
spec = importlib.util.spec_from_file_location('pipeline', ROOT / 'pipeline.py')
pipeline = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pipeline)

class ObservedCandidateTest(unittest.TestCase):
    def test_recheck_binds_two_looks_to_fixed_url_and_bytes(self):
        version = '2.0.25'
        url = 'https://x.ai/cli/unified/agent-host-2.0.25-linux-x86_64'
        data = b'fixture'
        artifact = (version, url, len(data), hashlib.sha512(data).hexdigest())
        state, _ = clock.observe(None, artifact, 100)
        with self.assertRaises(ValueError):
            pipeline.validate_observed_artifact('xai.grok', version, url, data, state, 100)
        state, _ = clock.observe(state, artifact, 7300)
        pipeline.validate_observed_artifact('xai.grok', version, url, data, state, 7300)
        with self.assertRaises(ValueError):
            pipeline.validate_observed_artifact('xai.grok', version, url, b'changed', state, 7300)
        with self.assertRaises(ValueError):
            pipeline.validate_observed_artifact('xai.grok', version, 'https://evil.test/bin', data, state, 7300)

    def test_candidate_derives_exact_grok_row_only_after_confirmation(self):
        import tempfile
        from types import SimpleNamespace
        from unittest.mock import patch
        version = '2.0.25'
        url = 'https://x.ai/cli/unified/agent-host-2.0.25-linux-x86_64'
        data = b'fixture'
        artifact = (version, url, len(data), hashlib.sha512(data).hexdigest())
        cfg = {'runtime_id': 'xai.grok', 'setup_cmd': []}
        platform = {'os': 'linux', 'arch': 'x86_64', 'executable': {'relpath': 'grok'}}
        state, _ = clock.observe(None, artifact, 100)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            clock.save_state(root / 'state', {'xai.grok': state})
            args = SimpleNamespace(observations=str(root / 'state'), now=7300)
            with patch.object(pipeline, 'fetch_observed_bytes', return_value=data):
                status, row = pipeline.candidate_observed(cfg, platform, version, args, root, probe=False)
                self.assertNotEqual(status, 'signed')
                state, _ = clock.observe(state, artifact, 7300)
                clock.save_state(root / 'state', {'xai.grok': state})
                status, row = pipeline.candidate_observed(cfg, platform, version, args, root, probe=False)
            self.assertEqual(status, 'signed')
            self.assertEqual(row['download'], {'url': url, 'size': len(data)})
            self.assertEqual(row['executable']['sha256'], hashlib.sha256(data).hexdigest())

    def test_native_pi_candidate_only_uses_recorded_member(self):
        import io, tarfile, tempfile
        from types import SimpleNamespace
        from unittest.mock import patch
        stream = io.BytesIO()
        with tarfile.open(fileobj=stream, mode='w:gz') as tar:
            info = tarfile.TarInfo('pi/pi')
            info.size = 7
            tar.addfile(info, io.BytesIO(b'fixture'))
            helper = tarfile.TarInfo('pi/package.json')
            helper.size = 2
            tar.addfile(helper, io.BytesIO(b'{}'))
        data = stream.getvalue()
        url = 'https://github.com/earendil-works/pi/releases/download/v1.10.0/pi-linux-x64.tar.gz'
        artifact = ('1.10.0', url, len(data), hashlib.sha512(data).hexdigest())
        state, _ = clock.observe(None, artifact, 0)
        state, _ = clock.observe(state, artifact, 7200)
        cfg = {'runtime_id': 'pi.pi'}
        platform = {'os': 'linux', 'arch': 'x86_64', 'executable': {'relpath': 'pi/pi'},
                    'helpers': [{'name': 'package.json', 'relpath': 'pi/package.json',
                                 'gates_nested_sandbox_off': False}]}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            clock.save_state(root / 'state', {'pi.pi': state})
            args = SimpleNamespace(observations=str(root / 'state'), now=7200)
            with patch.object(pipeline, 'fetch_observed_bytes', return_value=data):
                status, row = pipeline.candidate_observed(cfg, platform, '1.10.0', args, root, probe=False)
            self.assertEqual(status, 'signed')
            self.assertEqual(row['executable']['sha256'], hashlib.sha256(b'fixture').hexdigest())
            # The launch requires the helper: the observed row emits it
            # measured, exactly as a reviewed archive row does.
            self.assertEqual(row['helpers'], [{'name': 'package.json', 'relpath': 'pi/package.json',
                                               'gates_nested_sandbox_off': False,
                                               'sha256': hashlib.sha256(b'{}').hexdigest()}])

    def test_native_pi_candidate_refuses_without_its_helper(self):
        import io, tarfile, tempfile
        from types import SimpleNamespace
        from unittest.mock import patch
        stream = io.BytesIO()
        with tarfile.open(fileobj=stream, mode='w:gz') as tar:
            info = tarfile.TarInfo('pi/pi')
            info.size = 7
            tar.addfile(info, io.BytesIO(b'fixture'))
        data = stream.getvalue()
        url = 'https://github.com/earendil-works/pi/releases/download/v1.10.0/pi-linux-x64.tar.gz'
        artifact = ('1.10.0', url, len(data), hashlib.sha512(data).hexdigest())
        state, _ = clock.observe(None, artifact, 0)
        state, _ = clock.observe(state, artifact, 7200)
        cfg = {'runtime_id': 'pi.pi'}
        platform = {'os': 'linux', 'arch': 'x86_64', 'executable': {'relpath': 'pi/pi'},
                    'helpers': [{'name': 'package.json', 'relpath': 'pi/package.json',
                                 'gates_nested_sandbox_off': False}]}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            clock.save_state(root / 'state', {'pi.pi': state})
            args = SimpleNamespace(observations=str(root / 'state'), now=7200)
            with patch.object(pipeline, 'fetch_observed_bytes', return_value=data):
                status, _ = pipeline.candidate_observed(cfg, platform, '1.10.0', args, root, probe=False)
            self.assertNotEqual(status, 'signed')

    def test_pipeline_dispatches_observed_runtime_to_gate(self):
        import json
        from types import SimpleNamespace
        from unittest.mock import patch
        # The dispatched kind is the shipped config's own, never a
        # fixture spelling: a mocked kind masked the dead branch.
        shipped = json.loads((ROOT / 'clis.json').read_text())['clis']
        grok = next(entry for entry in shipped if entry['runtime_id'] == 'xai.grok')
        self.assertEqual(grok['vendor_evidence_kind'], 'https-binary-sha512')
        cfg = {'runtime_id': 'xai.grok', 'vendor_evidence_kind': grok['vendor_evidence_kind']}
        with patch.object(pipeline, 'candidate_observed', return_value=('no_evidence', None)) as candidate:
            result = pipeline.candidate(cfg, {}, '2.0.25', SimpleNamespace(), Path('.'))
        self.assertEqual(result, ('no_evidence', None))
        candidate.assert_called_once()

    def test_grok_latest_uses_confirmed_observation_with_binary_kind(self):
        import json
        import tempfile
        from types import SimpleNamespace
        shipped = json.loads((ROOT / 'clis.json').read_text())['clis']
        cfg = next(entry for entry in shipped if entry['runtime_id'] == 'xai.grok')
        version = '2.0.22'
        url = 'https://x.ai/cli/unified/agent-host-2.0.22-linux-x86_64'
        data = b'fixture'
        artifact = (version, url, len(data), hashlib.sha512(data).hexdigest())
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            state, _ = clock.observe(None, artifact, 100)
            clock.save_state(root / 'state', {'xai.grok': state})
            args = SimpleNamespace(observations=str(root / 'state'), now=100 + 3 * 3600)
            version_out, outcome = pipeline.ci_latest_for(cfg, {}, args)
            self.assertIsNone(version_out)
            self.assertEqual(outcome['outcome'], 'not_confirmed')
            state, _ = clock.observe(state, artifact, 100 + 3 * 3600)
            clock.save_state(root / 'state', {'xai.grok': state})
            version_out, outcome = pipeline.ci_latest_for(cfg, {}, args)
            self.assertEqual(version_out, version)
            self.assertIsNone(outcome)

    def test_candidate_and_recheck_use_branch_observations(self):
        workflow = (ROOT.parents[1] / '.github/workflows/runtime-list.yml').read_text()
        self.assertGreaterEqual(workflow.count('--observations observation-state.json'), 2)

    def test_observed_latest_cannot_downgrade_previous_row(self):
        config = {'runtime_id': 'xai.grok', 'min_version': '2.0.0'}
        existing = {'xai.grok': {'min_version': '2.0.0', 'versions': [{'version': '2.1.0'}]}}
        self.assertTrue(pipeline.latest_semver_exceeds('2.0.99', config, existing, {}))
        self.assertFalse(pipeline.latest_semver_exceeds('2.1.1', config, existing, {}))

    def test_muse_requires_two_matching_manifest_looks(self):
        import tempfile
        from types import SimpleNamespace
        from unittest.mock import patch
        version = '1.5.4-R1.1'
        url = f'https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version={version}&file=muse-x86-linux'
        data = b'fixture'
        sha = hashlib.sha256(data).hexdigest()
        artifact = (version, url, len(data), sha)
        manifest = {'version': version, 'artifacts': {'x86_linux': {'url': url, 'checksum': sha, 'size': len(data)}}}
        cfg = {'runtime_id': 'meta.muse', 'vendor_evidence_kind': 'meta-manifest-sha256',
               'latest_url': pipeline.MUSE_STABLE_POINTER, 'manifest_url': 'legacy'}
        platform = {'os': 'linux', 'arch': 'x86_64', 'manifest_artifact': 'x86_linux', 'executable': {'relpath': 'muse'}}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            state, _ = clock.observe(None, artifact, 100)
            clock.save_state(root / 'state', {'meta.muse/linux/x86_64': state})
            args = SimpleNamespace(observations=str(root / 'state'), now=7300)
            with patch.object(pipeline, 'fetch_observed_bytes', return_value=data):
                status, row = pipeline.candidate_meta(cfg, platform, version, args, root, manifest=manifest, probe=False)
                self.assertNotEqual(status, 'signed')
                state, _ = clock.observe(state, artifact, 7300)
                clock.save_state(root / 'state', {'meta.muse/linux/x86_64': state})
                status, row = pipeline.candidate_meta(cfg, platform, version, args, root, manifest=manifest, probe=False)
            self.assertEqual(status, 'signed')
            self.assertEqual(row['download'], {'url': url, 'size': len(data)})

    def test_fetch_bound_covers_current_muse_artifact(self):
        self.assertGreaterEqual(pipeline.FETCH_LIMIT, 539285880)
        self.assertLessEqual(pipeline.FETCH_LIMIT, 1073741824)

    def test_agy_archive_requires_two_observations(self):
        import io, tarfile, tempfile
        from types import SimpleNamespace
        from unittest.mock import patch
        stream = io.BytesIO()
        with tarfile.open(fileobj=stream, mode='w:gz') as tar:
            info = tarfile.TarInfo('antigravity')
            info.size = 7
            tar.addfile(info, io.BytesIO(b'fixture'))
        data = stream.getvalue()
        version = '1.6.3'
        url = f'https://storage.googleapis.com/antigravity-public/antigravity-cli/{version}-123/linux-x64/cli_linux_x64.tar.gz'
        artifact = (version, url, len(data), hashlib.sha512(data).hexdigest())
        cfg = {'runtime_id':'google.agy', 'vendor_evidence_kind':'https-archive-sha512',
               'latest_url':'https://storage.googleapis.com/antigravity-public/antigravity-cli/latest',
               'archive_member':'antigravity'}
        platform = {'os':'linux','arch':'x86_64','executable':{'relpath':'antigravity'},'helpers':[]}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            state, _ = clock.observe(None, artifact, 100)
            clock.save_state(root / 'state', {'google.agy': state})
            args = SimpleNamespace(observations=str(root / 'state'), now=7300)
            with patch.object(pipeline, 'fetch_observed_bytes', return_value=data):
                status, _ = pipeline.candidate_archive(cfg, platform, version, args, root, probe=False)
                self.assertNotEqual(status, 'signed')
                state, _ = clock.observe(state, artifact, 7300)
                clock.save_state(root / 'state', {'google.agy': state})
                status, row = pipeline.candidate_archive(cfg, platform, version, args, root, probe=False)
            self.assertEqual(status, 'signed')
            self.assertEqual(row['download'], {'url':url, 'size':len(data)})

    def test_archive_extraction_refuses_expanded_size_over_limit(self):
        import io, tarfile, tempfile
        from unittest.mock import patch
        stream = io.BytesIO()
        with tarfile.open(fileobj=stream, mode='w:gz') as tar:
            info = tarfile.TarInfo('file')
            info.size = 20
            tar.addfile(info, io.BytesIO(b'x' * 20))
        with tempfile.TemporaryDirectory() as directory, patch.object(pipeline, 'FETCH_LIMIT', 10):
            with self.assertRaises(ValueError):
                pipeline.extract(stream.getvalue(), Path(directory))

    def test_pi_archive_with_link_is_never_proposed(self):
        import io, tarfile, tempfile
        from types import SimpleNamespace
        from unittest.mock import patch
        stream = io.BytesIO()
        with tarfile.open(fileobj=stream, mode='w:gz') as tar:
            info = tarfile.TarInfo('pi/pi'); info.size = 7
            tar.addfile(info, io.BytesIO(b'fixture'))
            link = tarfile.TarInfo('pi/escape'); link.type = tarfile.SYMTYPE; link.linkname = '/etc/passwd'
            tar.addfile(link)
        data = stream.getvalue()
        url = 'https://github.com/earendil-works/pi/releases/download/v1.10.0/pi-linux-x64.tar.gz'
        artifact = ('1.10.0',url,len(data),hashlib.sha512(data).hexdigest())
        state, _ = clock.observe(None, artifact, 0); state, _ = clock.observe(state, artifact, 7200)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            clock.save_state(root / 'state', {'pi.pi':state})
            args = SimpleNamespace(observations=str(root/'state'), now=7200)
            cfg = {'runtime_id':'pi.pi'}
            platform = {'os':'linux','arch':'x86_64','executable':{'relpath':'pi/pi'}}
            with patch.object(pipeline, 'fetch_observed_bytes', return_value=data):
                status, _ = pipeline.candidate_observed(cfg, platform, '1.10.0', args, root, probe=False)
            self.assertNotEqual(status, 'signed')

    def test_extract_refuses_duplicate_paths(self):
        import io, tarfile, tempfile
        stream = io.BytesIO()
        with tarfile.open(fileobj=stream, mode='w:gz') as tar:
            for data in (b'one', b'two'):
                entry = tarfile.TarInfo('pi/pi'); entry.size = len(data)
                tar.addfile(entry, io.BytesIO(data))
        with tempfile.TemporaryDirectory() as directory:
            with self.assertRaises(ValueError):
                pipeline.extract(stream.getvalue(), Path(directory))

    def test_grok_candidate_and_recheck_require_two_looks_and_same_bytes(self):
        import json, tempfile, time
        from unittest.mock import patch
        version = '2.0.25'
        url = 'https://x.ai/cli/unified/agent-host-2.0.25-linux-x86_64'
        data = b'fixture'
        artifact = (version, url, len(data), hashlib.sha512(data).hexdigest())
        now = int(time.time())
        prior = {'schema':1,'sequence':1,'issued_at':'2026-01-01T00:00:00Z','expires_at':'2099-01-01T00:00:00Z','clis':[],'deny':[]}
        cfg = {'clis':[{'runtime_id':'xai.grok','protocol_id':'xai.grok.acp.v1','min_version':'2.0.21','vendor_evidence_kind':'https-binary-sha512','setup_cmd':[],'platforms':[{'os':'linux','arch':'x86_64','executable':{'relpath':'grok'},'helpers':[]}]}]}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name, value in {'previous':prior,'floor':{'schema':1,'clis':[]},'config':cfg,'pins':{'pins':{}},'deny':{'deny':[]}}.items():
                (root/name).write_text(json.dumps(value))
            state, _ = clock.observe(None, artifact, now - 7200)
            clock.save_state(root/'state', {'xai.grok':state})
            args = ['--current',str(root/'previous'),'--floor',str(root/'floor'),'--config',str(root/'config'),'--pins',str(root/'pins'),'--deny-file',str(root/'deny'),'--observations',str(root/'state'),'--out',str(root/'candidate'),'--out-dir',str(root/'out')]
            observe = ['--current',str(root/'previous'),'--floor',str(root/'floor'),'--config',str(root/'config'),'--pins',str(root/'pins'),'--state',str(root/'state')]
            check = ['--previous',str(root/'previous'),'--candidate',str(root/'candidate'),'--floor',str(root/'floor'),'--config',str(root/'config'),'--pins',str(root/'pins'),'--deny-file',str(root/'deny'),'--observations',str(root/'state')]
            with patch.object(pipeline, 'fetch_observed_bytes', return_value=data), patch.object(pipeline, 'linux_probe_and_smoke', return_value=None):
                self.assertEqual(pipeline.ci_observe_cmd(observe, now=now - 7200), 0)
                self.assertEqual(pipeline.ci_candidate_cmd(args, now=now - 7200), 0)
                self.assertEqual(json.loads((root/'candidate').read_text())['clis'], [])
                state, _ = clock.observe(state, artifact, now)
                clock.save_state(root/'state', clock.load_state(root/'state') | {'xai.grok':state})
                self.assertEqual(pipeline.ci_observe_cmd(observe, now=now), 0)
                self.assertEqual(pipeline.ci_candidate_cmd(args, now=now), 0)
                rows = json.loads((root/'candidate').read_text())['clis']
                self.assertEqual(rows[0]['versions'][0]['platforms'][0]['download'], {'url':url,'size':len(data)})
                self.assertEqual(pipeline.ci_recheck_cmd(check), 0)
            with patch.object(pipeline, 'fetch_observed_bytes', return_value=b'changed'):
                self.assertNotEqual(pipeline.ci_recheck_cmd(check), 0)
