#!/usr/bin/env python3
# PEANUTS: Persona 3 Reload's enemy table for the battle panel (dev.peanuts.guide.BattlePanel), made on the phone from the player's own game file: nothing of the
# game is in the APK or the repository. Reads three of the game's data assets from its IoStore containers (Zlib blocks, the containers' AES key from main, uepak.Keys):
#   xrd777/Battle/Tables/DatEnemyDataAsset          Data[id] {level, maxhp, ...}
#   xrd777/Battle/Tables/DatEnemyAffinityDataAsset  Data[id] {attr[0..18]: u16}: low byte the damage rate in 20ths, high byte one flag (below)
#   L10N/<lang>/Xrd777/Blueprints/common/Names/DatEnemyNameDataAsset  Data[id] {Name: FText}  (the base asset's names are Japanese)
# The assets are cooked with tagged properties (FPropertyTag), so no class layout is needed. Affinity flags, checked against the game's own shadows (2026-12-16):
#   0x0800 weak (0x8800 on Light/Dark: weak too), 0x1000 resist, 0x2000 and 0x0100 null, 0x0200 repel, 0x0400 drain; none of them: neutral.
# Element order of attr[0..9]: Slash, Strike, Pierce, Fire, Ice, Elec, Wind, Almighty, Light, Dark (attr[10..18] are ailments: not shown).
# Usage: enemy_table.py <pack dir> <game file> [<language>]   (environment: DM_NUP_FD for a picked .nup, as live_shaders.py)
# Writes <pack dir>/enemies.tsv (a temporary name, then a rename): "# enemies v1 <language>", then one row per named enemy:
#   id \t level \t max HP \t name \t ten letters (- neutral, W weak, R resist, N null, P repel, D drain)
# and, after the first line, "# signal <main build> <name> main+0x<offset>" for the host's fight signals (peanuts.c btl_load; SIGNALS below)
# Exit 0 ("enemy table: <n> enemies → <file>"), else the reason.
import os, sys, struct, zlib

HERE = os.path.dirname(os.path.abspath(__file__)); REPO = os.path.dirname(os.path.dirname(os.path.dirname(HERE)))   # dm/games/<id>/ → the repository
for p in ('dm/gfx/tools', 'dm/tools', 'dm/peanuts'): sys.path.insert(0, os.path.join(REPO, p))

ELEMENTS = ('Slash', 'Strike', 'Pierce', 'Fire', 'Ice', 'Elec', 'Wind', 'Almighty', 'Light', 'Dark')
TABLES = {'enemy': 'xrd777/Battle/Tables/DatEnemyDataAsset.uasset', 'affinity': 'xrd777/Battle/Tables/DatEnemyAffinityDataAsset.uasset',
          'names': 'L10N/{lang}/xrd777/Blueprints/common/Names/DatEnemyNameDataAsset.uasset'}
# (the main game's tables, Content/xrd777/...; Content/Astrea/... holds a second set with other levels and HP, matched against the game on 2026-12-16: a level 16,
#  214 HP shadow is the xrd777 row. Paths are compared without case: the L10N folders spell it Xrd777)
# The fight's signals in main's data, for build d6c415c3d1ff7149 only (the host takes a row only when main's build ID starts with it). Found with the host's
# DM_PN_BTL_TRACE (AYN Thor, 2026-12-16; README.md, "Battle guide", Transition): over three fights, the first word to change after the strike was
#   seq   u32, +1 when the encounter's transition starts (0.5 to 0.9 s after the attack press, 2.1 to 3.0 s before the units are in the heap), +1 again when the
#         battle proper starts (0.4 to 2.1 s after the units), unchanged when the fight ends; the state pointer beside it (main+0x85ef778) changed with it each time
#   core  u64, a pointer set 0.6 s into the transition and cleared 0.1 to 0.3 s after the fight's end: non-zero exactly while a fight is on
SIGNALS = (('d6c415c3d1ff7149', 'seq', 'main+0x855c1b4'), ('d6c415c3d1ff7149', 'core', 'main+0x794d8e0'))
LANGS = ('en', 'de', 'es', 'fr', 'it', 'pl', 'pt', 'ru', 'tr', 'ko')


