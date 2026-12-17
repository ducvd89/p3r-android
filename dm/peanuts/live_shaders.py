#!/usr/bin/env python3
# PEANUTS: the shaders a game met while it runs, built on the phone and kept for later runs (the launcher's live shader builds, PackService MSG_LIVE_SHADERS).
# The game saves each shader its library lacks (DM_NVN_SHDUMP: <key>.ctl / <key>.code) and skips its draws; this tool, in the packer's process while the game plays:
#   0. the game's main program: <game file>:<the pack's romfs row's node>/../exefs/main (pack.tsv, a .nup's node), else the pack's main.orig.bin;
#   1. reads the keys the game's libraries already hold (vk_android_delta.Library): the library the game reads, shaders/v-<V>/dmsh_vk.lib of the host's version
#      (dm/gfx/nvn/dmsh_chain_vk.h; when it is missing the newest v-*, as vka_shader.c lib_load falls back), and the shaders/live/*.lib the game takes (its version or
#      its ABI): a key only an older version's library holds is not drawn, so it is built;
#   2. when the capture folder holds keys none of them has: the split over the captures (shader_split.py with DM_NVN_SHDUMP_DIR, an empty RomFS and the pack's main.orig.bin)
#      into <work>/pkg, then vk_android_build.py of just those keys into <work>/out;
#   3. writes the library as shaders/live/lib-<UTC time>.lib (a temporary name, then a rename: the game looks at the folder about every two seconds, vka_shader.c
#      vka_shader_live_poll, and takes a new file whole, with no restart; at the game's next start it is loaded with the game's library).
#   4. folds (fewer files to open at the game's start: the running game keeps each library it took, vka_shader.c mlib_next): once shaders/live holds FOLD_AT of them the build takes every
#      captured key the game's own library lacks into one library and removes the live libraries whose keys it all holds (one with a key whose capture is gone stays).
# Usage: live_shaders.py <pack dir> <capture dir> <work dir> [<game file>]   (environment: DM_GAME, and what vk_android_build.py takes on the phone: XLATE, SPIRV_VAL, J, ...)
# Exit 0 (prints "live shaders: none new" or "live shaders: <n> built → <file>"), 1 on a failure (the tool's message). Not a shader chain file: the library it writes
# is the chain's own (vk_android_build.py), as a delta update's is.
import os, sys, glob, runpy, shutil, time

FOLD_AT = int(os.environ.get('DM_LIVE_FOLD_AT', '24'))   # live libraries that start a fold (step 4)

HERE = os.path.dirname(os.path.abspath(__file__)); REPO = os.path.dirname(os.path.dirname(HERE)); TOOLS = os.path.join(REPO, 'dm', 'gfx', 'tools')
sys.path.insert(0, TOOLS)


def lib_keys(path):
    import vk_android_delta as delta
    L = delta.Library(path)
    try: return {(k if isinstance(k, str) else f'{k:016x}').lower() for k in L.index}   # (its index: the keys as 16 hex digits)
    finally: L.close()


def host_version():
    """The host's library version and ABI (DMSH_VK_CHAIN, DMSH_VK_ABI of dm/gfx/nvn/dmsh_chain_vk.h, which the game was built with); (None, None) when not read"""
    import re
    try: t = open(os.path.join(REPO, 'dm', 'gfx', 'nvn', 'dmsh_chain_vk.h'), encoding='utf-8').read()
    except OSError: return None, None
    c, a = re.search(r'#define DMSH_VK_CHAIN "([0-9a-f]+)"', t), re.search(r'#define DMSH_VK_ABI "([0-9a-f]+)"', t)
    return (c.group(1) if c else None), (a.group(1) if a else None)


def game_libraries(pack, version):
    """The pack's main libraries the game reads: v-<version>/dmsh_vk.lib, else (not there, or the version not known) the newest v-*/dmsh_vk.lib"""
    mains = glob.glob(os.path.join(pack, 'shaders', 'v-*', 'dmsh_vk.lib'))
    own = os.path.join(pack, 'shaders', 'v-' + version, 'dmsh_vk.lib') if version else None
    if own and os.path.isfile(own): return [own]
    return [max(mains, key=os.path.getmtime)] if mains else []


def taken(lib, version, abi):
    """A live library the game takes (vka_shader.c lib_add_locked: its version, or its ABI); True when the host's version is not known (as before)"""
    if not version: return True
    import vk_android_delta as delta
    L = delta.Library(lib)
    try: return L.version == version or bool(abi and L.abi == abi)
    finally: L.close()


def main_of(pack, game_file):
    """The game's main program the split reads: in the game file at the node beside the pack's RomFS (pack.tsv `romfs <file>:<node>/romfs`), else main.orig.bin
    when it is one (a pack whose code came from loose files); None when neither"""
    try:
        for line in open(os.path.join(pack, 'pack.tsv'), encoding='utf-8'):
            f = line.rstrip('\n').split('\t')
            # (a .nup used where it is: no file at its stand-in path, read through the descriptor the packer passes, DM_NUP_FD=<fd>:<path>, dm/tools/nup.py)
            there = game_file and (os.path.isfile(game_file) or os.environ.get('DM_NUP_FD', '').endswith(':' + os.path.abspath(game_file)))
            if len(f) >= 2 and f[0] == 'romfs' and ':' in f[1] and f[1].endswith('/romfs') and there:
                return game_file + ':' + f[1].split(':', 1)[1][:-len('romfs')] + 'exefs/main'
    except OSError: pass
    m = os.path.join(pack, 'main.orig.bin')
    try:
        with open(m, 'rb') as fh: return m if fh.read(4) in (b'NSO0', b'NRO0') else None
    except OSError: return None


