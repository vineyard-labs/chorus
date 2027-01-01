#!/usr/bin/env python3
"""The edit-and-test loop: run just the tests that belong to what you are changing.

    python scripts/t.py                    # tests for the files changed since HEAD (uncommitted work)
    python scripts/t.py --since main       # tests for the files changed since this branch left main
    python scripts/t.py search blobs::     # every Rust, web and Android test matching these names
    python scripts/t.py crates/chorus-server/src/search.rs web/src/lib/text.ts   # the tests of these files
    python scripts/t.py --list ...         # show what would run, and run nothing
    python scripts/t.py --check            # only type-check the whole Rust workspace, tests and wasm included
    python scripts/t.py -v ...             # stream everything instead of failures and a summary

It sets up its own build environment (scripts/buildenv.py) and builds Rust on the incremental `iter`
profile. It prints failures and one line per step; the whole output is in the log it names.

It is the commit check (AGENTS.md, "When to run what"). A file maps to its own module's tests and to integration
tests of the same name, so a change that breaks something further away passes here: `python scripts/verify.py
--changed` at the end of a task finds that. The last line says when that run is due.
"""
import argparse
import os
import re
import subprocess
import sys

import buildenv
import machine
import passes
import steps

ROOT = buildenv.ROOT
CRATES = ('chorus-core', 'chorus-server', 'chorus-wasm', 'chorus-ffi')
PROFILE = 'iter'


# ─── which tests belong to a file ────────────────────────────────────────────

def integration_tests(tracked):
    """`{(crate, binary): [module, ...]}` for every integration test in [tracked]; a one-file binary has ['']."""
    found = {}
    for path in tracked:
        m = re.match(r'crates/([^/]+)/tests/(?:([^/]+)/)?([^/]+)\.rs$', path)
        if not m:
            continue
        crate, folder, stem = m.groups()
        if folder is None:
            found.setdefault((crate, stem), []).append('')
        elif f'crates/{crate}/tests/{folder}/main.rs' in tracked and stem != 'main':
            found.setdefault((crate, folder), []).append(stem)
    return found


def rust_module(inner):
    """The test-name prefix of `src/<inner>`: its module, or its parent's for a `tests.rs`. '' is the whole crate."""
    parts = inner[:-len('.rs')].split('/')
    if parts[-1] in ('mod', 'tests', 'lib', 'main'):
        parts.pop()
    return ''.join(f'{p}::' for p in parts)


CLIENT_ROOTS = ('web/src/', 'android/app/src/main/', 'android/core-bridge/src/main/')


def select(paths, tracked):
    """What to run for [paths]: `(rust, web, android, scripts, unmapped)`.

    `rust` maps (crate, target) to a set of name filters, where an empty filter means all of it."""
    rust, web, android, scripts, unmapped = {}, [], [], False, []
    import verify
    integration = integration_tests(tracked)
    for path in paths:
        if path.startswith(CLIENT_ROOTS):
            for binary, prefix in verify.CLIENT_SCANS.items():
                rust.setdefault(('chorus-server', binary), set()).add(prefix)
            if path not in tracked:  # deleted: still scan, but don't pass a missing file to the client
                continue
        m = re.match(r'crates/([^/]+)/(src|tests)/(.+\.rs)$', path)
        if m:
            crate, kind, inner = m.groups()
            if kind == 'src':
                target = '--bins' if inner == 'main.rs' else '--lib'
                module = rust_module(inner)
                rust.setdefault((crate, target), set()).add(module)
                stem = module.rstrip(':').rsplit('::', 1)[-1]
                for (owner, binary), modules in integration.items():
                    for name in modules:
                        if stem and owner == crate and re.match(rf'{re.escape(stem)}(_|$)', name or binary):
                            rust.setdefault((owner, binary), set()).add(f'{name}::' if name else '')
                continue
            folder, _, rest = inner.partition('/')
            binary = folder if rest else inner[:-len('.rs')]
            if (crate, binary) not in integration:
                unmapped.append(path)  # a helper several binaries share
            elif not rest or rest == 'main.rs':
                rust.setdefault((crate, binary), set()).add('')
            else:
                rust.setdefault((crate, binary), set()).add(rust_module(rest))
        elif path.startswith('web/src/') and path.endswith(('.ts', '.svelte', '.css')):
            web.append(path[len('web/'):])
        elif path.startswith('android/') and path.endswith('.kt'):
            android.append(path)
        elif path.startswith('scripts/') and path.endswith('.py'):
            scripts = True
        elif not path.startswith('docs/') and not path.endswith('.md'):
            unmapped.append(path)
    return rust, web, android_classes(android, tracked), scripts, unmapped


