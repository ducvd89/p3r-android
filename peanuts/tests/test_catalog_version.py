"""The game catalog the app carries (About's "New in <version>" filter reads its app_version) must name the version in
peanuts/VERSION. 0.1.10 shipped with "0.1.9" there because the catalog was not written again after the version bump."""
import json
import os
import unittest

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))


class CatalogVersion(unittest.TestCase):
    def test_catalogs_name_the_app_version(self):
        with open(os.path.join(ROOT, 'peanuts', 'VERSION')) as f:
            ver = f.read().strip()
        for rel in ('peanuts/games.json', 'android/app/src/peanuts/res/raw/peanuts_games.json'):
            with open(os.path.join(ROOT, rel), encoding='utf-8') as f:
                self.assertEqual(json.load(f)['app_version'], ver, f'{rel}: run peanuts/scripts/games_catalog.py after changing peanuts/VERSION')


if __name__ == '__main__':
    unittest.main()
