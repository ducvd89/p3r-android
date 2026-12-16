"""Persona 3 Reload's enemy table tool (dm/games/040091C0232EE000/enemy_table.py) on made-up packages: no game data. Each package is built here in the layout the tool
reads (a 4.27 IoStore package summary, its name map, then tagged properties: Data, an array of structs), and the tool must read back the rows, the names (FText) and
the affinity letters, and write the table's rows."""
import importlib.util
import os
import struct
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location('enemy_table', REPO / 'dm/games/040091C0232EE000/enemy_table.py')
et = importlib.util.module_from_spec(spec); spec.loader.exec_module(et)


class Pkg:
    """A cooked package of one Data array of structs, each struct's fields (name, property type, value) in order"""
    def __init__(self):
        self.names = ['None']
    def n(self, s):
        if s not in self.names: self.names.append(s)
        return struct.pack('<II', self.names.index(s), 0)
    @staticmethod
    def fstr(s):
        b = s.encode() + b'\0'; return struct.pack('<i', len(b)) + b
    def value(self, typ, v):
        if typ == 'IntProperty': return struct.pack('<i', v)
        if typ == 'UInt16Property': return struct.pack('<H', v)
        if typ == 'TextProperty': return struct.pack('<Ib', 0, -1) + struct.pack('<I', 1) + self.fstr(v)   # history -1: a culture invariant string
        raise ValueError(typ)
    def props(self, fields):
        out = b''
        for name, typ, v in fields:
            body = self.value(typ, v)
            base, index = (name.split('[')[0], int(name.split('[')[1][:-1])) if '[' in name else (name, 0)
            out += self.n(base) + self.n(typ) + struct.pack('<ii', len(body), index) + b'\0' + body
        return out + self.n('None')
    def build(self, rows):
        elems = b''.join(self.props(r) for r in rows)
        inner = self.n('Data') + self.n('StructProperty') + struct.pack('<ii', len(elems), 0) + self.n('Rec') + bytes(16) + b'\0'
        arr = struct.pack('<i', len(rows)) + inner + elems
        data = self.n('Data') + self.n('ArrayProperty') + struct.pack('<ii', len(arr), 0) + self.n('StructProperty') + b'\0' + arr + self.n('None')
        nm = b''.join(struct.pack('>H', len(s)) + s.encode('latin1') for s in self.names)
        start = 16 + 48; data_at = start + len(nm)
        summary = struct.pack('<12I', 0, 0, start, len(nm), 0, 0, 0, 0, 0, data_at, 0, 0)
        return bytes(16) + summary + nm + data


class EnemyTableTool(unittest.TestCase):
    def test_letters(self):
        self.assertEqual([et.letter(v) for v in (0x14, 0x0800, 0x8800, 0x1005, 0x2000, 0x0100, 0x0200, 0x0400, 0x3000, 0x0028)],
                         ['-', 'W', 'W', 'R', 'N', 'N', 'P', 'D', 'N', '-'])

    def test_rows_names_and_table(self):
        enemy = Pkg().build([[('level', 'IntProperty', 1), ('maxhp', 'IntProperty', 10)],
                             [('level', 'IntProperty', 7), ('maxhp', 'IntProperty', 123)],
                             [('level', 'IntProperty', 9), ('maxhp', 'IntProperty', 50)]])
        aff_rows = [[('attr', 'UInt16Property', 0x14)]]
        aff_rows.append([('attr' if k == 0 else f'attr[{k}]', 'UInt16Property', v) for k, v in
                         enumerate([0x14, 0x14, 0x14, 0x0400, 0x0800, 0x14, 0x1000, 0x14, 0x2000, 0x0200])])
        aff_rows.append([('attr', 'UInt16Property', 0x14)])
        aff = Pkg().build(aff_rows)
        names = Pkg().build([[('Name', 'TextProperty', '')], [('Name', 'TextProperty', 'Test Shade')], [('Name', 'TextProperty', 'Other')]])
        rs = et.table(et.rows(enemy), et.rows(aff), et.rows(names))
        self.assertEqual(rs, [(1, 7, 123, 'Test Shade', '---DW-R-NP'), (2, 9, 50, 'Other', '----------')])   # the unnamed row 0 is left out
        with tempfile.TemporaryDirectory() as d:
            out = os.path.join(d, 'enemies.tsv'); et.write(out, 'en', rs)
            with open(out, encoding='utf-8') as f: got = f.read()
            self.assertEqual(got, '# enemies v1 en\n' + ''.join(f'# signal {b} {n} {w}\n' for b, n, w in et.SIGNALS) + '1\t7\t123\tTest Shade\t---DW-R-NP\n2\t9\t50\tOther\t----------\n')

    def test_main_game_tables(self):
        # the main game's tables (Content/xrd777), not the second set under Content/Astrea
        self.assertTrue(all('xrd777/' in v.lower() for v in et.TABLES.values()))


if __name__ == '__main__':
    unittest.main()
