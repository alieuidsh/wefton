import importlib.util
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location('pipeline', ROOT / 'pipeline.py')
pipeline = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pipeline)

def observe_and_decide(previous, floor, status, sightings, now):
    pipeline.observe_vanished(previous, floor, sightings, now, status=status)
    return pipeline.vanished_entries(previous, floor, sightings, now)


def first_sight(previous, floor, now):
    state = {}
    observe_and_decide(previous, floor, lambda _: 404, state, now)
    return state


class AutoDenyTest(unittest.TestCase):
    def test_only_twice_confirmed_gone_denies(self):
        version = '2.0.25'
        url = f'https://x.ai/cli/unified/agent-host-{version}-linux-x86_64'
        previous = {'clis':[{'runtime_id':'xai.grok','versions':[{'version':version, 'platforms':[{'os':'linux','arch':'x86_64','download':{'url':url,'size':7},'executable':{'sha256':'a'*64}}]}]}]}
        floor = {'clis':[]}
        now = 1_700_000_000
        seen = {}
        # The first all-gone look only records the sighting.
        self.assertEqual(observe_and_decide(previous, floor, lambda _:404, seen, now), [])
        self.assertEqual(seen, first_sight(previous, floor, now))
        # A second look too soon changes nothing, whatever it answers.
        self.assertEqual(observe_and_decide(previous, floor, lambda _:404, seen, now + 3600), [])
        # Twelve hours later the same answers deny; 410 counts as gone too.
        self.assertEqual(observe_and_decide(previous, floor, lambda _:410, seen, now + 12 * 3600),
                         [{'runtime_id':'xai.grok','version':version}])
        # A live answer clears the sighting instead of denying.
        cleared = first_sight(previous, floor, now)
        self.assertEqual(observe_and_decide(previous, floor, lambda _:200, cleared, now + 13 * 3600), [])
        self.assertEqual(cleared, {})
        # An error means not known: no deny, nothing recorded, nothing cleared.
        kept = first_sight(previous, floor, now)
        def offline(_):
            raise OSError('offline')
        self.assertEqual(observe_and_decide(previous, floor, offline, kept, now + 13 * 3600), [])
        self.assertEqual(kept, first_sight(previous, floor, now))
        fresh = {}
        self.assertEqual(observe_and_decide(previous, floor, offline, fresh, now), [])
        self.assertEqual(fresh, {})
        self.assertEqual(observe_and_decide(previous, floor, lambda _:503, {}, now), [])
        previous['clis'][0]['versions'][0]['platforms'][0]['download']['url'] = 'https://evil.invalid/a'
        self.assertEqual(observe_and_decide(previous, floor, lambda _: self.fail('unapproved URL fetched'), {}, now), [])

    def test_candidate_and_recheck_independently_confirm_vanishing(self):
        import json, tempfile
        from unittest.mock import patch
        entry = {'runtime_id':'xai.grok','version':'2.0.25'}
        previous = {'schema':1, 'sequence':1, 'issued_at':'2026-01-01T00:00:00Z', 'expires_at':'2099-01-01T00:00:00Z', 'clis':[], 'deny':[]}
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name, value in {'previous':previous, 'floor':{'schema':1,'clis':[]}, 'config':{'clis':[]}, 'pins':{'pins':{}}, 'deny':{'deny':[]}}.items():
                (root/name).write_text(json.dumps(value))
            candidate_args = ['--current',str(root/'previous'),'--floor',str(root/'floor'),'--config',str(root/'config'),'--pins',str(root/'pins'),'--deny-file',str(root/'deny'),'--out',str(root/'candidate'),'--out-dir',str(root/'out')]
            check_args = ['--previous',str(root/'previous'),'--candidate',str(root/'candidate'),'--floor',str(root/'floor'),'--config',str(root/'config'),'--pins',str(root/'pins'),'--deny-file',str(root/'deny')]
            with patch.object(pipeline, 'vanished_entries', return_value=[entry]):
                self.assertEqual(pipeline.ci_candidate_cmd(candidate_args), 0)
            self.assertEqual(json.loads((root/'candidate').read_text())['deny'], [entry])
            with patch.object(pipeline, 'vanished_entries', return_value=[]):
                self.assertNotEqual(pipeline.ci_recheck_cmd(check_args), 0)
            with patch.object(pipeline, 'vanished_entries', return_value=[entry]):
                self.assertEqual(pipeline.ci_recheck_cmd(check_args), 0)

    def test_signed_npm_version_disappearance_is_checked_at_fixed_registry(self):
        row = {'os':'linux','arch':'x86_64','npm_package':'@github/copilot-linux-x64',
               'npm_platform_version':'1.0.105-linux-x64','executable':{'sha256':'b'*64}}
        previous = {'clis':[{'runtime_id':'github.copilot','npm_package':'@github/copilot',
                             'versions':[{'version':'1.0.105','platforms':[row]}]}]}
        seen = []
        def status(url):
            seen.append(url)
            return 404
        old = first_sight(previous, {'clis':[]}, 1_700_000_000)
        self.assertEqual(observe_and_decide(previous, {'clis':[]}, status, old, 1_700_000_000 + 12 * 3600),
                         [{'runtime_id':'github.copilot','version':'1.0.105'}])
        self.assertEqual(seen, ['https://registry.npmjs.org/@github/copilot-linux-x64/1.0.105'])
        # Without a twelve-hour-old sighting the same answers only record.
        fresh = {}
        self.assertEqual(observe_and_decide(previous, {'clis':[]}, status, fresh, 1_700_000_000), [])
        self.assertEqual(fresh, first_sight(previous, {'clis':[]}, 1_700_000_000))

    def test_vanish_table_two_platforms_two_looks(self):
        # Two platforms; each look answers 200 (alive), 404 (gone), or
        # error (unknown). Deny only when EVERY row of BOTH looks answers
        # gone with the looks twelve hours apart.
        linux = {'os':'linux','arch':'x86_64',
                 'npm_platform_version':'0.200.0-linux-x64','executable':{'sha256':'b'*64}}
        windows = {'os':'windows','arch':'x86_64',
                   'npm_platform_version':'0.200.0-win32-x64','executable':{'sha256':'c'*64}}
        previous = {'clis':[{'runtime_id':'openai.codex','npm_package':'@openai/codex',
                             'versions':[{'version':'0.200.0','platforms':[linux, windows]}]}]}
        urls = ['https://registry.npmjs.org/@openai/codex/0.200.0-linux-x64',
                'https://registry.npmjs.org/@openai/codex/0.200.0-win32-x64']
        now = 1_700_000_000
        entry = [{'runtime_id':'openai.codex','version':'0.200.0'}]
        def look(outcome, obs, at):
            def status(url):
                if outcome == 'error':
                    raise OSError('offline')
                return outcome
            return observe_and_decide(previous, {'clis':[]}, status, obs, at), obs
        # Every row gone in both looks, twelve hours apart: denied.
        obs = {}
        self.assertEqual(look(404, obs, now), ([], first_sight(previous, {'clis':[]}, now)))
        self.assertEqual(look(404, obs, now + 12 * 3600), (entry, obs))
        # 410 counts as gone on every row too.
        obs = {}
        self.assertEqual(look(410, obs, now), ([], first_sight(previous, {'clis':[]}, now)))
        self.assertEqual(look(404, obs, now + 12 * 3600), (entry, obs))
        # One alive row in either look: no deny, and the sighting clears.
        obs = first_sight(previous, {'clis':[]}, now)
        self.assertEqual(look(200, obs, now + 11 * 3600), ([], {}))
        self.assertEqual(look(404, obs, now + 12 * 3600), ([], first_sight(previous, {'clis':[]}, now + 12 * 3600)))
        obs = first_sight(previous, {'clis':[]}, now)
        self.assertEqual(look(404, obs, now + 11 * 3600), ([], first_sight(previous, {'clis':[]}, now)))
        self.assertEqual(look(200, obs, now + 12 * 3600), ([], {}))
        obs = first_sight(previous, {'clis':[]}, now)
        self.assertEqual(look(200, obs, now + 11 * 3600), ([], {}))
        self.assertEqual(look(200, obs, now + 12 * 3600), ([], {}))
        # An error in either look: not known, no deny; the sighting stands.
        for first, second in [('error', 404), (404, 'error'), ('error', 'error')]:
            obs = {}
            denied_first, obs = look(first, obs, now)
            self.assertEqual(denied_first, [])
            denied_second, obs = look(second, obs, now + 12 * 3600)
            self.assertEqual(denied_second, [])
            if first == 404 or second == 404:
                self.assertEqual(obs, first_sight(previous, {'clis':[]}, now if first == 404 else now + 12 * 3600))
            else:
                self.assertEqual(obs, {})

    def test_one_vanished_platform_keeps_the_version(self):
        linux = {'os':'linux','arch':'x86_64',
                 'npm_platform_version':'0.200.0-linux-x64','executable':{'sha256':'b'*64}}
        windows = {'os':'windows','arch':'x86_64',
                   'npm_platform_version':'0.200.0-win32-x64','executable':{'sha256':'c'*64}}
        previous = {'clis':[{'runtime_id':'openai.codex','npm_package':'@openai/codex',
                             'versions':[{'version':'0.200.0','platforms':[linux, windows]}]}]}
        by_url = {'https://registry.npmjs.org/@openai/codex/0.200.0-linux-x64': 200,
                  'https://registry.npmjs.org/@openai/codex/0.200.0-win32-x64': 404}
        seen = []
        def status(url):
            seen.append(url)
            return by_url[url]
        self.assertEqual(observe_and_decide(previous, {'clis':[]}, status, {}, 1_700_000_000), [])
        self.assertEqual(sorted(seen), sorted(by_url))
        self.assertFalse(pipeline.deny_blocks([], 'openai.codex', '0.200.0', 'b'*64))

    def test_codex_registry_url_and_wrong_package_refusal(self):
        cli = {'runtime_id':'openai.codex', 'npm_package':'@openai/codex'}
        row = {'os':'windows','arch':'x86_64','npm_platform_version':'0.200.0-win32-x64'}
        self.assertEqual(pipeline._registry_version_url(cli, '0.200.0', row),
                         'https://registry.npmjs.org/@openai/codex/0.200.0-win32-x64')
        cli['npm_package'] = '@attacker/pkg'
        self.assertIsNone(pipeline._registry_version_url(cli, '0.200.0', row))

    def test_floor_deny_is_allowed_and_preserves_row(self):
        version = '2.0.25'
        url = f'https://x.ai/cli/unified/agent-host-{version}-linux-x86_64'
        p = {'os':'linux','arch':'x86_64','download':{'url':url,'size':7},'executable':{'sha256':'a'*64}}
        floor = {'clis':[{'runtime_id':'xai.grok','versions':[{'version':version,'platforms':[p]}]}]}
        pipeline.validate_deny([{'runtime_id':'xai.grok','version':version}], floor)
        for selector in ('xai.grok', f'xai.grok@{version}'):
            with self.subTest(selector=selector):
                denied = 'b' * 64
                entries = [pipeline.parse_deny(selector + '#' + denied)]
                pipeline.validate_deny(entries, floor)
                self.assertFalse(pipeline.deny_blocks(entries, 'xai.grok', version,
                                                      p['executable']['sha256']))
                self.assertTrue(pipeline.deny_blocks(entries, 'xai.grok', version, denied))
        old = first_sight(floor, floor, 1_700_000_000)
        self.assertEqual(observe_and_decide(floor, floor, lambda _:404, old, 1_700_000_000 + 12 * 3600),
                         [{'runtime_id':'xai.grok','version':version}])
        self.assertEqual(floor['clis'][0]['versions'][0]['platforms'][0], p)

    def test_legacy_signed_muse_row_uses_fixed_manifest_coordinates(self):
        version = '1.4.28-R10562.1'
        manifest = f'https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version={version}&file=manifest.json'
        row = {'os':'linux','arch':'x86_64','manifest_url':manifest,'executable':{'sha256':'a'*64}}
        prior = {'clis':[{'runtime_id':'meta.muse','versions':[{'version':version,'platforms':[row]}]}]}
        urls = []
        old = first_sight(prior, {'clis':[]}, 1_700_000_000)
        self.assertEqual(observe_and_decide(prior, {'clis':[]}, lambda url: urls.append(url) or 404,
                                                   old, 1_700_000_000 + 12 * 3600),
                         [{'runtime_id':'meta.muse','version':version}])
        self.assertEqual(urls, [f'https://lookaside.facebook.com/lookaside/muse/download/?channel=muse&version={version}&file=muse-x86-linux'])

    def test_legacy_agy_url_requires_matching_reviewed_archive_integrity(self):
        version = '1.5.30'
        url = f'https://storage.googleapis.com/antigravity-public/antigravity-cli/{version}-123/linux-x64/cli_linux_x64.tar.gz'
        row = {'os':'linux','arch':'x86_64','archive_sri':'sha512-proof'}
        reviewed = [{'runtime_id':'google.agy','version':version,'artifacts':[{'os':'linux','arch':'x86_64','url':url,'sri':'sha512-proof'}]}]
        self.assertEqual(pipeline._legacy_agy_download_url(version, row, reviewed), url)
        row['archive_sri'] = 'sha512-other'
        self.assertIsNone(pipeline._legacy_agy_download_url(version, row, reviewed))