def android_classes(paths, tracked):
    """The JVM test classes of [paths]: a test itself, or `<Name>*Test` for a source file. None: no Android change."""
    if not paths:
        return None
    tests = {os.path.basename(p)[:-3] for p in tracked if p.startswith('android/') and p.endswith('Test.kt')}
    wanted = set()
    for path in paths:
        name = os.path.basename(path)[:-3]
        wanted |= {name} if name in tests else {t for t in tests if t.startswith(name)}
    return sorted(wanted)


def rust_build(rust):
    """The Cargo command that compiles what [rust] names. It selects from the whole workspace, never `-p`: one crate
    alone gets other features for the crates it shares, and with them a second copy of every dependency
    (docs/NOTES.md, "Sharing the PC"). What `--lib` builds beside the crate asked for is there already."""
    targets = sorted({target for _, target in rust})
    flags = [f for t in targets for f in ((t,) if t.startswith('--') else ('--test', t))]
    return ['cargo', 'test', '--workspace', '--profile', PROFILE, '--no-run', '--message-format=json', *flags]


def rust_runs(rust, binaries):
    """`(binary, libtest arguments)` for each of [binaries] that [rust] names."""
    runs = []
    for binary in binaries:
        crate, spec = binary['target']
        filters = rust.get((crate, '--bins' if spec[0] == '--bin' else spec[-1]))
        if filters is not None:
            runs.append((binary, timing_skips(() if '' in filters else tuple(sorted(filters)))))
    return runs


def timing_skips(filters):
    """libtest arguments: the name filters, without the wall-clock tests unless one is asked for by name."""
    import verify
    skips = [t for t in (*verify.TIMING_TESTS, *verify.LOAD_SENSITIVE_TESTS)
             if not any(t in f or f.rstrip(':').endswith(t) for f in filters)]
    return [*filters, *(a for t in skips for a in ('--skip', t))]


TEST_FN = re.compile(
    r'#\[(?:tokio::)?test\b[^\n]*\n(?:\s*(?:#\[|//)[^\n]*\n)*\s*(?:pub )?(?:async )?fn (\w+)'
    r'|^\s+fn (\w+)\([^)]*\bin\b', re.M)  # the second is a proptest: `fn name(x in strategy)`


def names_a_test(name, module, source):
    """Whether libtest's filter [name] (`words`, `module::`, `module::words`) finds a test of this file."""
    *outer, leaf = name.rstrip(':').split('::')
    def inside(part):
        return part in module.split('::') or re.search(rf'\bmod {re.escape(part)}\b', source) is not None
    if not all(inside(part) for part in outer):
        return False
    if name.endswith('::'):
        return inside(leaf)
    return any(leaf in (a or b) for a, b in TEST_FN.findall(source)) or (not outer and leaf in module)


def by_name(names, tracked):
    """`(rust, web, android)` for the tests named like [names]: Rust by test name, the clients by file name."""
    rust = {}
    integration = integration_tests(tracked)
    for path in tracked:
        m = re.match(r'crates/([^/]+)/(src|tests)/(.+\.rs)$', path)
        if not m:
            continue
        crate, kind, inner = m.groups()
        folder, _, rest = inner.partition('/')
        target = '--lib' if kind == 'src' else folder if rest else inner[:-len('.rs')]
        if kind == 'tests' and (crate, target) not in integration:
            continue
        module = rust_module(inner if kind == 'src' else rest) if kind == 'src' or rest else ''
        with open(os.path.join(ROOT, path), encoding='utf-8', errors='replace') as f:
            source = f.read()
        if not TEST_FN.search(source):
            continue
        for name in names:
            if names_a_test(name, module, source):
                rust.setdefault((crate, target), set()).add(name)
    def files(suffix):
        return sorted(p for p in tracked if p.endswith(suffix) and any(n.strip(':') in os.path.basename(p) for n in names))
    web = [p[len('web/'):] for p in files('.test.ts') if p.startswith('web/src/')]
    return rust, web, [os.path.basename(p)[:-len('.kt')] for p in files('Test.kt')] or None


# ─── running ─────────────────────────────────────────────────────────────────

def run(cmd, cwd, log, verbose, env=None, label=None):
    label = label or ' '.join(cmd)
    code, output, seconds = steps.execute(cmd, cwd, env, log=log, stream=verbose)
    passed = steps.passed_count(output)
    print(f"{'✓' if code == 0 else '✗'} {seconds:5.1f}s  {label}{'' if passed is None else f'  ({passed} passed)'}", flush=True)
    if code == 0 and passed == 0:
        print('  no test matched: check the name, or add a test')
    if code and not verbose:
        print('\n'.join('    ' + line for line in steps.failure_lines(output)))
    return code


