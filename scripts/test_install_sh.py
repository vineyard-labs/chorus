"""Tests of deploy/linux/install.sh --import: the shipped functions, run by bash in a temporary folder.

Stand-ins answer for what needs root or a real server: `runuser`, `systemctl`, `chown`, `install` and the program.
So this shows the order of the moves, what a stop at each of them leaves, and what the next run says. It does not
show owners and modes, systemd, or that the files reach the disk (`sync`): scripts/test-linux.ps1 runs the whole
script on a throwaway Debian.
"""

import os
import pathlib
import re
import shutil
import subprocess
import tempfile
import unittest

INSTALL = pathlib.Path(__file__).resolve().parent.parent / "deploy" / "linux" / "install.sh"
START, END = "# ── importing data:", "# ── end of importing data ──"

HARNESS = r"""
set -euo pipefail
say() { :; }; ok() { echo "$*"; }; warn() { echo "$*"; }; note() { echo "$*"; }
fail() { echo "FAILED: $*"; exit 1; }
HERE=$PWD/bundle OPT=$PWD/opt TOML=$PWD/chorus.toml EXE=$PWD/program REPLACE=${REPLACE:-1} TMP=$PWD/tmp
mkdir -p "$TMP"
sync() { :; }
chown() { :; }
install() { mkdir -p "${@: -1}"; }
systemctl() { echo "systemctl $*" >> calls; [ "$1" != is-active ] || [ -n "${RUNS:-}" ]; }
runuser() { shift 3; "$@"; }
moves=0
mv() {
  moves=$((moves + 1))
  if [ "${DIES_BEFORE:-}" = "$moves" ]; then kill -9 $$; fi
  if [ "${FAILS_AT:-}" = "$moves" ]; then return 1; fi
  command mv "$@"
}
. ./functions.sh
trap cleanup EXIT
interrupted_swap
if [ -e "$IMPORT_WORK" ]; then rm -rf "$IMPORT_WORK"; fi
mkdir -p "$OPT/data"
if [ "${IMPORT:-1}" = 1 ]; then import_data; fi
echo "went on"
"""

# restores only if the data it replaces is still there, whole
PROGRAM = r"""#!/bin/bash
echo "program $*" >> calls
while [ $# -gt 0 ]; do
  case "$1" in --from) from=$2; shift ;; --into) into=$2; shift ;; --old-data) old=$2; shift ;; esac
  shift
done
[ -z "${old:-}" ] || [ "$(cat "$old/chorus.db")" = "the old data" ] || exit 3
[ -f "$from/manifest.json" ] || exit 4
[ -z "${REFUSES:-}" ] || exit 5
mkdir "$into" && echo "the new data" > "$into/chorus.db"
"""


def bash():
    """Git's bash on Windows (the one on the PATH may be WSL's)."""
    git = shutil.which("git") if os.name == "nt" else None
    for up in pathlib.Path(git).resolve().parents if git else []:
        if (up / "bin" / "bash.exe").exists():
            return str(up / "bin" / "bash.exe")
    return shutil.which("bash")


