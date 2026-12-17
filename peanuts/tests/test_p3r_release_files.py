"""P3R: the files a release carries are well formed.
- dm/games/040091C0232EE000/shader_seen.tsv (the Prepare list, work/seen_update.py): one sorted row per key, 16 hex digits and a stage kind, no key twice, and
  the header's count is the number of rows; every key is in the profile's shader_map.tsv.
- .github/README.md (the repository page): at most the two newest "New in <version>" lines (the owner's rule, 2026-12-17), newest first."""
import re
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
GAME = REPO / 'dm' / 'games' / '040091C0232EE000'
KINDS = {'vertex', 'pixel', 'compute', 'geometry', 'hull', 'domain', 'mesh', 'task'}


def version(v):
    return tuple(int(x) for x in v.split('.'))


class PrepareList(unittest.TestCase):
    def setUp(self):
        lines = (GAME / 'shader_seen.tsv').read_text(encoding='utf-8').splitlines()
        self.head = [l for l in lines if l.startswith('#')]
        self.rows = [l.split('\t') for l in lines if l and not l.startswith('#')]

    def test_rows(self):
        keys = [r[0] for r in self.rows]
        for r in self.rows:
            self.assertEqual(len(r), 2, r)
            self.assertRegex(r[0], r'^[0-9a-f]{16}$')
            self.assertIn(r[1], KINDS, r)
        self.assertEqual(len(keys), len(set(keys)), 'a key twice')
        self.assertEqual(keys, sorted(keys), 'not sorted')

    def test_header_count(self):
        m = re.search(r'of (\d+) keys', ' '.join(self.head))
        self.assertIsNotNone(m, 'the header names no key count')
        self.assertEqual(int(m[1]), len(self.rows))

    def test_keys_in_the_shader_map(self):
        lines = [l.split('\t') for l in (GAME / 'shader_map.tsv').read_text(encoding='utf-8').splitlines() if l and not l.startswith('#')]
        col = lines[0].index('dm_ctl_sha16')   # the header row
        known = {r[col].lower() for r in lines[1:] if len(r) > col}
        missing = [r[0] for r in self.rows if r[0] not in known]
        self.assertEqual(missing, [], 'Prepare list keys missing from shader_map.tsv')


class RepositoryPage(unittest.TestCase):
    def test_two_newest_versions_only(self):
        text = (REPO / '.github' / 'README.md').read_text(encoding='utf-8')
        found = re.findall(r'\*\*New in (\d+\.\d+\.\d+)\*\*', text)
        self.assertTrue(found, 'no "New in" line')
        self.assertLessEqual(len(found), 2, f'more than two "New in" lines: {found}')
        self.assertEqual(found, sorted(found, key=version, reverse=True), 'not newest first')


if __name__ == '__main__':
    unittest.main()