def run_tool(path, argv, env):
    """A repository tool in this process, as `python3 <tool> <argv>` runs it (dm_pack.c dm_pack_run's way): its exit code"""
    old_argv, old_env, old_path = sys.argv, dict(os.environ), list(sys.path)
    sys.argv = [path] + argv; os.environ.update(env); sys.path.insert(0, os.path.dirname(path))
    try:
        runpy.run_path(path, run_name='__main__'); return 0
    except SystemExit as e:
        if e.code is None or e.code == 0: return 0
        if not isinstance(e.code, int): print(e.code, file=sys.stderr); return 1
        return e.code
    finally:
        sys.argv = old_argv; os.environ.clear(); os.environ.update(old_env); sys.path[:] = old_path


def main():
    if len(sys.argv) not in (4, 5): sys.exit('usage: live_shaders.py <pack dir> <capture dir> <work dir> [<game file>]')
    pack, caps, work = sys.argv[1:4]; game_file = sys.argv[4] if len(sys.argv) == 5 else ''
    game = os.environ.get('DM_GAME') or sys.exit('DM_GAME is not set')
    have, own, lives = set(), set(), sorted(glob.glob(os.path.join(pack, 'shaders', 'live', '*.lib')))
    live_keys = {}; version, abi = host_version()
    for lib in game_libraries(pack, version) + lives:
        try:
            ks = lib_keys(lib)
            if lib in lives:
                live_keys[lib] = ks   # (one the game does not take goes in a fold too when the new library holds its keys)
                if not taken(lib, version, abi): print(f'live shaders: {lib} is not for this version: its keys are built again', file=sys.stderr); continue
            else: own |= ks
            have |= ks
        except Exception as e: print(f'live shaders: {lib} not read ({e}): its keys are built again', file=sys.stderr)
    caught = {f[:-4] for f in os.listdir(caps) if f.endswith('.ctl') and len(f) == 20} if os.path.isdir(caps) else set()
    usable = {k for k in caught if os.path.isfile(os.path.join(caps, k + '.code'))}
    fold = len(lives) >= FOLD_AT
    new = sorted(k for k in usable if k not in (own if fold else have))
    if fold and not new: fold = False
    if not new: print('live shaders: none new'); return 0
    if fold: print(f'live shaders: folding {len(lives)} live libraries: {len(new)} captured keys the game\'s library lacks into one', flush=True)
    else: print(f'live shaders: {len(new)} new of {len(caught)} captured ({len(have)} in the pack\'s libraries)', flush=True)
    main_bin = main_of(pack, game_file)
    if not main_bin: sys.exit('live shaders: no main program to read (the game file and the pack\'s romfs row, or main.orig.bin)')
    pkg, out, romfs = os.path.join(work, 'pkg'), os.path.join(work, 'out'), os.path.join(work, 'emptyromfs')
    for d in (out,): shutil.rmtree(d, ignore_errors=True)
    for d in (pkg, out, romfs): os.makedirs(d, exist_ok=True)
    tables = [os.path.join(pkg, t) for t in ('shader_map.tsv', 'shader_facts.tsv', 'shader_pairs.tsv', 'pso_pairs.tsv')]
    code = run_tool(os.path.join(TOOLS, 'shader_split.py'), [romfs, main_bin, pkg] + tables, {'DM_NVN_SHDUMP_DIR': caps, 'J': os.environ.get('J', '1')})
    if code: sys.exit(f'live shaders: the split ended with code {code}')
    # The build reads the shaders' places from the profile's tables (dm/games/game.py GAME.table), which list only the shaders the APK's profile was built with: a copy
    # of the profile with the split's tables, searched first (DM_GAMES_DIR, DM_GAMES_FIRST)
    games = os.path.join(REPO, 'dm', 'games'); src = next((os.path.join(games, d) for d in os.listdir(games) if d.lower() == game.lower()), None)
    if not src: sys.exit(f'live shaders: no profile for {game}')
    over = os.path.join(work, 'games'); prof = os.path.join(over, os.path.basename(src))
    shutil.rmtree(over, ignore_errors=True); shutil.copytree(src, prof)
    for t in tables: shutil.copyfile(t, os.path.join(prof, os.path.basename(t)))
    code = run_tool(os.path.join(TOOLS, 'vk_android_build.py'), ['--target', 'vulkan', pkg, out] + new,
                    {'DMSH_VK_REQUIRE_ALL': '0', 'DM_GAMES_DIR': over, 'DM_GAMES_FIRST': '1'})
    libs = glob.glob(os.path.join(out, 'v-*', 'dmsh_vk.lib'))
    if code or not libs: sys.exit(f'live shaders: the build ended with code {code}' + ('' if libs else ', no library'))
    live = os.path.join(pack, 'shaders', 'live'); os.makedirs(live, exist_ok=True)
    name = time.strftime('lib-%Y%m%d-%H%M%S.lib', time.gmtime()); tmp = os.path.join(live, '.' + name + '.tmp')
    shutil.copyfile(libs[0], tmp); os.replace(tmp, os.path.join(live, name))
    print(f'live shaders: {len(new)} built → {os.path.join(live, name)}')
    if fold:   # the new library is in place first: a live library goes only when it holds nothing the new one lacks (the running game keeps what it loaded)
        made = lib_keys(os.path.join(live, name)); gone = 0
        for lib, ks in live_keys.items():
            if ks <= made:
                try: os.remove(lib); gone += 1
                except OSError as e: print(f'live shaders: {lib} not removed ({e})', file=sys.stderr)
        print(f'live shaders: folded, {gone} of {len(live_keys)} live libraries removed')
    return 0


if __name__ == '__main__':
    sys.exit(main())
