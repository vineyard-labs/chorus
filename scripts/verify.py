#!/usr/bin/env python3
"""The whole check of a task or a batch, not of a commit (AGENTS.md, "When to run what").

    python scripts/verify.py            # rust + web (if web/node_modules exists)
    python scripts/verify.py --quick    # skip the long simulator/proptest runs (debug build)
    python scripts/verify.py --android  # also gradle lint + unit tests (needs JDK 17 + SDK)
    python scripts/verify.py --changed  # the end of a task: only the stages that what changed since the last run
                                        # that passed here can affect (D-118, D-563), on the edit loop's build
    python scripts/verify.py --changed=REF  # the same, since REF
    python scripts/verify.py --release  # the Rust tests on the shipping profile (10-15 min after a change)
    python scripts/verify.py --perf     # ONLY the budget and load-sensitive tests, each alone and in series, as a
                                        # second run after a normal one (merges and deploys; gate -Perf)

The wall-clock budget tests (TIMING_TESTS) are skipped by every other run: their numbers hold only
on a quiet machine, so another checkout compiling fails them without saying anything about the
commit. Each name is checked against the built workspace test list first, so a renamed test fails the
run instead of silently leaving the list. The load-sensitive tests (LOAD_SENSITIVE_TESTS) are treated
the same way: skipped by default, run by --perf alone, under the same name check. Before the timed
loop starts, --perf runs the first selected timing test once untimed and discards its result so the
binaries, page cache and CPU frequency are warm.

It also runs scripts/api-check.py (docs/API.md documents every route).

Run it in full, with --android, before a deploy, and with --perf too (AGENTS.md).

A failed step does not stop the run: everything that can still run does, so one run reports every failure
(--fail-fast stops at the first). The source scans (tests/guards and the choke points) run before the long
suites. The screen shows one line a step and the failures; the log named at the end has everything.
While iterating, `python scripts/t.py` runs only the tests of the files being changed.
"""
import concurrent.futures
import contextlib
import json
import os
import re
import shutil
import subprocess
import sys
import threading
import time

import buildenv
import machine
import passes
import steps

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..'))

# What a change under each path can affect (D-118). Clients reach the server over HTTP, so a server
# change can't break their tests, but some server tests scan client sources. Core reaches the clients
# through wasm and FFI and fixtures are the cross-language contract, so those run everything, as
# does any path not listed here. The quick checks at the start always run (they read docs/ too).
EVERYTHING = {'rust', 'wasm', 'web', 'android', 'editor'}
SCOPES = (
    ('docs/', set()),
    ('crates/chorus-server/', {'rust'}),
    ('web/', {'web', 'guards'}),
    ('android/', {'android', 'guards'}),
    ('tools/pluralspec-editor/', {'editor'}),
)
DOCS = {'AGENTS.md', 'CLAUDE.md', 'LICENSE', 'PRODUCT.md', 'PROGRESS.md', 'README.md'}

