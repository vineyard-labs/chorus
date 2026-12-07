#!/usr/bin/env python3
"""The nightly run of the access differential test (docs/ACCESS.md §6.1, §6.2).

    python scripts/access-nightly.py                 # today's date seed, 150 cases
    python scripts/access-nightly.py --seed 20261128 --cases 120
    python scripts/access-nightly.py --dry-run       # print the command and the seed only

It runs `access_differential` in `--profile gate` with a date seed (YYYYMMDD) instead of the fixed
`ACCESS_SEED` the gate uses, and at least 100 cases (the default is 150), so every night samples
different worlds. It prints the seed first: a failure is replayed with the same seed and case count
(`ACCESS_SEED=<seed> ACCESS_CASES=<n> cargo test -p chorus-server --profile gate --test
access_differential`), and proptest also records it in
`crates/chorus-server/tests/access_differential.proptest-regressions`. With a non-default seed the
test skips its stale-drift check (that is the fixed seed's contract); unlisted differences and
leaks still fail.

It is not wired to any scheduler: the owner decides when it runs. It exits with the test's code.
Run it from the repository root after dot-sourcing the machine's env script (CARGO_TARGET_DIR).
"""
import argparse
import datetime
import os
import subprocess
import sys

MIN_CASES = 100  # ACCESS.md §6.2: nightly never below 100


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument('--seed', type=int, default=None, help='seed (default: today as YYYYMMDD, UTC)')
    ap.add_argument('--cases', type=int, default=150, help=f'cases (default 150, at least {MIN_CASES})')
    ap.add_argument('--dry-run', action='store_true', help='print the command and exit')
    args = ap.parse_args()

    seed = args.seed if args.seed is not None else int(datetime.datetime.now(datetime.timezone.utc).strftime('%Y%m%d'))
    cases = max(args.cases, MIN_CASES)
    root = os.path.normpath(os.path.join(os.path.dirname(os.path.abspath(__file__)), '..'))
    cmd = ['cargo', 'test', '-p', 'chorus-server', '--profile', 'gate', '--test', 'access_differential',
           '--', '--nocapture', 'access_differential_matches_reference']
    env = dict(os.environ, ACCESS_SEED=str(seed), ACCESS_CASES=str(cases))
    print(f'access-nightly: ACCESS_SEED={seed} ACCESS_CASES={cases}', flush=True)
    print('access-nightly: ' + ' '.join(cmd), flush=True)
    if args.dry_run:
        return 0
    code = subprocess.call(cmd, cwd=root, env=env)
    print(f'access-nightly: seed={seed} cases={cases} exit={code}', flush=True)
    return code


if __name__ == '__main__':
    sys.exit(main())