def letter(v):
    """One affinity word as a letter: the drain, repel and null flags first, then weak and resist; no flag is neutral (the rate alone)"""
    f = v >> 8
    if f & 0x04: return 'D'
    if f & 0x02: return 'P'
    if f & 0x21: return 'N'
    if f & 0x08: return 'W'
    if f & 0x10: return 'R'
    return '-'


# ---- a cooked package's tagged properties (Unreal Engine 4.27 IoStore: FPackageSummary, then the name map, then the export data) ----
class Reader:
    def __init__(self, d, names, at): self.d, self.names, self.p = d, names, at
    def take(self, f):
        v = struct.unpack_from(f, self.d, self.p); self.p += struct.calcsize(f); return v if len(v) > 1 else v[0]
    def name(self):
        i, n = self.take('<II')
        if i >= len(self.names): raise ValueError(f'name index {i} past the name map ({len(self.names)})')
        return self.names[i] + (f'_{n - 1}' if n else '')
    def fstr(self):
        n = self.take('<i')
        if n < 0: s = self.d[self.p:self.p - 2 * n].decode('utf-16le'); self.p += -2 * n
        else: s = self.d[self.p:self.p + n].decode('utf-8', 'replace'); self.p += n
        return s.rstrip('\0')


SIMPLE = {'Int8Property': '<b', 'UInt16Property': '<H', 'Int16Property': '<h', 'IntProperty': '<i', 'UInt32Property': '<I', 'FloatProperty': '<f',
          'Int64Property': '<q', 'UInt64Property': '<Q', 'DoubleProperty': '<d'}


def package_names(d):
    """The name map: FPackageSummary's NameMapNamesOffset/Size (u16 big-endian length, top bit wide, no terminator); the export data starts after the graph data"""
    s = struct.unpack_from('<12I', d, 16); at, size = s[2], s[3]; names, p = [], at
    while p < at + size:
        n = (d[p] & 0x7f) << 8 | d[p + 1]; wide = d[p] & 0x80; p += 2
        if wide: names.append(d[p:p + 2 * n].decode('utf-16le')); p += 2 * n
        else: names.append(d[p:p + n].decode('latin1')); p += n
    return names, s[9] + s[10]


def value(r, typ, size, extra):
    if typ in SIMPLE: return r.take(SIMPLE[typ])
    if typ == 'ByteProperty': return r.name() if extra != 'None' else r.take('<B')
    if typ == 'BoolProperty': return extra
    if typ == 'StrProperty': return r.fstr()
    if typ == 'NameProperty': return r.name()
    if typ == 'TextProperty':   # FText: flags, history type; 0 base (namespace, key, source string), -1 none (culture invariant string or nothing)
        r.take('<I'); h = r.take('<b')
        if h == 0: r.fstr(); r.fstr(); return r.fstr()
        if h == -1: return r.fstr() if r.take('<I') else ''
        return None
    if typ == 'StructProperty': return props(r)
    if typ == 'ArrayProperty':
        n = r.take('<i')
        if extra == 'StructProperty':   # one inner tag for the whole array: name, type, size, index, struct name, guid, has-guid
            r.name(); r.name(); r.take('<ii'); r.name(); r.p += 16; r.take('<B')
            return [props(r) for _ in range(n)]
        return [value(r, extra, 0, 'None') for _ in range(n)]
    r.p += size; return None


def props(r):
    out = {}
    while True:
        name = r.name()
        if name == 'None': return out
        typ = r.name(); size, index = r.take('<ii'); extra = None
        if typ == 'StructProperty': extra = r.name(); r.p += 16
        elif typ in ('ByteProperty', 'EnumProperty', 'ArrayProperty', 'SetProperty'): extra = r.name()
        elif typ == 'MapProperty': extra = (r.name(), r.name())
        elif typ == 'BoolProperty': extra = r.take('<B')
        if r.take('<B'): r.p += 16
        at = r.p; v = value(r, typ, size, extra)
        if typ != 'BoolProperty': r.p = at + size
        out[name if index == 0 else f'{name}[{index}]'] = v


