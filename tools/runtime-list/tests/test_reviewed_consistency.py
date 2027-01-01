"""Cross-check the shipped runtime release and executable identity inventories."""
import json
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[3]
SHIPPED = {'openai.codex', 'meta.muse', 'github.copilot', 'google.agy', 'xai.grok', 'pi.pi'}

class ReviewedConsistency(unittest.TestCase):
    def test_readmes_name_grok_major_line(self):
        for name in ("README.md", "README.zh-TW.md"):
            self.assertIn("Grok Build 2.x", (ROOT / name).read_text())

    def test_versions_and_presence(self):
        releases = json.loads((ROOT / 'crates/artifacts/data/reviewed_releases.json').read_text())
        identities = json.loads((ROOT / 'crates/transports/data/reviewed_runtimes.json').read_text())
        versions = {r['runtime_id']: r['version'] for r in releases}
        self.assertEqual(len(versions), len(releases), 'duplicate release runtime')
        floor = json.loads((ROOT / 'crates/contracts/assets/runtime-list-floor.json').read_text())
        # Codex is inserted by production_table from the signed floor.
        for cli in floor['clis']:
            if cli['runtime_id'] == 'openai.codex':
                identities.extend({'runtime_id': cli['runtime_id'], 'runtime_version': row['version']}
                                  for row in cli['versions'])
        ids = {r['runtime_id'] for r in identities}
        errors = []
        for runtime in sorted(SHIPPED):
            if runtime not in versions: errors.append(f'{runtime}: missing release')
            if runtime not in ids: errors.append(f'{runtime}: missing identity')
        import sys
        sys.path.insert(0, str(ROOT / 'tools/runtime-list'))
        import pipeline
        codex_floor = [row['version'] for cli in floor['clis']
                       if cli['runtime_id'] == 'openai.codex' for row in cli['versions']]
        if versions.get('openai.codex') not in codex_floor:
            errors.append(f"openai.codex: release {versions.get('openai.codex')} not in the floor")
        for r in identities:
            if r['runtime_id'] not in SHIPPED: errors.append(f"{r['runtime_id']}: unexpected identity")
            elif r['runtime_id'] in versions and 'runtime_version' in r and r['runtime_version'] != versions[r['runtime_id']]:
                if r['runtime_id'] == 'openai.codex' and pipeline.semver(r['runtime_version']) < pipeline.semver(versions[r['runtime_id']]):
                    continue  # the floor keeps older admitted rows; the release is the newest
                errors.append(f"{r['runtime_id']}: release {versions[r['runtime_id']]} != identity {r['runtime_version']}")
        for runtime in versions.keys() - SHIPPED: errors.append(f'{runtime}: unexpected release')
        self.assertEqual(errors, [])

    def test_all_first_release_runtimes_are_followed(self):
        config = json.loads((ROOT / 'tools/runtime-list/clis.json').read_text())
        ids = [row['runtime_id'] for row in config['clis']]
        self.assertEqual(len(ids), len(set(ids)), 'duplicate follower runtime')
        self.assertEqual(set(ids), SHIPPED)

    def test_each_first_release_runtime_has_a_discovery_and_proof_route(self):
        import sys
        sys.path.insert(0, str(ROOT / 'tools/runtime-list'))
        import pipeline
        config = json.loads((ROOT / 'tools/runtime-list/clis.json').read_text())
        routes = {}
        for row in config['clis']:
            rid = row['runtime_id']
            kind = row.get('vendor_evidence_kind')
            self.assertTrue(row.get('min_version'), f'{rid}: no min_version')
            self.assertTrue(
                any(p.get('os') == 'linux' and p.get('arch') == 'x86_64'
                    for p in row.get('platforms', [])),
                f'{rid}: no linux/x86_64 platform')
            if kind == 'npm-registry-signature' and row.get('npm_package') and row.get('npm_key'):
                routes[rid] = 'npm-signature-at-once'
            elif (rid == 'meta.muse' and kind == 'meta-manifest-sha256'
                    and row.get('latest_url') == pipeline.MUSE_STABLE_POINTER):
                routes[rid] = 'pointer-two-looks'
            elif (rid == 'google.agy' and kind == 'https-archive-sha512'
                    and row.get('latest_url') and row.get('archive_member')):
                routes[rid] = 'pointer-two-looks'
            elif (rid == 'xai.grok' and kind == 'https-binary-sha512'
                    and pipeline.semver(row['binary_version']) >= pipeline.semver(row['min_version'])):
                import grok_discovery
                reviewed = json.loads((ROOT / 'crates/artifacts/data/reviewed_releases.json').read_text())
                self.assertEqual([r['version'] for r in reviewed if r['runtime_id'] == rid],
                                 [row['binary_version']])
                self.assertEqual(row.get('binary_url'),
                                 grok_discovery.artifact_url(row['binary_version']))
                self.assertTrue(row.get('binary_sri'), f'{rid}: no binary_sri')
                routes[rid] = 'pinned-binary-with-fixed-url'
            elif rid == 'pi.pi' and kind == 'https-archive-sha512':
                import pi_discovery
                self.assertTrue(pi_discovery.VERSION.fullmatch(row['min_version']))
                routes[rid] = 'fixed-url-two-looks'
            else:
                self.fail(f'{rid}: no discovery and proof route')
        self.assertEqual(set(routes), SHIPPED)
        self.assertEqual(routes['openai.codex'], 'npm-signature-at-once')
        self.assertEqual(routes['github.copilot'], 'npm-signature-at-once')
        self.assertEqual(routes['meta.muse'], 'pointer-two-looks')
        self.assertEqual(routes['google.agy'], 'pointer-two-looks')
        self.assertEqual(routes['xai.grok'], 'pinned-binary-with-fixed-url')
        self.assertEqual(routes['pi.pi'], 'fixed-url-two-looks')