class ImportTests(unittest.TestCase):
    def setUp(self):
        self.dir = pathlib.Path(self.enterContext(tempfile.TemporaryDirectory()))
        text = INSTALL.read_text(encoding="utf-8")
        self.assertIn(START, text)
        functions = text[text.index(START) : text.index(END)]
        self.write("functions.sh", functions)
        self.write("harness.sh", HARNESS)
        self.write("program", PROGRAM)
        os.chmod(self.dir / "program", 0o755)
        self.write("bundle/import/chorus-20261226-040000-00000001/manifest.json", "{}")
        self.write("opt/data/chorus.db", "the old data\n")

    def write(self, name, text):
        path = self.dir / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8", newline="\n")

    def run_it(self, **env):
        done = subprocess.run(
            [bash(), "harness.sh"], cwd=self.dir, env={**os.environ, **{k: str(v) for k, v in env.items()}},
            capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120,
        )
        return done.returncode, done.stdout + done.stderr

    def data(self, at="data"):
        path = self.dir / "opt" / at / "chorus.db"
        return path.read_text().strip() if path.exists() else None

    def left(self):
        """What is in /opt/chorus, the time taken out of the names."""
        return sorted(re.sub(r"\d{8}-\d{6}$", "T", p.name) for p in (self.dir / "opt").iterdir())

    def aside(self):
        found = [p.name for p in (self.dir / "opt").iterdir() if p.name.startswith("data.before-import-")]
        return self.data(found[0]) if found else None

    def finished(self):
        self.assertEqual((self.data(), self.aside()), ("the new data", "the old data"))
        self.assertEqual(self.left(), ["data", "data.before-import-T"])

    def as_before(self):
        self.assertEqual((self.data(), self.left()), ("the old data", ["data"]))

    def test_the_data_stays_until_the_copy_is_whole(self):
        code, said = self.run_it()
        self.assertEqual(code, 0, said)
        self.finished()
        calls = (self.dir / "calls").read_text()
        self.assertRegex(calls, r"systemctl stop chorus[\s\S]*--old-data \S+/opt/data\n")

    def test_a_snapshot_that_does_not_verify_changes_nothing(self):
        code, said = self.run_it(REFUSES=1)
        self.assertEqual(code, 1, said)
        self.assertIn("nothing was imported", said)
        self.as_before()

    def test_a_server_that_still_runs_is_left_alone(self):
        code, said = self.run_it(RUNS=1)
        self.assertIn("still running", said)
        self.assertEqual(code, 1)
        self.as_before()

    def test_an_empty_directory_needs_no_old_data(self):
        (self.dir / "opt/data/chorus.db").unlink()
        code, said = self.run_it(REPLACE=0)
        self.assertEqual((code, self.data(), self.left()), (0, "the new data", ["data"]), said)
        self.assertNotIn("--old-data", (self.dir / "calls").read_text())

    def test_without_replace_data_nothing_is_replaced(self):
        code, said = self.run_it(REPLACE=0)
        self.assertEqual(code, 1, said)
        self.as_before()

    def test_a_stop_before_the_first_move(self):
        # (move 1 puts the file with the names in its place)
        code, _ = self.run_it(DIES_BEFORE=2)
        self.assertNotEqual(code, 0)
        self.assertEqual(self.data(), "the old data")
        code, said = self.run_it(IMPORT=0)
        self.assertEqual(code, 0, said)
        self.assertIn("is as it was", said)
        self.as_before()

    def test_a_stop_between_the_moves(self):
        for how, way_out, stop in [("finish", 0, "DIES_BEFORE"), ("go back", 1, "FAILS_AT")]:
            with self.subTest(how=how, stop=stop):
                shutil.rmtree(self.dir / "opt")
                self.write("opt/data/chorus.db", "the old data\n")
                # an older folder that a guess would take, or a newer one
                self.write("opt/data.before-import-29990101-000000/chorus.db", "something else\n")
                code, first = self.run_it(**{stop: 3})
                self.assertNotEqual(code, 0)
                self.assertIsNone(self.data())
                # as often as it is asked, with --import or without
                for again in [1, 0]:
                    code, said = self.run_it(IMPORT=again)
                    self.assertEqual(code, 1, said)
                    self.assertIsNone(self.data(), "no empty directory is made in its place")
                    self.assertNotIn("29990101", said)
                if stop == "FAILS_AT":
                    self.assertIn("mv -T", first, "the run that sees it fail says so itself")
                commands = re.findall(r"^\s*(mv -T .* && rm .*)$", said, re.M)
                self.assertEqual(len(commands), 2, said)
                subprocess.run([bash(), "-c", commands[way_out]], cwd=self.dir, check=True)
                code, said = self.run_it(IMPORT=0)
                self.assertEqual(code, 0, said)
                self.assertEqual(self.data(), ["the new data", "the old data"][way_out])
                self.assertNotIn("import-work", self.left())
                self.assertNotIn("import-swap", self.left())

    def test_a_stop_after_the_second_move(self):
        self.run_it(DIES_BEFORE=3)
        opt = self.dir / "opt"
        (opt / "import-work/restored").rename(opt / "data")
        code, said = self.run_it(IMPORT=0)
        self.assertEqual(code, 0, said)
        self.assertIn("when it was done", said)
        self.finished()

    def test_what_nobody_can_tell_is_left_to_the_operator(self):
        self.run_it(DIES_BEFORE=3)
        self.write("opt/data/chorus.db", "from somewhere\n")
        before = self.left()
        code, said = self.run_it()
        self.assertEqual((code, self.data(), self.left()), (1, "from somewhere", before), said)
        self.assertNotIn("mv -T", said, "neither way is right by itself")

    def test_the_script_asks_before_it_makes_anything(self):
        text = INSTALL.read_text(encoding="utf-8")
        rest = text[text.index(END) :]
        order = ["flock -n 9", "trap cleanup EXIT", "\ninterrupted_swap\n", 'rm -rf "$IMPORT_WORK"',
                 'install -d -o chorus -g chorus -m 750 "$OPT/data"', "systemctl stop chorus", "\n  import_data\n"]
        self.assertEqual(sorted(order, key=rest.index), order)


if __name__ == "__main__":
    unittest.main()
