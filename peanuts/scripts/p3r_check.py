#!/usr/bin/env python3
"""P3R-Android's test kit: the tests of what this app ships and uses (the one-game launcher, Persona 3 Reload's profile, the shaders and packer tools the
phone runs, the Vulkan replay), run one after another with a short summary.

Peanuts Native's own repository checks are left out on purpose (the owner, 2026-12-17): test_docs.py (the games table, the patches index, AGENTS.md's
length) and test_kits_tools.py (bundled tools against downloadable kits) guard the base's many-game docs and kit delivery, which this app does not use.

Usage: python3 peanuts/scripts/p3r_check.py [--group <name>]... [--release] [--list]
  --group    only these groups (profile, launcher, shaders, host, p3r); default all
  --release  also check-publish.sh against the base commit 8d8214e (no AI attribution, no private data), as before every release
  --list     print the tests and exit
Python 3.10 or newer (the one running this is used for the tests too); the Java tests need a JDK (JAVA_HOME, else Homebrew's openjdk@21 when present;
skipped by the tests themselves without one). Exit 0 when everything passed."""
import argparse
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
BASE = '8d8214e'   # the Peanuts Native commit this app's history starts from (check-publish.sh's range)

GROUPS = {
    # the profile's tables and the settings built from them (game.tsv, env_switches.tsv, advanced settings, recommended options, Graphics presets)
    'profile': [
        'dm/tools/tests/test_game_profile.py', 'dm/tools/tests/test_env_switches.py', 'dm/tools/tests/test_advanced_settings.py',
        'dm/tools/tests/test_android_advanced.py', 'dm/tools/tests/test_android_recommend.py', 'dm/tools/tests/test_android_res_presets.py',
        'dm/tools/tests/test_android_scene_res.py', 'peanuts/tests/test_runtime_profile_regions.py', 'peanuts/tests/test_host_defaults_on.py',
    ],
    # the launcher on the JVM: the game card and game file, Prepare's pack checks, the picker, stats, App update, the guide tab, controls
    'launcher': [
        'dm/tools/tests/test_android_gamelist.py', 'dm/tools/tests/test_android_packcheck.py', 'dm/tools/tests/test_android_packfind.py',
        'dm/tools/tests/test_android_saf.py', 'dm/tools/tests/test_android_stats_cap.py', 'dm/tools/tests/test_android_pack_contract.py',
        'peanuts/tests/test_peanuts_tab.py', 'peanuts/tests/test_app_update.py', 'peanuts/tests/test_first_import.py',
        'peanuts/tests/test_damaged_game_files.py', 'peanuts/tests/test_touch_controls.py', 'peanuts/tests/test_controllers_page.py',
        'peanuts/tests/test_settings_sections.py',
    ],
    # reading the game file and building shaders: Unreal paks and the shader split, the .nup, shader libraries and their updates, the phone's packer
    'shaders': [
        'dm/tools/tests/test_uepak_archive.py', 'dm/tools/tests/test_uepak_key.py', 'dm/tools/tests/test_split_ue_archived.py',
        'dm/tools/tests/test_split_targeted.py', 'dm/tools/tests/test_split_profile_keys.py', 'dm/tools/tests/test_split_versions.py',
        'dm/tools/tests/test_android_shader_delta.py', 'dm/tools/tests/test_vk_android_locate.py', 'peanuts/tests/test_runtime_shader_map.py',
        'peanuts/tests/test_shader_watch.py', 'peanuts/tests/test_mod_shaders.py', 'dm/tools/tests/test_nup.py', 'peanuts/tests/test_ondevice_lz4.py',
    ],
    # the Vulkan replay's defaults and memory rules
    'host': [
        'dm/tools/tests/test_vka_memu.py', 'dm/tools/tests/test_vk_vertex_default.py', 'peanuts/tests/test_tex_follow.py',
        'peanuts/tests/test_tex_dyn_slots.py', 'peanuts/tests/test_sparse_plain_default.py',
    ],
    # this app's own: the enemy table, the live shader builder's libraries, the files a release carries
    'p3r': [
        'dm/tools/tests/test_p3r_enemy_table.py', 'peanuts/tests/test_p3r_live_shaders.py', 'peanuts/tests/test_p3r_release_files.py',
    ],
}


def environment():
    env = dict(os.environ)
    env['PATH'] = os.path.dirname(sys.executable) + os.pathsep + env.get('PATH', '')   # tests that start python3 get this one
    if not env.get('JAVA_HOME'):
        jdk = Path('/opt/homebrew/opt/openjdk@21/libexec/openjdk.jdk/Contents/Home')
        if jdk.is_dir(): env['JAVA_HOME'] = str(jdk)
    if env.get('JAVA_HOME'): env['PATH'] = os.path.join(env['JAVA_HOME'], 'bin') + os.pathsep + env['PATH']
    return env


def run(cmd, env):
    t = time.monotonic()
    p = subprocess.run(cmd, cwd=REPO, env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    return p.returncode, time.monotonic() - t, p.stdout


def main():
    ap = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    ap.add_argument('--group', action='append', choices=sorted(GROUPS))
    ap.add_argument('--release', action='store_true')
    ap.add_argument('--list', action='store_true')
    a = ap.parse_args()
    if sys.version_info < (3, 10): sys.exit('python 3.10 or newer, please (the tests need it)')
    tests = [(g, t) for g in (a.group or GROUPS) for t in GROUPS[g]]
    if a.list:
        for g, t in tests: print(f'{g:9} {t}')
        return 0
    env, failed, start = environment(), [], time.monotonic()
    if not shutil.which('javac', path=env['PATH']): print('no JDK: the Java tests skip themselves')
    for g, t in tests:
        if not (REPO / t).is_file(): failed.append((t, 'missing')); print(f'MISSING {t}'); continue
        rc, sec, out = run([sys.executable, '-I', t], env)
        print(f'{"ok  " if rc == 0 else "FAIL"} {sec:5.1f}s  {g:9} {t}', flush=True)
        if rc: failed.append((t, out))
    if a.release:
        rc, sec, out = run(['sh', 'peanuts/scripts/check-publish.sh', BASE], env)
        print(f'{"ok  " if rc == 0 else "FAIL"} {sec:5.1f}s  release   check-publish.sh {BASE}: {out.strip().splitlines()[-1] if out.strip() else ""}', flush=True)
        if rc: failed.append(('check-publish.sh', out))
    for t, out in failed:
        print(f'\n===== {t} =====\n' + '\n'.join(out.splitlines()[-30:]))
    n = len(tests) + (1 if a.release else 0)
    print(f'\n{n - len(failed)} of {n} passed in {time.monotonic() - start:.0f} s' + (f'; failed: {", ".join(t for t, _ in failed)}' if failed else ''))
    return 1 if failed else 0


if __name__ == '__main__':
    sys.exit(main())
