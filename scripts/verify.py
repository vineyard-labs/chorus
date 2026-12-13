#!/usr/bin/env python3
"""Everything that must pass before a commit (AGENTS.md).

    python scripts/verify.py            # rust + web (if web/node_modules exists)
    python scripts/verify.py --quick    # skip the long simulator/proptest runs (debug build)
    python scripts/verify.py --android  # also gradle lint + unit tests (needs JDK 17 + SDK)
    python scripts/verify.py --changed  # only the stages what changed since main can affect (D-118)
    python scripts/verify.py --changed=REF  # the same, since REF
    python scripts/verify.py --release  # the Rust tests on the shipping profile (10-15 min after a change)
    python scripts/verify.py --perf     # the Rust test stage runs ONLY the budget and load-sensitive tests,
                                        # each alone and in series (merges and deploys; gate -Perf)

The wall-clock budget tests (TIMING_TESTS) are skipped by every other run: their numbers hold only
on a quiet machine, so another checkout compiling fails them without saying anything about the
commit. Each name is checked against `cargo test -- --list` first, so a renamed test fails the run
instead of silently leaving the list. The load-sensitive tests (LOAD_SENSITIVE_TESTS) are treated
the same way: skipped by default, run by --perf alone, under the same name check.

It also runs scripts/api-check.py (docs/API.md documents every route).

Run it in full, with --android, before a deploy, and with --perf too (AGENTS.md).

Exits non-zero on the first failure and prints the command that failed, then what each step took.
"""
import os
import shutil
import subprocess
import sys
import time

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..'))

# What a change under each path can affect (D-118). Clients reach the server over HTTP, so a server
# change can't break their tests, and no tree's tests read another's files. Core reaches the clients
# through wasm and FFI and fixtures are the cross-language contract, so those run everything, as
# does any path not listed here. The quick checks at the start always run (they read docs/ too).
EVERYTHING = {'rust', 'wasm', 'web', 'android', 'editor'}
SCOPES = (
    ('docs/', set()),
    ('crates/chorus-server/', {'rust'}),
    ('web/', {'web'}),
    ('android/', {'android'}),
    ('tools/pluralspec-editor/', {'editor'}),
)
DOCS = {'AGENTS.md', 'CLAUDE.md', 'LICENSE', 'PRODUCT.md', 'PROGRESS.md', 'README.md'}

# Wall-clock budget tests (SPEC §9): they hold only on a quiet machine, so the default run skips
# them and --perf runs only them, one at a time. Each entry is a test function name and must match
# exactly one test; `cargo test -- --list` is checked first so a rename fails instead of drifting.
# Ratio-based scale tests (search_scale, activity_scale, authors_scale, notifier_scale) stay in the
# default run: they assert shapes and relative cost, not an absolute number of milliseconds.
TIMING_TESTS = (
    # server: first-screen search, catch-up, settle, drain and blob-streaming budgets
    'sparse_current_view_50k_first_screen_stays_within_budget',
    'shared_space_catch_up_budget',
    'sync_budgets',
    'a_stalled_device_is_closed_at_its_queue_bound_and_catches_up_in_order',
    'settle_waits_for_inbound_with_empty_outboxes',
    'a_client_that_disappears_during_drain_is_torn_down',
    'deep_chain_32_hot_paths_stay_bounded',
    'the_identity_bench_meets_its_budgets',
    'a_read_answers_while_a_large_upload_is_being_hashed',
    'a_write_answers_while_a_large_upload_is_being_hashed',
    'two_requests_for_one_upload_do_not_interleave',
    'the_configured_timeout_is_the_one_every_transport_obeys',
    # core: body, front-system and 10k-switch folds, 500-member resolve
    'current_and_live_append_budgets',
    'large_graph_budget',
    'ten_thousand_own_switches',
    'ten_thousand_followed_switches',
    'resolve_500_members',
)

