"""Running a command and saying only what matters about it: shared by verify.py and t.py.

A step's whole output goes to the log file; the screen gets one line, and the failures when it fails.
Output goes through a file, never a pipe: a Gradle daemon inherits a pipe and would hold it open.
"""
import os
import re
import subprocess
import sys
import tempfile
import threading
import time

ANSI = re.compile(r'\x1b\[[0-9;]*m')
FAILURE = re.compile(
    r'^error|panicked at|^test .* FAILED|^e: |^\s*(FAIL|×|AssertionError|Error:)|FAILED$|^test result: FAILED|^FAILURE:|^✗')
PASSED = re.compile(r'^test .* \.\.\. (ok|ignored)|^\s*✓ ')
LOCK = threading.Lock()


def utf8_output():
    """▶ and ✓ crash a Windows console codepage when the output goes through a pipe."""
    for stream in (sys.stdout, sys.stderr):
        if hasattr(stream, 'reconfigure'):
            stream.reconfigure(encoding='utf-8')


def failure_lines(output, limit=150, context=16):
    """The lines worth reading of a failed step: each failure and what follows it, or else the tail."""
    lines = output.splitlines()
    keep = set()
    for i, line in enumerate(lines):
        if FAILURE.search(line) and not PASSED.search(line):
            keep.update(range(i, min(i + context, len(lines))))
    picked = [lines[i] for i in sorted(keep) if not PASSED.search(lines[i])]
    if len(picked) > limit:
        return [*picked[:limit], f'… {len(picked) - limit} more lines in the log']
    return picked or lines[-40:]


def passed_count(output):
    """How many tests passed by libtest's, vitest's or unittest's own totals; None when it ran none."""
    counts = re.findall(r'^test result: \S+ (\d+) passed|^\s*Tests\s+(?:.*\| )?(\d+) passed|^Ran (\d+) tests? in', output, re.M)
    return sum(int(n) for found in counts for n in found if n) if counts else None


def execute(cmd, cwd, env=None, log=None, stream=False):
    """Run [cmd] to its end: `(exit code, output, seconds)`. [stream] shows the output as it comes instead."""
    shell = os.name == 'nt' and cmd[0] in ('npm', 'npx')
    started = time.monotonic()
    environ = {**os.environ, **(env or {})}
    if stream:
        code = subprocess.run(cmd, cwd=cwd, env=environ, shell=shell).returncode
        return code, '', time.monotonic() - started
    with tempfile.TemporaryFile() as out:
        code = subprocess.run(cmd, cwd=cwd, env=environ, shell=shell, stdout=out, stderr=subprocess.STDOUT).returncode
        seconds = time.monotonic() - started
        out.seek(0)
        output = ANSI.sub('', out.read().decode('utf-8', errors='replace').replace('\r\n', '\n'))
    if log:
        with LOCK, open(log, 'a', encoding='utf-8') as f:
            f.write(f"\n▶ {' '.join(cmd)}  (exit {code}, {seconds:.1f}s)\n{output}")
    return code, output, seconds


def new_log(name):
    """An empty log file for this run, beside the build output."""
    folder = os.environ.get('CARGO_TARGET_DIR') or os.path.join(os.path.dirname(__file__), '..', 'target')
    os.makedirs(folder, exist_ok=True)
    path = os.path.abspath(os.path.join(folder, name))
    open(path, 'w', encoding='utf-8').close()
    return path
