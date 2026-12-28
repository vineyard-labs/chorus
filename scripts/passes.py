"""What `verify.py` last passed in this checkout: `--changed` checks only what came after, and `t.py` says when
the next run is due (D-563).

A pass is noted for a snapshot of the files, committed or not, so committing them afterwards changes nothing.
"""
import json
import os
import shutil
import subprocess
import tempfile

import buildenv

ROOT = buildenv.ROOT
DUE_COMMITS = 10  # AGENTS.md, "When to run what"


def _git(*args, env=None):
    done = subprocess.run(['git', *args], cwd=ROOT, env={**os.environ, **(env or {})}, capture_output=True,
                          text=True, encoding='utf-8')
    return done.stdout.strip() if done.returncode == 0 else None


def _note():
    return os.path.join(ROOT, _git('rev-parse', '--git-dir'), 'chorus-verified.json')


def snapshot():
    """The git tree of every file here that git does not ignore, whatever is staged. The real index is not touched."""
    with tempfile.TemporaryDirectory() as folder:
        index = os.path.join(folder, 'index')
        # a copy of the real index knows which files have not changed, so only the others are read
        shutil.copyfile(os.path.join(ROOT, _git('rev-parse', '--git-path', 'index')), index)
        env = {'GIT_INDEX_FILE': index}
        if _git('add', '--all', env=env) is None:
            return None
        return _git('write-tree', env=env)


def last():
    try:
        with open(_note(), encoding='utf-8') as f:
            return json.load(f)
    except (OSError, ValueError):
        return None


def record(tree):
    if tree:
        with open(_note(), 'w', encoding='utf-8') as f:
            json.dump({'tree': tree, 'commit': _git('rev-parse', 'HEAD')}, f)


def changed_since(tree):
    """The paths that differ between the last pass and [tree]; None when there is no pass to compare with."""
    passed = last()
    if not passed or not tree:
        return None
    # --no-renames: a file moved out of a path has to count against that path as well
    names = _git('diff', '--name-only', '--no-renames', passed['tree'], tree)
    return None if names is None else [name for name in names.split('\n') if name]


def reminder():
    """One line for the end of `t.py`: whether a checkpoint is due."""
    passed = last()
    count = _git('rev-list', '--count', f"{passed['commit']}..HEAD") if passed else None
    if count is None:
        return 'verify.py has not passed in this checkout yet: run `verify.py --changed` at the end of the task'
    if int(count) >= DUE_COMMITS:
        return f'{count} commits since verify.py last passed here: run `verify.py --changed` now'
    return f'{count} of {DUE_COMMITS} commits since verify.py last passed here: no wider run is due before the task ends'