# Load-sensitive tests: no millisecond budget of their own, but a fixed wall-clock wait inside them
# that a machine busy with another checkout's compile outruns, so they fail for the load, not the
# commit (each passes alone). Skipped by default and run by --perf alone, like TIMING_TESTS, under
# the same name check (an entry must match exactly one test).
LOAD_SENSITIVE_TESTS = (
    # tests/chaos.rs `chaos`: the world's setup settles for a fixed time, then asserts
    # "A's other device has the ack"
    'chaos',
    # blobs.rs `blobs::tests`: the sweep cursor under a page of in-flight uploads (full-gate-only)
    'a_page_of_uploads_in_flight_does_not_reset_the_sweep',
)


def stages_for(paths):
    stages = set()
    for path in paths:
        if path in DOCS:
            continue
        for prefix, scope in SCOPES:
            if path.startswith(prefix):
                stages |= scope
                break
        else:
            return set(EVERYTHING)
    return stages


def changed_paths(base):
    """Everything that differs from where this branch left [base], committed or not."""
    def git(*args):
        return subprocess.run(['git', *args], cwd=ROOT, capture_output=True, text=True, encoding='utf-8', check=True).stdout
    fork = git('merge-base', 'HEAD', base).strip()
    # --no-renames: a file moved out of a path has to count against that path as well
    return sorted(set(filter(None, (git('diff', '--name-only', '--no-renames', fork) + git('ls-files', '--others', '--exclude-standard')).split('\n'))))


TIMES = []


def timings():
    print('\nTime by step:')
    for seconds, cmd in TIMES:
        print(f'{seconds:6.0f}s  {cmd[:90]}')
    print(f'{sum(t for t, _ in TIMES):6.0f}s  total')


def run(cmd, cwd=ROOT, env=None):
    print(f'\n▶ {" ".join(cmd)}', flush=True)
    started = time.monotonic()
    r = subprocess.run(cmd, cwd=cwd, env={**os.environ, **(env or {})}, shell=(os.name == 'nt' and cmd[0] in ('npm', 'npx')))
    TIMES.append((time.monotonic() - started, ' '.join(cmd)))
    if r.returncode != 0:
        print(f'\n✗ failed: {" ".join(cmd)}', file=sys.stderr)
        timings()
        sys.exit(r.returncode)


def cargo_test(profile, extra):
    """One `cargo test --workspace` step in the chosen profile, with libtest arguments in `extra`."""
    return ['cargo', 'test', '--workspace', '--profile', profile, '--', *extra]


def listed_tests(profile):
    """The test names cargo would run and their owning `(package, target_flags)`, so both test
    lists are checked against the real names and `--perf` can launch one binary per test."""
    cmd = ['cargo', 'test', '--workspace', '--profile', profile, '--', '--list']
    print(f'\n▶ {" ".join(cmd)}  (checking TIMING_TESTS, LOAD_SENSITIVE_TESTS)', flush=True)
    started = time.monotonic()
    r = subprocess.run(cmd, cwd=ROOT, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding='utf-8', errors='replace')
    TIMES.append((time.monotonic() - started, ' '.join(cmd)))
    if r.returncode != 0:
        print(r.stdout[-6000:], file=sys.stderr)
        print(f'\n✗ failed: {" ".join(cmd)}', file=sys.stderr)
        timings()
        sys.exit(r.returncode)
    return parse_listed_tests(r.stdout)


