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
commit. Each name is checked against the built workspace test list first, so a renamed test fails the
run instead of silently leaving the list. The load-sensitive tests (LOAD_SENSITIVE_TESTS) are treated
the same way: skipped by default, run by --perf alone, under the same name check. Before the timed
loop starts, --perf runs the first selected timing test once untimed and discards its result so the
binaries, page cache and CPU frequency are warm.

It also runs scripts/api-check.py (docs/API.md documents every route).

Run it in full, with --android, before a deploy, and with --perf too (AGENTS.md).

Exits non-zero on the first failure and prints the command that failed, then what each step took.
"""
import concurrent.futures
import json
import os
import re
import shutil
import subprocess
import sys
import threading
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
# exactly one test; every compiled binary's `--list` is checked first so a rename fails instead of drifting.
# Ratio-based scale tests (search_scale, activity_scale, authors_scale, notifier_scale) stay in the
# default run: they assert shapes and relative cost, not an absolute number of milliseconds.
TIMING_TESTS = (
    # server: first-screen search, catch-up, settle, drain and blob-streaming budgets
    'sparse_current_view_50k_first_screen_stays_within_budget',
    'sparse_current_view_50k_first_screen_with_remaps_stays_within_budget',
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

# Run heaviest binaries first so workers stay balanced instead of tailing on `storage`.
RUST_PRIORITY = {
    'storage': 0,
    'access_differential': 1,
    'api': 2,
    'suite': 3,
    'chorus_server': 4,
    'identity': 5,
    'sync': 6,
}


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
TIMES_LOCK = threading.Lock()
PRINT_LOCK = threading.Lock()


def record_time(seconds, label):
    with TIMES_LOCK:
        TIMES.append((seconds, label))


def timings(wall_seconds=None):
    with PRINT_LOCK:
        print('\nTime by step:')
        with TIMES_LOCK:
            for seconds, cmd in TIMES:
                print(f'{seconds:6.0f}s  {cmd[:90]}')
            step_sum = sum(t for t, _ in TIMES)
        if wall_seconds is not None:
            print(f'{wall_seconds:6.0f}s  wall-clock total ({step_sum:.0f}s step sum)')
        else:
            print(f'{step_sum:6.0f}s  total')


def run(cmd, cwd=ROOT, env=None, label=None, buffered=False):
    shown = label or ' '.join(cmd)
    if not buffered:
        with PRINT_LOCK:
            print(f'\n▶ {shown}', flush=True)
        started = time.monotonic()
        r = subprocess.run(cmd, cwd=cwd, env={**os.environ, **(env or {})}, shell=(os.name == 'nt' and cmd[0] in ('npm', 'npx')))
        dt = time.monotonic() - started
        record_time(dt, shown)
        if r.returncode != 0:
            with PRINT_LOCK:
                print(f'\n✗ failed: {shown}', file=sys.stderr)
            timings()
            sys.exit(r.returncode)
        return
    started = time.monotonic()
    r = subprocess.run(
        cmd,
        cwd=cwd,
        env={**os.environ, **(env or {})},
        shell=(os.name == 'nt' and cmd[0] in ('npm', 'npx')),
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        text=True,
        encoding='utf-8',
        errors='replace',
    )
    dt = time.monotonic() - started
    record_time(dt, shown)
    with PRINT_LOCK:
        print(f'\n▶ {shown} ({dt:.1f}s)', flush=True)
        if r.stdout:
            print(r.stdout.rstrip(), flush=True)
    if r.returncode != 0:
        raise RuntimeError(f'failed ({r.returncode}): {shown}')


def cargo_test(profile, extra):
    """One `cargo test --workspace` step in the chosen profile, with libtest arguments in `extra`."""
    return ['cargo', 'test', '--workspace', '--profile', profile, '--', *extra]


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


def build_test_binaries(profile, env=None):
    """Compile workspace test binaries once and return their executable descriptors."""
    cmd = ['cargo', 'test', '--workspace', '--profile', profile, '--no-run', '--message-format=json']
    label = ' '.join(cmd)
    with PRINT_LOCK:
        print(f'\n▶ {label}', flush=True)
    started = time.monotonic()
    r = subprocess.run(
        cmd,
        cwd=ROOT,
        env={**os.environ, **(env or {})},
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        encoding='utf-8',
        errors='replace',
    )
    record_time(time.monotonic() - started, label)
    if r.returncode != 0:
        for line in r.stdout.splitlines():
            if not line.startswith('{'):
                continue
            try:
                msg = json.loads(line)
            except json.JSONDecodeError:
                continue
            rendered = msg.get('message', {}).get('rendered')
            if rendered:
                print(rendered, file=sys.stderr)
        if r.stderr:
            print(r.stderr[-4000:], file=sys.stderr)
        print(f'\n✗ failed: {label}', file=sys.stderr)
        timings()
        sys.exit(r.returncode)
    return parse_artifact_executables(r.stdout)


def binary_exec_env(binary, extra_env=None):
    merged = dict(extra_env or {})
    merged['CARGO_MANIFEST_DIR'] = binary['manifest_dir']
    return merged


def list_test_binaries(binaries, env=None):
    """Run `<exe> --list` across all compiled test binaries and return `{test_name: (target, binary)}`."""
    cmd_label = f'list {len(binaries)} compiled test binaries'
    with PRINT_LOCK:
        print(f'\n▶ {cmd_label}  (checking TIMING_TESTS, LOAD_SENSITIVE_TESTS)', flush=True)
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
    record_time(time.monotonic() - started, cmd_label)
    return listed


def parse_listed_tests(output):
    """Parse combined stdout+stderr of `cargo test --workspace -- --list` into `{test_name: (pkg, target_flags) | None}`."""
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


def perf_test_cmd(profile, name, target):
    """Command to run one budget/load test alone in its owning binary when known."""
    if target:
        pkg, flags = target
        return ['cargo', 'test', '-p', pkg, *flags, '--profile', profile, '--', *perf_args(name)]
    return cargo_test(profile, perf_args(name))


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
    record_time(time.monotonic() - started, f'warm-up: {" ".join(cmd)}')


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


def run_web_stage(web_dir, perf=False):
    if perf:
        # the acting reader's warm timing runs alone, under PERF, before the rest of the suite
        run(['npm', 'test', '--', 'acting-perf.test.ts'], cwd=web_dir, env={'PERF': '1'},
            label='npm test acting-perf.test.ts (PERF)')
    # The isolated perf run above already exercised the acting reader assertions.
    exclude = ['--', '--exclude', 'src/lib/acting-perf.test.ts'] if perf else []
    run(['npm', 'test', *exclude], cwd=web_dir, label='npm test')
    with concurrent.futures.ThreadPoolExecutor(max_workers=2) as pool:
        futs = [
            pool.submit(run, ['npm', 'run', 'check'], web_dir, None, 'npm run check', True),
            pool.submit(run, ['npm', 'run', 'build'], web_dir, None, 'npm run build', True),
        ]
        for f in concurrent.futures.as_completed(futs):
            f.result()
    bundle_budgets(os.path.join(web_dir, 'dist'))


def binary_sort_key(binary):
    return (RUST_PRIORITY.get(binary['name'], 50), binary['pkg'], binary['name'])


def run_rust_binaries(binaries, timing_matches, env, test_threads=4):
    skips_by_exe = {}
    for name, (_, binary) in timing_matches:
        skips_by_exe.setdefault(binary['exe'], []).append(name)

    def one(binary):
        skips = [a for name in skips_by_exe.get(binary['exe'], ()) for a in ('--skip', name)]
        args = [binary['exe'], f'--test-threads={test_threads}', *skips]
        label = f"{binary['pkg']} ({binary['name']})"
        run(args, cwd=binary['manifest_dir'], env=binary_exec_env(binary, env), label=label, buffered=True)

    ordered = sorted(binaries, key=binary_sort_key)
    max_workers = max(1, min(2, len(ordered)))
    with concurrent.futures.ThreadPoolExecutor(max_workers=max_workers) as pool:
        futs = [pool.submit(one, b) for b in ordered]
        for f in concurrent.futures.as_completed(futs):
            f.result()


def main():
    wall_start = time.monotonic()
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

    rust_binaries = []
    rust_timing = []
    rust_env = None
    rust_profile = 'gate'
    if 'rust' in stages:
        run(['cargo', 'fmt', '--all', '--check'])
        run(['cargo', 'clippy', '--workspace', '--all-targets', '--', '-D', 'warnings'])
        if quick:
            rust_profile, rust_env = 'dev', {'CHORUS_SIM_SEEDS': '50', 'PROPTEST_CASES': '64'}
        elif '--release' in sys.argv:
            rust_profile, rust_env = 'release', None
        else:
            # optimised: the convergence simulator and proptests are CPU-heavy, and speed budgets
            # only hold in optimised builds. Without release's link-time work (Cargo.toml, D-118).
            rust_profile, rust_env = 'gate', None
        rust_binaries = build_test_binaries(rust_profile, env=rust_env)
        listed = list_test_binaries(rust_binaries, env=rust_env)
        rust_timing = validate_timing_tests(listed)
        if not perf:
            # core's default feature set must build and pass on its own: a workspace-wide `cargo test`
            # unifies features across members, so a module that only exists behind `seal` can be
            # missing from the default target and nothing notices (F3 A3)
            core_skip = [a for name, (target, _) in rust_timing if target == ('chorus-core', ('--lib',)) for a in ('--skip', name)]
            run(['cargo', 'test', '-p', 'chorus-core', '--lib', '--profile', rust_profile, '--', *core_skip], env=rust_env)
            run(['cargo', 'test', '--workspace', '--doc', '--profile', rust_profile], env=rust_env)

    web = os.path.join(ROOT, 'web')
    run_web = 'web' in stages and has_node_modules(web)

    # Serial Cargo builds first so multiple `cargo` processes never contend on target/.cargo-lock.
    if run_web:
        # the shipped core: cargo wasm build, wasm-bindgen and Binaryen into web/src/lib/core/pkg (D-541)
        run(['node', 'web/build-core.mjs'])
    elif 'wasm' in stages:
        run(['cargo', 'build', '-p', 'chorus-wasm', '--target', 'wasm32-unknown-unknown', '--profile', 'wasm'])
        if shutil.which('wasm-bindgen'):
            target_dir = os.environ.get('CARGO_TARGET_DIR') or os.path.join(ROOT, 'target')
            wasm_file = os.path.join(target_dir, 'wasm32-unknown-unknown', 'wasm', 'chorus_wasm.wasm')
            pkg_dir = os.path.join(ROOT, 'web', 'src', 'lib', 'core', 'pkg')
            run(['wasm-bindgen', wasm_file, '--out-dir', pkg_dir, '--target', 'web'])

    gradlew = os.path.join(ROOT, 'android', 'gradlew.bat' if os.name == 'nt' else 'gradlew')
    if android and os.path.exists(gradlew):
        # JVM unit tests load the host debug build of chorus-ffi (core-bridge/build.gradle.kts)
        run(['cargo', 'build', '-p', 'chorus-ffi'])

    if 'rust' in stages and perf:
        # Quiet machine invariant: --perf runs each budget/load test strictly alone and in series;
        # warm up once with the first selected test (untimed) so cold startup doesn't trip it
        if rust_timing:
            first_name, (_target, first_binary) = rust_timing[0]
            run_perf_warmup(first_binary, first_name, rust_env)
        for name, (_target, binary) in rust_timing:
            run(
                perf_exe_cmd(binary, name),
                cwd=binary['manifest_dir'],
                env=binary_exec_env(binary, rust_env),
                label=f"{binary['pkg']}::{binary['name']} --exact {name}",
            )
        if run_web:
            try:
                run_web_stage(web, perf=True)
            except RuntimeError as exc:
                print(f'\n✗ {exc}', file=sys.stderr)
                timings(time.monotonic() - wall_start)
                sys.exit(1)
        elif 'web' in stages and os.path.isdir(web):
            print('\n(web: skipped — run `npm ci` in web/ first)')
    else:
        try:
            if rust_binaries:
                run_rust_binaries(rust_binaries, rust_timing, rust_env)
            if run_web:
                run_web_stage(web, perf=perf)
            elif 'web' in stages and os.path.isdir(web):
                print('\n(web: skipped — run `npm ci` in web/ first)')
        except RuntimeError as exc:
            print(f'\n✗ {exc}', file=sys.stderr)
            timings(time.monotonic() - wall_start)
            sys.exit(1)

    if android and os.path.exists(gradlew):
        env = {'PERF': '1'} if perf else {}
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

    timings(time.monotonic() - wall_start)
    print('\n✓ verify passed')


if __name__ == '__main__':
    if shutil.which('cargo') is None:
        sys.exit('cargo not found')
    main()