def rows(d):
    """A Dat*DataAsset's Data array (one dict per id)"""
    names, at = package_names(d)
    return props(Reader(d, names, at)).get('Data') or []


def table(enemy, affinity, names):
    """[(id, level, max HP, name, letters)] for each id with a name"""
    out = []
    for i, n in enumerate(names):
        name = (n.get('Name') or '').strip()
        if not name or i >= len(enemy) or i >= len(affinity): continue
        a = affinity[i]; e = enemy[i]
        letters = ''.join(letter(a.get('attr' if k == 0 else f'attr[{k}]', 0x14)) for k in range(len(ELEMENTS)))
        out.append((i, e.get('level', 0), e.get('maxhp', 0), name.replace('\t', ' ').replace('\n', ' '), letters))
    return out


def write(path, lang, rs):
    tmp = path + '.tmp'
    with open(tmp, 'w', encoding='utf-8') as f:
        f.write(f'# enemies v1 {lang}\n')
        for build, name, where in SIGNALS: f.write(f'# signal {build} {name} {where}\n')
        for r in rs: f.write('\t'.join(str(x) for x in r) + '\n')
    os.replace(tmp, path)


# ---- the game file ----
def romfs_of(pack, game_file):
    """The RomFS the pack was made from (pack.tsv `romfs <file>:<node>`, the node in the game file) and its main beside it"""
    for line in open(os.path.join(pack, 'pack.tsv'), encoding='utf-8'):
        f = line.rstrip('\n').split('\t')
        if len(f) >= 2 and f[0] == 'romfs' and ':' in f[1] and f[1].endswith('/romfs'):
            node = f[1].split(':', 1)[1]
            return game_file + ':' + node, game_file + ':' + node[:-len('romfs')] + 'exefs/main'
    raise SystemExit('enemy table: the pack has no romfs row in the game file')


def read_assets(romfs_path, mains, lang):
    import romfs, uepak
    uepak.open = romfs.open   # the containers are inside the .nup (romfs.py reads it, through DM_NUP_FD for a picked file)
    paks = romfs_path + '/xrd777/Content/Paks'
    utocs = sorted((e.name for e in romfs.scandir(paks) if e.name.endswith('.utoc')), key=lambda n: uepak.mount_order(n))
    key = None; want = {k: v.format(lang=lang) for k, v in TABLES.items()}; found = {}
    for u in utocs:
        pak = paks + '/' + u[:-5] + '.pak'
        if key is None and romfs.exists(pak): key = uepak.Keys(mains)(pak)
        t = uepak.Toc(paks + '/' + u, key)
        for c, n in t.names().items():
            for k, w in want.items():
                if n.lower().endswith('/' + w.lower()): found[k] = (t, c)   # a later container's copy wins (mount order), as in the engine
    missing = [want[k] for k in want if k not in found]
    if missing: raise SystemExit('enemy table: not in the game file: ' + ', '.join(missing))
    def inflate(b, n): return zlib.decompress(b)
    return {k: t.read(c, decode=inflate) for k, (t, c) in found.items()}


def main():
    if len(sys.argv) not in (3, 4): sys.exit('usage: enemy_table.py <pack dir> <game file> [<language>]')
    pack, game_file = sys.argv[1:3]; lang = sys.argv[3] if len(sys.argv) == 4 and sys.argv[3] in LANGS else 'en'
    romfs_path, main_path = romfs_of(pack, game_file)
    a = read_assets(romfs_path, [main_path, game_file + ':base/exefs/main'], lang)
    rs = table(rows(a['enemy']), rows(a['affinity']), rows(a['names']))
    if not rs: sys.exit('enemy table: no named enemies read')
    out = os.path.join(pack, 'enemies.tsv'); write(out, lang, rs)
    print(f'enemy table: {len(rs)} enemies → {out}')
    return 0


if __name__ == '__main__':
    sys.exit(main())
