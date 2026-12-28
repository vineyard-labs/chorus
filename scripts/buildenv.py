"""The build environment for this checkout, so no command needs a shell set up first.

`apply()` fills in only what the shell has not already set, so a lane's own env script still wins. On the
owner's PC (where F:\\DunBuild exists) that is the MSVC include and library paths, a Cargo target folder of
this checkout's own on F:, Gradle's folders and the JDK. Elsewhere it does nothing.

A target folder is never shared between checkouts: Cargo fingerprints a path dependency relative to its
workspace, so two worktrees on one target take each other's chorus-core for their own (docs/NOTES.md).
"""
import hashlib
import os
import re
import shutil
import subprocess
import time

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..'))
ROOMY = r'F:\DunBuild'
JBR = r'C:\Program Files\Android\Android Studio\jbr'


def checkout_name(root=ROOT):
    """A short name for this checkout: its folder, and enough of its path to tell two apart."""
    path = os.path.normcase(os.path.abspath(root))
    return f'{os.path.basename(path)}-{hashlib.sha256(path.encode()).hexdigest()[:6]}'


def msvc_env(script):
    """INCLUDE and LIB as [script] (F:\\DunBuild\\chorus-env.ps1) sets them, without its other defaults."""
    command = f". '{script}'; \"INCLUDE=$env:INCLUDE\"; \"LIB=$env:LIB\""
    out = subprocess.run(['pwsh', '-NoProfile', '-NonInteractive', '-Command', command],
                         capture_output=True, text=True, encoding='utf-8', check=True).stdout
    pairs = (line.split('=', 1) for line in out.splitlines() if '=' in line)
    return {key: value for key, value in pairs if key in ('INCLUDE', 'LIB') and value}


def defaults(environ, root=ROOT, roomy=ROOMY):
    """What `apply` adds to [environ]."""
    if os.name != 'nt' or not os.path.isdir(roomy):
        return {}
    wanted = {
        'CARGO_TARGET_DIR': os.path.join(roomy, 'targets', checkout_name(root)),
        'CHORUS_GRADLE_BUILD_DIR': os.path.join(roomy, 'gradle-builds', checkout_name(root)),
        'GRADLE_USER_HOME': os.path.join(roomy, 'gradle'),
        # the compile cache's own place is C:, which has room for 5 GB: it had dropped half of what a build asked for
        'KACHE_CACHE_DIR': os.path.join(roomy, 'kache'),
        'KACHE_MAX_SIZE': '12GiB',
        # full debug info overflows the PDB (LNK1318) and fills the disk
        'CARGO_PROFILE_DEV_DEBUG': 'line-tables-only',
        'CARGO_PROFILE_TEST_DEBUG': 'line-tables-only',
    }
    if os.path.isdir(JBR):
        wanted['JAVA_HOME'] = JBR  # the shell's may be Java 8, which Gradle refuses
    added = {k: v for k, v in wanted.items() if k == 'JAVA_HOME' or not environ.get(k)}
    script = os.path.join(roomy, 'chorus-env.ps1')
    if os.path.isfile(script) and not (environ.get('INCLUDE') and environ.get('LIB')):
        added.update(msvc_env(script))
    return added


def sweep_test_data(target, now=None, hours=3):
    """Remove the databases that earlier test runs left in [target]/tmp: 600 MB a run, which filled the disk
    (2026-12-29). Only the tests' own folders (a name and 16 hex digits), and none that a run may still use."""
    return sweep(os.path.join(target, 'tmp'), r'-[0-9a-f]{16}$', now, hours)


def sweep(folder, names, now=None, hours=3):
    """Remove the folders directly in [folder] whose name matches [names] and that nothing changed for [hours]."""
    if not os.path.isdir(folder):
        return 0
    before = (now or time.time()) - hours * 3600
    old = [e.path for e in os.scandir(folder)
           if e.is_dir(follow_symlinks=False) and re.search(names, e.name) and e.stat().st_mtime < before]
    for path in old:
        shutil.rmtree(path, ignore_errors=True)
    return len(old)


def own_temp(target):
    """A temporary folder of this checkout's own, on the roomy disk. Each web test run leaves 25 MB in it (Vitest's
    transformed modules), which had filled C: to the last byte (2026-12-29); what earlier runs left goes."""
    folder = os.path.join(target, 'temp')
    os.makedirs(folder, exist_ok=True)
    sweep(folder, '', hours=6)
    return folder


def apply():
    """Fill in this process's environment. Whether a build is incremental is its Cargo profile's to say (`iter` is,
    `gate` is not), so a shell's CARGO_INCREMENTAL goes. The owner's compile cache (kache, the rustc wrapper) strips
    `-C incremental` unless told to keep it, which made each edit of chorus-core cost 90 s instead of 6 (docs/NOTES.md)."""
    os.environ.update(defaults(os.environ))
    os.environ.pop('CARGO_INCREMENTAL', None)
    os.environ['KACHE_PRESERVE_INCREMENTAL'] = '1'
    if os.environ.get('CARGO_TARGET_DIR'):
        sweep_test_data(os.environ['CARGO_TARGET_DIR'])
        if os.name == 'nt' and os.path.isdir(ROOMY):
            os.environ['TEMP'] = os.environ['TMP'] = own_temp(os.environ['CARGO_TARGET_DIR'])
