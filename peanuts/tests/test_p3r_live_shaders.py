"""P3R: the live shader builder (dm/peanuts/live_shaders.py) counts only the libraries the game reads. Made-up packs with made-up libraries (a header and
entries, no shaders): the main library is shaders/v-<DMSH_VK_CHAIN> of dm/gfx/nvn/dmsh_chain_vk.h, else the newest v-* (vka_shader.c lib_load's fallback);
a live library counts when the game takes it (its version or its ABI, vka_shader.c lib_add_locked); a key only an older version's library or a refused live
library holds is built again (main's "<n> new of <m> captured" line, before it needs the game's main program)."""
import contextlib
import io
import os
import sys
import tempfile
import time
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(REPO / 'dm' / 'peanuts'))
sys.path.insert(0, str(REPO / 'dm' / 'gfx' / 'tools'))
import live_shaders as ls          # noqa: E402
import vk_android_delta as delta   # noqa: E402

VERSION, ABI = ls.host_version()


def lib(path, version, abi, keys=()):
    """A library header with these keys as its entries (nothing else in them)"""
    keys = sorted(int(k, 16) for k in keys)
    eo = delta.HEAD.size
    head = delta.HEAD.pack(delta.VK['LIB_MAGIC'], delta.VK['LIB_VERSION'], b'chain', version.encode(), b'040091C0232EE000', b'', len(keys), eo, 0, eo, 0, eo,
                           eo + len(keys) * delta.ENTRY.size, 0, 0, 0, abi.encode().ljust(12, b'\0')[:12])
    body = b''.join(delta.ENTRY.pack(k, *[0] * (len(delta.ENTRY.unpack(bytes(delta.ENTRY.size))) - 1)) for k in keys)
    os.makedirs(os.path.dirname(path), exist_ok=True)
    with open(path, 'wb') as f: f.write(head + body)
    return path


class Selection(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(); self.pack = self.tmp.name

    def tearDown(self):
        self.tmp.cleanup()

    def main_lib(self, v, abi, keys=(), newer=False):
        p = lib(os.path.join(self.pack, 'shaders', 'v-' + v, 'dmsh_vk.lib'), v, abi, keys)
        if newer: os.utime(p, (time.time() + 100, time.time() + 100))
        return p

    def test_host_version_read(self):
        self.assertRegex(VERSION or '', r'^[0-9a-f]{12}$')
        self.assertRegex(ABI or '', r'^[0-9a-f]{12}$')

    def test_the_host_version_over_a_newer_old_one(self):
        own = self.main_lib(VERSION, ABI)
        self.main_lib('0123456789ab', ABI, newer=True)
        self.assertEqual(ls.game_libraries(self.pack, VERSION), [own])

    def test_newest_when_the_host_version_is_missing(self):
        self.main_lib('0123456789ab', ABI)
        newer = self.main_lib('ba9876543210', ABI, newer=True)
        self.assertEqual(ls.game_libraries(self.pack, VERSION), [newer])
        self.assertEqual(ls.game_libraries(os.path.join(self.pack, 'none'), VERSION), [])

    def test_live_library_taken_by_version_or_abi(self):
        live = os.path.join(self.pack, 'shaders', 'live')
        self.assertTrue(ls.taken(lib(os.path.join(live, 'a.lib'), VERSION, '000000000000'), VERSION, ABI))
        self.assertTrue(ls.taken(lib(os.path.join(live, 'b.lib'), '0123456789ab', ABI), VERSION, ABI))
        self.assertFalse(ls.taken(lib(os.path.join(live, 'c.lib'), '0123456789ab', '000000000000'), VERSION, ABI))
        self.assertTrue(ls.taken(os.path.join(live, 'c.lib'), None, None))   # the host's version not known: as before

    def test_keys_only_in_unread_libraries_are_built(self):
        a, b, c, d = '00000000000000aa', '00000000000000bb', '00000000000000cc', '00000000000000dd'
        self.main_lib(VERSION, ABI, [a])
        self.main_lib('0123456789ab', '000000000000', [b], newer=True)   # an older version's library: not read
        lib(os.path.join(self.pack, 'shaders', 'live', 'lib-1.lib'), '0123456789ab', '000000000000', [c])   # refused by the game
        lib(os.path.join(self.pack, 'shaders', 'live', 'lib-2.lib'), VERSION, ABI, [d])                     # taken
        caps = os.path.join(self.pack, 'caps'); os.makedirs(caps)
        for k in (a, b, c, d):
            for ext in ('.ctl', '.code'): open(os.path.join(caps, k + ext), 'wb').close()
        out, err = io.StringIO(), io.StringIO()
        os.environ['DM_GAME'] = '040091C0232EE000'
        with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err), self.assertRaises(SystemExit):   # stops at the missing main program
            sys.argv = ['live_shaders.py', self.pack, caps, os.path.join(self.pack, 'work')]; ls.main()
        self.assertIn('2 new of 4 captured', out.getvalue())
        self.assertIn('lib-1.lib is not for this version', err.getvalue())


if __name__ == '__main__':
    unittest.main()
