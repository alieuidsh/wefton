"""Keep the vendor overview pointed at the complete patch inventory."""
from pathlib import Path
import unittest

VENDOR = Path(__file__).resolve().parents[3] / 'vendor'


class VendorReadme(unittest.TestCase):
    def test_patch_inventory_has_one_authoritative_list(self):
        readme = (VENDOR / 'README.md').read_text()
        inventory = (VENDOR / 'PATCHES.md').read_text()
        self.assertIn('complete patch inventory', readme)
        self.assertIn('PATCHES.md', readme)
        self.assertNotIn('the manifest hunk, the dependency pins', readme)
        for patch in sorted((VENDOR / 'patches').glob('*.patch')):
            self.assertIn(f'`{patch.name}`', inventory)


if __name__ == '__main__':
    unittest.main()