# Wall-clock budget tests (SPEC §9): they hold only on a quiet machine, so the default run skips
# them and --perf runs only them, one at a time. Each entry is a test function name and must match
# exactly one test; every compiled binary's `--list` is checked first so a rename fails instead of drifting.
# Ratio-based scale tests (search_scale, activity_scale, authors_scale, notifier_scale) stay in the
# default run: they assert shapes and relative cost, not an absolute number of milliseconds.
TIMING_TESTS = (
    # server: first-screen search, catch-up, settle, drain and blob-streaming budgets
    'sparse_current_view_50k_first_screen_stays_within_budget',
    'sparse_current_view_50k_first_screen_with_remaps_stays_within_budget',
    'shared_space_catch_up_budget',
    'sync_budgets',
    'remap_share_read_settle_and_ingest_budgets',
    'switch_rebuild_budget',
    'a_stalled_device_is_closed_at_its_queue_bound_and_catches_up_in_order',
    'settle_waits_for_inbound_with_empty_outboxes',
    'a_client_that_disappears_during_drain_is_torn_down',
    'deep_chain_32_hot_paths_stay_bounded',
    'the_identity_bench_meets_its_budgets',
    'a_read_answers_while_a_large_upload_is_being_hashed',
    'a_write_answers_while_a_large_upload_is_being_hashed',
    'two_requests_for_one_upload_do_not_interleave',
    'the_configured_timeout_is_the_one_every_transport_obeys',
    # core: body, front-system and 10k-switch folds, 500-member resolve, preview budgets
    'current_and_live_append_budgets',
    'large_graph_budget',
    'ten_thousand_own_switches',
    'ten_thousand_followed_switches',
    'resolve_500_members',
    'preview_conditional_budget',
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

# The source scans answer in seconds, so they go first; then the binaries by how long they take (2026-12-28), so
# that neither of the two workers is left with a long one at the end.
RUST_PRIORITY = {
    'guards': 0,
    'access_choke_point': 1,
    'access_callers': 2,
    'identity': 10,
    'sync': 11,
    'storage': 12,
    'chorus_server': 13,
    'api': 14,
    'access_differential': 15,
    'suite': 16,
}


# Server integration tests that read client files. access_callers scans only server/src.
CLIENT_SCANS = {
    'guards': '',
    'access_choke_point': '',
    'sync': 'version_gate::relationship_warning_ownership::',
}


def run_client_scans(profile, env):
    machine.take_share()
    for name_filter in dict.fromkeys(CLIENT_SCANS.values()):
        targets = [arg for name, prefix in CLIENT_SCANS.items() if prefix == name_filter for arg in ('--test', name)]
        cmd = ['cargo', 'test', '--workspace', '--profile', profile, *targets]
        run(cmd + (['--', name_filter] if name_filter else []), env=env)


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
    if 'rust' in stages:
        stages.discard('guards')  # already in the full Rust run
    return stages


def changed_paths(base):
    """Everything that differs from where this branch left [base], committed or not."""
    def git(*args):
        return subprocess.run(['git', *args], cwd=ROOT, capture_output=True, text=True, encoding='utf-8', check=True).stdout
    fork = git('merge-base', 'HEAD', base).strip()
    # --no-renames: a file moved out of a path has to count against that path as well
    return sorted(set(filter(None, (git('diff', '--name-only', '--no-renames', fork) + git('ls-files', '--others', '--exclude-standard')).split('\n'))))


TIMES = []
FAILED = []
PRINT_LOCK = threading.Lock()
LOG = None
FAIL_FAST = False


def timings(wall_seconds=None):
    with PRINT_LOCK:
        print('\nTime by step:')
        for seconds, cmd in TIMES:
            print(f'{seconds:6.0f}s  {cmd[:90]}')
        if wall_seconds is not None:
            print(f'{wall_seconds:6.0f}s  wall-clock total')


def fail(label):
    """Record a failed step; under --fail-fast, end the run here."""
    FAILED.append(label)
    if FAIL_FAST:
        finish()


def finish(wall_seconds=None):
    """The last lines of a run: what each step took, what failed, and where the whole output is."""
    timings(wall_seconds)
    if LOG:
        print(f'log: {LOG}')
    if FAILED:
        print('\n✗ failed:\n' + '\n'.join(f'    {label}' for label in FAILED), file=sys.stderr, flush=True)
        os._exit(1) if threading.current_thread() is not threading.main_thread() else sys.exit(1)
    print('\n✓ verify passed', flush=True)


def run(cmd, cwd=ROOT, env=None, label=None, show=False):
    """One step. Returns whether it passed. [show] prints its output even then (measurements)."""
    shown = label or ' '.join(cmd)
    code, output, seconds = steps.execute(cmd, cwd, env, LOG)
    TIMES.append((seconds, shown))
    passed = steps.passed_count(output)
    with PRINT_LOCK:
        print(f"{'✓' if code == 0 else '✗'} {seconds:5.1f}s  {shown}{'' if passed is None else f'  ({passed} passed)'}", flush=True)
        if code:
            print('\n'.join('    ' + line for line in steps.failure_lines(output)), flush=True)
        elif show:
            print(output.rstrip(), flush=True)
    if code:
        fail(shown)
    return code == 0


def parse_package_name(package_id, manifest_dir):
    tail = package_id.rsplit('/', 1)[-1] if '/' in package_id else package_id.split(' ', 1)[0]
    name = tail.split('#', 1)[0].split('@', 1)[0]
    return name or os.path.basename(manifest_dir)


def target_spec_from_json(pkg, target):
    kinds = target.get('kind', ())
    name = target.get('name', pkg)
    if any(k in kinds for k in ('lib', 'rlib', 'cdylib', 'proc-macro')):
        return (pkg, ('--lib',)), 'lib'
    if 'test' in kinds:
        return (pkg, ('--test', name)), name
    if 'bin' in kinds:
        return (pkg, ('--bin', name)), name
    if 'bench' in kinds:
        return (pkg, ('--bench', name)), name
    if 'example' in kinds:
        return (pkg, ('--example', name)), name
    return None, name


def parse_artifact_executables(output):
    """Parse `cargo test --no-run --message-format=json` output into unique test binary dicts."""
    found = []
    seen = set()
    for line in output.splitlines():
        if not line.startswith('{'):
            continue
        try:
            msg = json.loads(line)
        except json.JSONDecodeError:
            continue
        if msg.get('reason') != 'compiler-artifact':
            continue
        if not msg.get('profile', {}).get('test'):
            continue
        exe = msg.get('executable')
        if not exe or exe in seen:
            continue
        seen.add(exe)
        manifest_path = msg.get('manifest_path', '')
        manifest_dir = os.path.dirname(manifest_path) if manifest_path else ROOT
        pkg = parse_package_name(msg.get('package_id', ''), manifest_dir)
        target = msg.get('target', {})
        target_spec, short_name = target_spec_from_json(pkg, target)
        found.append({
            'pkg': pkg,
            'name': target.get('name', short_name),
            'kinds': tuple(target.get('kind', ())),
            'exe': exe,
            'manifest_dir': manifest_dir,
            'target': target_spec,
        })
    return found


def compile_tests(cmd, env=None):
    """Run a Cargo [cmd] that builds test binaries with JSON messages: `(seconds, descriptors, errors)`, the
    descriptors None when it failed."""
    started = time.monotonic()
    r = subprocess.run(cmd, cwd=ROOT, env={**os.environ, **(env or {})}, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                       text=True, encoding='utf-8', errors='replace')
    seconds = time.monotonic() - started
    if not r.returncode:
        return seconds, parse_artifact_executables(r.stdout), ''
    messages = [json.loads(line) for line in r.stdout.splitlines() if line.startswith('{')]
    rendered = [m['message']['rendered'] for m in messages if m.get('message', {}).get('level') == 'error']
    return seconds, None, '\n'.join(rendered) or r.stderr[-4000:]


def build_test_binaries(profile, env=None):
    """Compile the workspace's test binaries once: their descriptors, or None when they do not build.

    `cargo build --tests` makes the same binaries as `cargo test --no-run`, and with `--lib` also the chorus-ffi
    library that Android's JVM tests load: built on its own, that is another whole compile of chorus-core."""
    cmd = ['cargo', 'build', '--workspace', '--lib', '--bins', '--tests', '--profile', profile, '--message-format=json']
    label = ' '.join(cmd)
    seconds, binaries, errors = compile_tests(cmd, env)
    TIMES.append((seconds, label))
    print(f"{'✗' if binaries is None else '✓'} {seconds:5.1f}s  {label}", flush=True)
    if binaries is None:
        print(errors, flush=True)
        fail(label)
    return binaries


def ffi_build(profile):
    """Builds the chorus-ffi library alone for Android's JVM tests. `-p chorus-ffi` would give the shared crates other
    features than the workspace build has, and so a second copy of them all (NOTES, "Sharing the PC"); a test target,
    here the smallest, brings in the features that tests add."""
    return ['cargo', 'build', '--workspace', '--lib', '--test', 'access_fixtures', '--profile', profile]


def binary_exec_env(binary, extra_env=None):
    merged = dict(extra_env or {})
    merged['CARGO_MANIFEST_DIR'] = binary['manifest_dir']
    return merged


def list_test_binaries(binaries, env=None):
    """Run `<exe> --list` across all compiled test binaries and return `{test_name: (target, binary)}`."""
    cmd_label = f'list {len(binaries)} compiled test binaries'
    started = time.monotonic()

    def probe(binary):
        r = subprocess.run(
            [binary['exe'], '--list'],
            cwd=binary['manifest_dir'],
            env={**os.environ, **binary_exec_env(binary, env)},
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            encoding='utf-8',
            errors='replace',
        )
        return binary, r

    listed = {}
    with concurrent.futures.ThreadPoolExecutor(max_workers=min(8, max(1, len(binaries)))) as pool:
        for binary, r in pool.map(probe, binaries):
            if r.returncode != 0:
                print(r.stdout[-4000:], file=sys.stderr)
                print(f'\n✗ failed: {binary["exe"]} --list', file=sys.stderr)
                timings()
                sys.exit(r.returncode)
            for line in r.stdout.splitlines():
                name, _, kind = line.partition(': ')
                if kind.strip() in ('test', 'bench') and name.strip():
                    listed[name.strip()] = (binary['target'], binary)
    TIMES.append((time.monotonic() - started, cmd_label))
    return listed


def validate_timing_tests(listed):
    """Fail on stale or ambiguous TIMING_TESTS/LOAD_SENSITIVE_TESTS entries; return matched items."""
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


def perf_args(name):
    """libtest arguments that run one budget test. Core's benches are `#[ignore]`d so a plain
    `cargo test` never times them; without `--include-ignored` the perf pass reported them as
    ignored and passed without measuring anything (found 2026-12-15, wave-1 batch)."""
    return ['--include-ignored', '--exact', '--nocapture', name]


def perf_exe_cmd(binary, name):
    """Direct executable invocation for one budget/load test without invoking Cargo."""
    return [binary['exe'], *perf_args(name)]


def run_perf_warmup(binary, name, env=None):
    """Run one selected timing test untimed and discard its result so test binaries, OS page cache
    and CPU frequency are warm before the first measured budget test runs."""
    cmd = perf_exe_cmd(binary, name)
    with PRINT_LOCK:
        print(f'\n▶ {" ".join(cmd)}  (untimed warm-up, result discarded)', flush=True)
    started = time.monotonic()
    subprocess.run(cmd, cwd=binary['manifest_dir'], env={**os.environ, **binary_exec_env(binary, env)},
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    TIMES.append((time.monotonic() - started, f'warm-up: {" ".join(cmd)}'))


def list_of(entry):
    """Which list an entry belongs to, for the stale/ambiguous message."""
    return 'TIMING_TESTS' if entry in TIMING_TESTS else 'LOAD_SENSITIVE_TESTS'


# D-108 set 500 KB; D-524 (owner, 2026-12-12) raised it so the identity tools ship in the one core.
WASM_BUDGET_KB = 640


def bundle_budgets(dist):
    """SPEC §9: the JS that opens the app ≤ 300 KB gz (D-116, D-156), wasm ≤ 640 KB gz (D-108, D-524, D-542).

    The opening JS is index.html's script and everything it imports statically, followed through the
    chunks; screens behind `import()` (web/src/lib/lazy-screens.ts) are fetched later and only counted
    in the total, which is printed so its growth stays visible."""
    import gzip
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


# Web test files with a wall-clock budget: they assert it only under PERF, which only --perf sets
# (scripts/test_verify.py checks that the list is whole).
WEB_PERF_TESTS = ('acting-perf.test.ts', 'data.perf.test.ts', 'lineage.test.ts', 'search.test.ts')


def run_web_stage(web_dir, perf=False):
    if perf:
        # only the budgets, one file at a time: the suite, the check and the bundle belong to the normal run
        for name in WEB_PERF_TESTS:
            run(['npm', 'test', '--', name], cwd=web_dir, env={'PERF': '1'}, label=f'npm test {name} (PERF)')
        return
    run(['npm', 'test'], cwd=web_dir, label='npm test')
    with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
        check = pool.submit(run, ['npm', 'run', 'check'], web_dir, None, 'npm run check')
        built = pool.submit(run, ['npm', 'run', 'build'], web_dir, None, 'npm run build')
    check.result()
    if built.result() is not False:
        bundle_budgets(os.path.join(web_dir, 'dist'))


def binary_sort_key(binary):
    return (RUST_PRIORITY.get(binary['name'], 50), binary['pkg'], binary['name'])


def run_rust_binaries(binaries, timing_matches, env):
    # two binaries at a time share what this run may use (machine.py); the largest one often ends up alone
    test_threads = max(1, (int(os.environ.get('RUST_TEST_THREADS') or 8) + 1) // 2)
    skips_by_exe = {}
    for name, (_, binary) in timing_matches:
        skips_by_exe.setdefault(binary['exe'], []).append(name)

    def one(binary):
        skips = [a for name in skips_by_exe.get(binary['exe'], ()) for a in ('--skip', name)]
        args = [binary['exe'], f'--test-threads={test_threads}', *skips]
        label = f"{binary['pkg']} ({binary['name']})"
        run(args, cwd=binary['manifest_dir'], env=binary_exec_env(binary, env), label=label)

    ordered = sorted(binaries, key=binary_sort_key)
    max_workers = max(1, min(2, len(ordered)))
    with concurrent.futures.ThreadPoolExecutor(max_workers=max_workers) as pool:
        futs = [pool.submit(one, b) for b in ordered]
        for f in concurrent.futures.as_completed(futs):
            f.result()


LAST_PASS = 'the last pass'


def option_changed(argv):
    """The base of `--changed`, `--changed REF` or `--changed=REF`; None without it. The bare flag means the last run
    that passed in this checkout, or main; an option after it belongs to the gate, not the revision."""
    for at, arg in enumerate(argv):
        if arg == '--changed':
            following = argv[at + 1] if at + 1 < len(argv) else '-'
            return LAST_PASS if following.startswith('-') else following
        if arg.startswith('--changed='):
            return arg.partition('=')[2] or LAST_PASS
    return None


OPTIONS = {'--quick', '--android', '--changed', '--release', '--perf', '--fail-fast', '--offline'}


def option_problem(argv):
    """The first argument the gate does not know, or None: a typo must not start (or shrink) a long run."""
    for at, arg in enumerate(argv):
        revision = at > 0 and argv[at - 1] == '--changed' and not arg.startswith('-')
        if arg not in OPTIONS and not arg.startswith('--changed=') and not revision:
            return arg
    return None


def quick_checks(editor):
    """What reads only the sources and docs. Every run has them."""
    if shutil.which('node'):
        run(['node', 'scripts/gen-tokens.mjs', '--check'])
        folder = os.path.join(ROOT, 'tools', 'pluralspec-editor')
        if editor and has_node_modules(folder):
            run(['npm', 'test'], cwd=folder)
    run([sys.executable, 'scripts/decisions-index.py', '--check'])
    run([sys.executable, 'scripts/projection-check.py'])
    run([sys.executable, 'scripts/api-check.py'])
    # this script's own tests (its argument parsing, scripts/test_verify.py): cheap, so every run
    run([sys.executable, '-m', 'unittest', 'discover', '-s', 'scripts', '-p', 'test_*.py'])


ITER = 'iter'  # t.py's profile (Cargo.toml)


def rust_profile(quick):
    """The Rust tests' cargo profile and environment."""
    if quick:
        return 'dev', {'CHORUS_SIM_SEEDS': '50', 'PROPTEST_CASES': '64'}
    if '--release' in sys.argv:
        return 'release', None
    if option_changed(sys.argv) and '--perf' not in sys.argv:
        # the edit loop's build is already there, so a checkpoint compiles only what the last edit left (D-563)
        return ITER, None
    # optimised: the convergence simulator and proptests are CPU-heavy, and speed budgets only hold
    # in optimised builds. Without release's link-time work (Cargo.toml, D-118).
    return 'gate', None


def build_rust(profile, env, perf, checkpoint):
    """Lint and compile the Rust side: its test binaries and the timing tests among them."""
    if not perf:
        run(['cargo', 'fmt', '--all', '--check'])
        machine.take_share()
        run(['cargo', 'clippy', '--workspace', '--all-targets', '--profile', ITER, '--keep-going', '--', '-D', 'warnings'])
    machine.take_share()
    binaries = build_test_binaries(profile, env=env)
    if binaries is None:
        return [], []
    timing = validate_timing_tests(list_test_binaries(binaries, env=env))
    if not perf:
        # core's default feature set must build (and, in a full run, pass) on its own: a workspace-wide `cargo test`
        # unifies features across members, so a module that only exists behind `seal` can be missing
        # from the default target and nothing notices (F3 A3). What it proves is the feature set, not
        # speed, and the same tests run optimised above: so on `iter`, whose dependencies are there.
        if checkpoint:  # a type check finds the missing module; compiling core once more took 6 minutes (D-563)
            run(['cargo', 'check', '-p', 'chorus-core', '--lib', '--tests', '--profile', ITER])
        else:
            skips = [a for name, (target, _) in timing if target == ('chorus-core', ('--lib',)) for a in ('--skip', name)]
            run(['cargo', 'test', '-p', 'chorus-core', '--lib', '--profile', ITER, '--', *skips], env=env)
        run(['cargo', 'test', '--workspace', '--doc', '--profile', profile], env=env)
    return binaries, timing


def build_wasm(run_web):
    """The shared core for the web. Returns whether it built."""
    if run_web:
        # the shipped core: cargo wasm build, wasm-bindgen and Binaryen into web/src/lib/core/pkg (D-541)
        return run(['node', 'web/build-core.mjs'])
    built = run(['cargo', 'build', '-p', 'chorus-wasm', '--target', 'wasm32-unknown-unknown', '--profile', 'wasm'])
    if shutil.which('wasm-bindgen'):
        target = os.environ.get('CARGO_TARGET_DIR') or os.path.join(ROOT, 'target')
        wasm = os.path.join(target, 'wasm32-unknown-unknown', 'wasm', 'chorus_wasm.wasm')
        built = run(['wasm-bindgen', wasm, '--out-dir', os.path.join(ROOT, 'web', 'src', 'lib', 'core', 'pkg'), '--target', 'web'])
    return built


def run_perf(timing, env):
    """The budget and load-sensitive tests, each strictly alone and in series on the compiled binaries."""
    if timing:
        # warm up once with the first test (untimed) so a cold start doesn't trip it
        first_name, (_target, first_binary) = timing[0]
        run_perf_warmup(first_binary, first_name, env)
    for name, (_target, binary) in timing:
        run(perf_exe_cmd(binary, name), cwd=binary['manifest_dir'], env=binary_exec_env(binary, env),
            label=f"{binary['pkg']}::{binary['name']} --exact {name}", show=True)


GRADLE_GB = 12  # free commit under which Gradle waits for the Rust tests to end


def run_android(gradlew, perf):
    args = [gradlew, ':app:lintDebug', 'testDebugUnitTest', '--continue', '-Pchorus.devVersion=true', '--console=plain',
            *machine.gradle_args()]
    if '--offline' in sys.argv:
        args.append('--offline')
    run(args, cwd=os.path.join(ROOT, 'android'), env={'PERF': '1'} if perf else {})


def main():
    steps.utf8_output()
    if {'-h', '--help'} & set(sys.argv[1:]):
        print(__doc__)
        return
    unknown = option_problem(sys.argv[1:])
    if unknown:
        sys.exit(f'verify.py does not know {unknown!r}; see python scripts/verify.py --help')
    buildenv.apply()
    perf = '--perf' in sys.argv
    tree = passes.snapshot()
    base = option_changed(sys.argv)
    paths = None
    if base == LAST_PASS:
        paths = passes.changed_since(tree)
        if paths is None:
            base = 'main'
    if base and paths is None:
        paths = changed_paths(base)
    stages = set(EVERYTHING) if paths is None else stages_for(paths)
    if paths is not None:
        print(f'{len(paths)} files changed since {base}: {", ".join(sorted(stages)) or "quick checks only"}', flush=True)
    # reading the sources and docs needs no place on the machine
    with machine.place(gate=True, alone=perf) if stages else contextlib.nullcontext():
        check(stages, tree, base, perf)


def check(stages, tree, base, perf):
    """Run what [stages] name, and note the pass for [tree] when nothing was left out."""
    global LOG, FAIL_FAST
    wall_start = time.monotonic()
    LOG = steps.new_log('verify.log')
    FAILED.clear()
    TIMES.clear()
    FAIL_FAST = '--fail-fast' in sys.argv
    android = '--android' in sys.argv
    if base:
        # what changed decides: a change to the Android app is never passed without its tests
        android = 'android' in stages
    rust = 'rust' in stages
    web = os.path.join(ROOT, 'web')
    run_web = 'web' in stages and has_node_modules(web)
    gradlew = os.path.join(ROOT, 'android', 'gradlew.bat' if os.name == 'nt' else 'gradlew')
    if 'web' in stages and not run_web:
        print('(web: skipped — run `npm ci` in web/ first)')
    if android and not os.path.exists(gradlew):
        print('(android: no gradlew yet)')
        android = False
    whole = not perf and '--quick' not in sys.argv and all(
        ran for stage, ran in (('web', run_web), ('android', android)) if stage in stages)

    quick_checks('editor' in stages)
    # Cargo builds one after another: several at once only wait on each other's lock.
    profile, env = rust_profile('--quick' in sys.argv)
    binaries, timing = build_rust(profile, env, perf, checkpoint=profile == ITER) if rust else ([], [])
    if 'guards' in stages and not perf:
        run_client_scans(profile, env)
    # a client tested against the core of an earlier build proves nothing, so a failed build skips it
    if (run_web or 'wasm' in stages) and build_wasm(run_web) is False and run_web:
        print('(web: skipped — its core did not build)')
        run_web = False
    # JVM unit tests load the host build of chorus-ffi (core-bridge/build.gradle.kts)
    ffi_profile = profile if rust else ITER
    os.environ['CHORUS_FFI_PROFILE'] = 'debug' if ffi_profile == 'dev' else ffi_profile  # its folder's name
    if android and (not binaries if rust else run(ffi_build(ffi_profile)) is False):
        print('(android: skipped — its core did not build)')
        android = False

    if perf:
        # a quiet machine is the point: nothing overlaps
        if rust:
            run_perf(timing, env)
        if run_web:
            run_web_stage(web, perf=True)
        if android:
            run_android(gradlew, perf=True)
    else:
        machine.take_share()
        with concurrent.futures.ThreadPoolExecutor(max_workers=1) as pool:
            # Gradle is mostly one long wait: it shares the machine with the Rust tests, where there is memory for
            # its daemon, Kotlin's and theirs at once (GRADLE_GB). The web suite goes after the Rust tests,
            # because it has timings of its own (search.test.ts, 16 ms).
            beside = android and machine.free_commit_gb() > GRADLE_GB
            gradle = pool.submit(run_android, gradlew, False) if beside else None
            if binaries:
                run_rust_binaries(binaries, timing, env)
            if android and not beside:
                run_android(gradlew, False)
            if run_web:
                if gradle:
                    gradle.result()
                run_web_stage(web)
            if gradle:
                gradle.result()
    # --changed=REF says nothing about what came before REF, unless it chose every stage
    if whole and not FAILED and (base in (None, 'main', LAST_PASS) or stages == EVERYTHING):
        passes.record(tree)
    finish(time.monotonic() - wall_start)


if __name__ == '__main__':
    if shutil.which('cargo') is None:
        sys.exit('cargo not found')
    main()