def parse_listed_tests(output):
    """Parse combined stdout+stderr of `cargo test --workspace -- --list` into `{test_name: (pkg, target_flags) | None}`."""
    import re
    targets = {}
    current_pkg = None
    current_target = None
    running_re = re.compile(r'^\s*Running\s+(?:unittests\s+)?(\S+)\s+\((.+)\)\s*$')
    for line in output.splitlines():
        if line.lstrip().startswith('Doc-tests '):
            current_target = None
            continue
        m = running_re.match(line)
        if m:
            rel = m.group(1).replace('\\', '/')
            exe = os.path.basename(m.group(2))
            stem = exe[:-4] if exe.endswith('.exe') else exe
            crate_ident = re.sub(r'-[0-9a-f]{16}$', '', stem)
            if rel == 'src/lib.rs':
                current_pkg = crate_ident.replace('_', '-')
                current_target = ('--lib',)
            elif rel == 'src/main.rs':
                pkg = current_pkg or crate_ident.replace('_', '-')
                current_pkg = pkg
                current_target = ('--bin', crate_ident.replace('_', '-'))
            elif rel.startswith('tests/'):
                sub = rel[len('tests/'):]
                test_name = sub[:-len('/main.rs')] if sub.endswith('/main.rs') else os.path.splitext(sub)[0]
                current_target = ('--test', test_name) if current_pkg else None
            elif current_pkg:
                bin_name = os.path.splitext(os.path.basename(rel))[0]
                current_target = ('--bin', bin_name)
            else:
                current_target = None
            continue
        name, _, kind = line.partition(': ')
        if kind.strip() in ('test', 'bench') and name.strip():
            targets[name.strip()] = (current_pkg, current_target) if (current_pkg and current_target) else None
    return targets


def timing_tests(profile):
    """Fails on a stale or ambiguous TIMING_TESTS or LOAD_SENSITIVE_TESTS entry; returns
    `[(full_name, (pkg, target_flags) | None)]` in list order."""
    listed = listed_tests(profile)
    names = set(listed)
    hits, stale = {}, []
    for entry in (*TIMING_TESTS, *LOAD_SENSITIVE_TESTS):
        found = sorted(n for n in names if entry in n)
        if not found:
            stale.append(entry)
        else:
            hits[entry] = found
    ambiguous = {e: f for e, f in hits.items() if len(f) > 1}
    if stale or ambiguous:
        for entry in stale:
            print(f'\n✗ {list_of(entry)} names no test: {entry} (renamed or removed; update scripts/verify.py)', file=sys.stderr)
        for entry, found in ambiguous.items():
            print(f'\n✗ {list_of(entry)} matches more than one test: {entry} -> {found}; make it unique', file=sys.stderr)
        timings()
        sys.exit(1)
    return [(f, listed[f]) for e in (*TIMING_TESTS, *LOAD_SENSITIVE_TESTS) for f in hits[e]]


def perf_test_cmd(profile, name, target):
    """Command to run one budget/load test alone in its owning binary when known."""
    if target:
        pkg, flags = target
        return ['cargo', 'test', '-p', pkg, *flags, '--profile', profile, '--', '--exact', '--nocapture', name]
    return cargo_test(profile, ['--exact', '--nocapture', name])


def list_of(entry):
    """Which list an entry belongs to, for the stale/ambiguous message."""
    return 'TIMING_TESTS' if entry in TIMING_TESTS else 'LOAD_SENSITIVE_TESTS'


# D-108 set 500 KB; D-524 (owner, 2026-12-12) raised it so the identity tools ship in the one core.
WASM_BUDGET_KB = 560