def run_rust(rust, log, verbose):
    """Compile and run the tests [rust] names: the exit codes."""
    import verify
    cmd = rust_build(rust)
    seconds, binaries, errors = verify.compile_tests(cmd)
    print(f"{'✗' if binaries is None else '✓'} {seconds:5.1f}s  {' '.join(cmd)}", flush=True)
    if binaries is None:
        print(errors)
        return [1]
    return [run([binary['exe'], *args], binary['manifest_dir'], log, verbose, verify.binary_exec_env(binary),
                f"{binary['pkg']} ({binary['name']}) {' '.join(args).split('--skip ')[0]}".rstrip())
            for binary, args in rust_runs(rust, binaries)]


def git_lines(*args):
    out = subprocess.run(['git', *args], cwd=ROOT, capture_output=True, text=True, encoding='utf-8', check=True).stdout
    return [line for line in out.split('\n') if line]


def main(argv=None):
    steps.utf8_output()
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('what', nargs='*', help='test names, or paths of files whose tests to run')
    parser.add_argument('--since', default='HEAD', help='with nothing named: files changed since here (HEAD)')
    parser.add_argument('--check', action='store_true', help='type-check the Rust workspace and stop')
    parser.add_argument('--list', action='store_true', help='print the commands only')
    parser.add_argument('-v', '--verbose', action='store_true', help='stream all output')
    args = parser.parse_args(argv)

    tracked = git_lines('ls-files', '--cached', '--others', '--exclude-standard')
    known = set(tracked)
    named = [w.replace('\\', '/') for w in args.what]
    paths = [w for w in named if w in known]
    names = [w for w in named if w not in known]
    if any('/' in n for n in names):
        parser.error(f"no such file in this checkout: {', '.join(n for n in names if '/' in n)}")

    commands, tests = [], {}  # `tests` are the Rust ones: compiled together, then run
    if args.check:
        commands.append((['cargo', 'check', '--workspace', '--all-targets', '--profile', PROFILE], ROOT))
        # the web's core uses compact maps of its own (chorus-core's map.rs), so it can fail alone
        commands.append((['cargo', 'check', '-p', 'chorus-wasm', '--target', 'wasm32-unknown-unknown', '--profile', PROFILE], ROOT))
    else:
        if not named:
            import verify
            paths = [p for p in verify.changed_paths(args.since) if p in known or p.startswith(CLIENT_ROOTS)]
        tests, web, android, scripts, unmapped = select(paths, known)
        if web:
            commands.append((['npx', 'vitest', 'related', '--run', '--passWithNoTests', *web], os.path.join(ROOT, 'web')))
        if names:
            rust, web, more = by_name(names, tracked)
            for target, filters in rust.items():
                tests.setdefault(target, set()).update(filters)
            if web:
                commands.append((['npx', 'vitest', 'run', *web], os.path.join(ROOT, 'web')))
            android = sorted({*(android or ()), *(more or ())}) if (android is not None or more) else None
            if not rust and not web and not more:
                print(f"no test is named like {', '.join(names)}")
                return 1
        if android is not None:
            gradle = os.path.join(ROOT, 'android', 'gradlew.bat' if os.name == 'nt' else 'gradlew')
            import verify
            # what the JVM tests cannot see: their Java takes patterns that Android's regex engine refuses
            commands.append(([sys.executable, '-m', 'unittest', 'test_kotlin_regex'], os.path.join(ROOT, 'scripts')))
            commands.append((verify.ffi_build(PROFILE), ROOT))
            classes = [a for name in android for a in ('--tests', f'*.{name}')]
            task = [':app:testDebugUnitTest', *classes] if classes else [':app:compileDebugKotlin']
            commands.append(([gradle, *task, '-Pchorus.devVersion=true', '--console=plain'], os.path.join(ROOT, 'android')))
        if scripts:
            commands.append(([sys.executable, '-m', 'unittest', 'discover', '-s', 'scripts', '-p', 'test_*.py'], ROOT))
        if unmapped:
            print(f"not covered here, only by verify.py: {', '.join(unmapped[:8])}{' …' if len(unmapped) > 8 else ''}")
        if not commands and not tests:
            print('nothing to test: no changed file has tests of its own')
            return 0
    if args.list:
        for (crate, target), filters in sorted(tests.items()):
            print(f"{crate} {target} {' '.join(sorted(filters))}".rstrip())
        for cmd, _ in commands:
            print(' '.join(cmd))
        return 0

    buildenv.apply()
    os.environ['CHORUS_FFI_PROFILE'] = PROFILE
    log = steps.new_log('t.log')
    with machine.place():
        codes = run_rust(tests, log, args.verbose) if tests else []
        codes += [run(cmd + machine.gradle_args() if 'gradlew' in cmd[0] else cmd, cwd, log, args.verbose)
                  for cmd, cwd in commands]
    if not args.verbose:
        print(f'log: {log}')
    print(passes.reminder())
    return max(codes)


if __name__ == '__main__':
    sys.exit(main())