def bundle_budgets(dist):
    """SPEC §9: the JS that opens the app ≤ 300 KB gz (D-116, D-156), wasm ≤ 560 KB gz (D-108, D-524).

    The opening JS is index.html's script and everything it imports statically, followed through the
    chunks; screens behind `import()` (web/src/lib/lazy-screens.ts) are fetched later and only counted
    in the total, which is printed so its growth stays visible."""
    import gzip
    import json
    import re
    assets = os.path.join(dist, 'assets')
    sizes, sources = {}, {}
    for name in os.listdir(assets):
        with open(os.path.join(assets, name), 'rb') as f:
            data = f.read()
        if name.endswith(('.js', '.wasm')):
            sizes[name] = len(gzip.compress(data, 9))
        if name.endswith('.js'):
            sources[name] = data.decode('utf-8')
    with open(os.path.join(dist, 'index.html'), encoding='utf-8') as f:
        todo = re.findall(r'<script[^>]+src="/assets/([^"]+\.js)"', f.read())
    if not todo:
        print('\n✗ failed: index.html names no script', file=sys.stderr)
        sys.exit(1)
    opening = set()
    while todo:
        name = todo.pop()
        if name in opening or name not in sources:
            continue
        opening.add(name)
        # `import … from"./x.js"` and `import"./x.js"`; a lazy `import("./x.js")` has a bracket and is left out
        todo += re.findall(r'(?:\bfrom|\bimport)\s*["\']\./([^"\']+\.js)["\']', sources[name])
    js = sum(sizes[name] for name in opening)
    total = sum(size for name, size in sizes.items() if name.endswith('.js'))
    wasm = sum(size for name, size in sizes.items() if name.endswith('.wasm'))
    print(f'\nbundle: opening JS {js / 1024:.0f} KB gz (≤ 300) in {len(opening)} of {len(sources)} files, '
          f'all JS {total / 1024:.0f} KB gz, wasm {wasm / 1024:.0f} KB gz (≤ {WASM_BUDGET_KB})')
    if js > 300 * 1024 or wasm > WASM_BUDGET_KB * 1024:
        print('\n✗ failed: SPEC §9 bundle budget', file=sys.stderr)
        sys.exit(1)
    # the service worker's addAll takes every file it names or none, so a name with no file stops the app updating
    with open(os.path.join(dist, 'sw.js'), encoding='utf-8') as f:
        named = json.loads(re.search(r'^const ASSETS = (.*);$', f.read(), re.M).group(1))
    missing = [a for a in named if a != '/' and not os.path.exists(os.path.join(dist, a.lstrip('/')))]
    if missing:
        print(f'\n✗ failed: sw.js precaches files the build did not write: {missing}', file=sys.stderr)
        sys.exit(1)


def has_node_modules(pkg_dir):
    nm = os.path.join(pkg_dir, 'node_modules')
    return os.path.isdir(nm) and bool(os.listdir(nm))


def main():
    # ▶ and ✓ crash a Windows console codepage when the output goes through a pipe
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, 'reconfigure'):
            stream.reconfigure(encoding='utf-8')
    # the owner's C: is nearly full: build on F: there unless told otherwise (NOTES, PROGRESS)
    roomy = r'F:\DunBuild\chorus-target'
    if os.name == 'nt' and 'CARGO_TARGET_DIR' not in os.environ and os.path.isdir(roomy):
        os.environ['CARGO_TARGET_DIR'] = roomy
    quick = '--quick' in sys.argv
    android = '--android' in sys.argv
    perf = '--perf' in sys.argv
    stages = set(EVERYTHING)
    # The bare flag defaults to main. A following option belongs to the gate, not the revision.
    changed = None
    if '--changed' in sys.argv:
        at = sys.argv.index('--changed')
        changed = '--changed='
        if at + 1 < len(sys.argv) and not sys.argv[at + 1].startswith('-'):
            changed = '--changed=' + sys.argv[at + 1]
    if changed is None:
        changed = next((a for a in sys.argv if a.startswith('--changed=')), None)
    if changed:
        base = changed.partition('=')[2] or 'main'
        paths = changed_paths(base)
        stages = stages_for(paths)
        # what changed decides: a change to the Android app is never passed without its tests
        android = 'android' in stages
        print(f'{len(paths)} files changed since {base}: {", ".join(sorted(stages)) or "quick checks only"}', flush=True)

    if shutil.which('node'):
        run(['node', 'scripts/gen-tokens.mjs', '--check'])
        editor = os.path.join(ROOT, 'tools', 'pluralspec-editor')
        if 'editor' in stages and has_node_modules(editor):
            run(['npm', 'test'], cwd=editor)
    run([sys.executable, 'scripts/decisions-index.py', '--check'])
    run([sys.executable, 'scripts/projection-check.py'])
    run([sys.executable, 'scripts/api-check.py'])
    # this script's own tests (its argument parsing, scripts/test_verify.py): cheap, so every run
    run([sys.executable, '-m', 'unittest', 'discover', '-s', 'scripts', '-p', 'test_*.py'])
    if 'rust' in stages:
        run(['cargo', 'fmt', '--all', '--check'])
        run(['cargo', 'clippy', '--workspace', '--all-targets', '--', '-D', 'warnings'])
        if quick:
            profile, env = 'dev', {'CHORUS_SIM_SEEDS': '50', 'PROPTEST_CASES': '64'}
        elif '--release' in sys.argv:
            profile, env = 'release', None
        else:
            # optimised: the convergence simulator and proptests are CPU-heavy, and speed budgets
            # only hold in optimised builds. Without release's link-time work (Cargo.toml, D-118).
            profile, env = 'gate', None
        timing = timing_tests(profile)
        if perf:
            # only the budget and load-sensitive tests, each alone and in series (merges, deploys)
            for name, target in timing:
                run(perf_test_cmd(profile, name, target), env=env)
        else:
            # core's default feature set must build and pass on its own: a workspace-wide `cargo test`
            # unifies features across members, so a module that only exists behind `seal` can be
            # missing from the default target and nothing notices (F3 A3)
            core_skip = [a for name, target in timing if target == ('chorus-core', ('--lib',)) for a in ('--skip', name)]
            run(['cargo', 'test', '-p', 'chorus-core', '--lib', '--profile', profile, '--', *core_skip], env=env)
            # both lists are skipped: they fail for another checkout's compile, not the commit
            skip = [a for name, _ in timing for a in ('--skip', name)]
            run(cargo_test(profile, skip), env=env)
    if 'wasm' in stages:
        run(['cargo', 'build', '-p', 'chorus-wasm', '--target', 'wasm32-unknown-unknown', '--profile', 'wasm'])
        if shutil.which('wasm-bindgen'):
            target_dir = os.environ.get('CARGO_TARGET_DIR') or os.path.join(ROOT, 'target')
            wasm_file = os.path.join(target_dir, 'wasm32-unknown-unknown', 'wasm', 'chorus_wasm.wasm')
            pkg_dir = os.path.join(ROOT, 'web', 'src', 'lib', 'core', 'pkg')
            run(['wasm-bindgen', wasm_file, '--out-dir', pkg_dir, '--target', 'web'])

    web = os.path.join(ROOT, 'web')
    if 'web' not in stages:
        pass
    elif has_node_modules(web):
        run(['npm', 'run', 'check'], cwd=web)
        run(['npm', 'test'], cwd=web)
        run(['npm', 'run', 'build'], cwd=web)
        bundle_budgets(os.path.join(web, 'dist'))
    elif os.path.isdir(web):
        print('\n(web: skipped — run `npm ci` in web/ first)')

    gradlew = os.path.join(ROOT, 'android', 'gradlew.bat' if os.name == 'nt' else 'gradlew')
    if android and os.path.exists(gradlew):
        # JVM unit tests load the host debug build of chorus-ffi (core-bridge/build.gradle.kts)
        run(['cargo', 'build', '-p', 'chorus-ffi'])
        env = {}
        jbr = r'C:\Program Files\Android\Android Studio\jbr'
        if os.name == 'nt' and os.path.isdir(jbr):
            env['JAVA_HOME'] = jbr
        if os.name == 'nt' and os.path.isdir(r'F:\DunBuild\gradle'):
            env['GRADLE_USER_HOME'] = r'F:\DunBuild\gradle'
        gradle_args = [gradlew, ':app:lintDebug', 'testDebugUnitTest', '-Pchorus.devVersion=true', '--console=plain']
        if '--offline' in sys.argv:
            gradle_args.append('--offline')
        run(gradle_args, cwd=os.path.join(ROOT, 'android'), env=env)
    elif android:
        print('\n(android: no gradlew yet)')

    timings()
    print('\n✓ verify passed')


if __name__ == '__main__':
    if shutil.which('cargo') is None:
        sys.exit('cargo not found')
    main()
