"""Tests of deploy/linux/install.sh and scripts/ask-linux-bundle.sh: the shipped functions, run by bash in a
temporary folder. Importing data, and whether the new program may use the data (D-556).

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
START, END = "# ── functions:", "# ── end of functions ──"
ASK = INSTALL.parent.parent.parent / "scripts" / "ask-linux-bundle.sh"
DEPLOY = ASK.parent / "deploy-linux.ps1"
KEY = "held_activated_seq"

STAND_INS = r"""
set -euo pipefail
say() { :; }; ok() { echo "$*"; }; warn() { echo "$*"; }; note() { echo "$*"; }
fail() { echo "FAILED: $*"; exit 1; }
HERE=$PWD/bundle OPT=$PWD/opt TOML=$PWD/chorus.toml EXE=$PWD/program REPLACE=${REPLACE:-1} TMP=$PWD/tmp
mkdir -p "$TMP"
sync() { :; }
chown() { :; }
install() { mkdir -p "${@: -1}"; }
systemctl() {
  echo "systemctl $*" >> calls
  case "$1" in
    stop) rm -f running ;;
    start) touch running ;;
    is-active) [ -n "${RUNS:-}" ] || [ -e running ] ;;
  esac
}
journalctl() { :; }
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
"""

HARNESS = STAND_INS + r"""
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

# answers `may-use` as the real program does: no for data with the key, unless it KNOWS held changes
ASKED = r"""#!/bin/bash
echo "$(basename "$(dirname "$0")") $*" >> calls
[ "${1:-}" != --config ] || shift 2
[ "${1:-} ${2:-}" != "may-use --help" ] || exit 0
[ "$1 $2" = "may-use --data" ] || exit 9
[ -n "${KNOWS:-}" ] || ! grep -aqs held_activated_seq "$3"/chorus.db* || { echo "This data uses held changes."; exit 1; }
"""

# a program from before the question: clap's answer to a command it doesn't have
OLDER = """#!/bin/bash
echo "older $*" >> calls
echo "error: unrecognized subcommand 'may-use'" >&2
exit 2
"""


def bash():
    """Git's bash on Windows (the one on the PATH may be WSL's)."""
    git = shutil.which("git") if os.name == "nt" else None
    for up in pathlib.Path(git).resolve().parents if git else []:
        if (up / "bin" / "bash.exe").exists():
            return str(up / "bin" / "bash.exe")
    return shutil.which("bash")


class InAFolder(unittest.TestCase):
    def setUp(self):
        self.dir = pathlib.Path(self.enterContext(tempfile.TemporaryDirectory()))
        text = INSTALL.read_text(encoding="utf-8")
        self.assertIn(START, text)
        functions = text[text.index(START) : text.index(END)]
        self.write("functions.sh", functions)
        self.write("opt/data/chorus.db", "the old data\n")

    def write(self, name, text):
        path = self.dir / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8", newline="\n")
        if name.startswith("opt/app"):  # as install.sh leaves its programs; the bundle's is the asking script's to do
            os.chmod(path, 0o755)

    def bash(self, *args, **env):
        done = subprocess.run(
            [bash(), *args], cwd=self.dir, env={**os.environ, **{k: str(v) for k, v in env.items()}},
            capture_output=True, text=True, encoding="utf-8", errors="replace", timeout=120,
        )
        return done.returncode, done.stdout + done.stderr

    def calls(self):
        path = self.dir / "calls"
        return path.read_text(encoding="utf-8") if path.exists() else ""


class ImportTests(InAFolder):
    def setUp(self):
        super().setUp()
        self.write("harness.sh", HARNESS)
        self.write("program", PROGRAM)
        os.chmod(self.dir / "program", 0o755)
        self.write("bundle/import/chorus-20261226-040000-00000001/manifest.json", "{}")

    def run_it(self, **env):
        return self.bash("harness.sh", **env)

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
        calls = self.calls()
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
        self.assertNotIn("--old-data", self.calls())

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
                 'install -d -o chorus -g chorus -m 750 "$OPT/data"', 'cp -a "$HERE/app" "$OPT/app.new"',
                 "\nstop_and_ask\n", 'rm -rf "$OPT/app.old"', 'mv "$OPT/app" "$OPT/app.old"', "\n  import_data\n",
                 "systemctl restart chorus || not_running"]
        self.assertEqual(sorted(order, key=rest.index), order)
        self.assertNotIn("systemctl stop", rest)


class MayUseTests(InAFolder):
    """Whether the new program may use the data, asked with the service stopped and before anything moves."""

    SNAPSHOT = "bundle/import/chorus-20261226-040000-00000001"

    def setUp(self):
        super().setUp()
        self.write("ask.sh", STAND_INS + 'IMPORT=${IMPORT:-0}\nstop_and_ask\necho "went on"\n')
        self.write("not-running.sh", STAND_INS + 'copy_before=""\nnot_running "no answer"\n')
        self.write("opt/app/chorus-server", "the running program\n")
        self.write("opt/app.new/chorus-server", ASKED)
        self.write("running", "")

    def refused(self, code, said):
        self.assertEqual(code, 1, said)
        self.assertIn("nothing was changed", said)
        self.assertNotIn("went on", said)
        self.assertEqual(sorted(p.name for p in (self.dir / "opt").iterdir()), ["app", "data"])

    def test_it_asks_the_new_program_after_the_stop(self):
        code, said = self.bash("ask.sh")
        self.assertEqual(code, 0, said)
        self.assertIn("went on", said)
        self.assertRegex(self.calls(), r"systemctl stop chorus[\s\S]*app\.new \S* ?\S* ?may-use --data \S+/opt/data\n")
        self.assertFalse((self.dir / "running").exists(), "the rest of the script starts it")

    def test_data_with_held_changes_is_left_to_the_program_that_ran(self):
        for runs in [True, False]:
            with self.subTest(runs=runs):
                self.write("opt/app.new/chorus-server", ASKED)
                self.write("opt/data/chorus.db", f"x{KEY}5")
                (self.dir / "running").unlink(missing_ok=True)
                if runs:
                    self.write("running", "")
                self.refused(*self.bash("ask.sh"))
                self.assertEqual((self.dir / "running").exists(), runs, "it runs again only if it did before")
                self.assertEqual(self.data_bytes(), f"x{KEY}5")

    def data_bytes(self):
        return (self.dir / "opt/data/chorus.db").read_text(encoding="utf-8")

    def test_a_program_with_held_review_goes_on(self):
        self.write("opt/data/chorus.db", f"x{KEY}5")
        code, said = self.bash("ask.sh", KNOWS=1)
        self.assertEqual(code, 0, said)

    def test_what_is_imported_is_asked_about_too(self):
        self.write(f"{self.SNAPSHOT}/chorus.db", f"x{KEY}5")
        code, said = self.bash("ask.sh")
        self.assertEqual(code, 0, "without --import it is not looked at: " + said)
        self.write("running", "")
        code, said = self.bash("ask.sh", IMPORT=1)
        self.refused(code, said)
        self.assertIn("chorus-20261226-040000-00000001", said)
        self.assertTrue((self.dir / "running").exists())

    def test_the_data_an_import_replaces_is_asked_about(self):
        self.write(f"{self.SNAPSHOT}/chorus.db", "from before")
        self.write("opt/data/chorus.db", f"x{KEY}5")
        self.refused(*self.bash("ask.sh", IMPORT=1, REPLACE=1))

    def test_a_server_that_does_not_stop_is_left_alone(self):
        self.refused(*self.bash("ask.sh", RUNS=1))

    def test_the_way_back_without_held_changes_is_as_before(self):
        self.write("opt/app.old/chorus-server", OLDER)
        self.write("opt/backups/pre-migrate-20261226-040000.db", "")
        code, said = self.bash("not-running.sh")
        self.assertEqual(code, 1, said)
        self.assertRegex(said, r"cp -p \S*pre-migrate-20261226-040000\.db")
        self.assertIn("app.old", said)

    def test_with_held_changes_nobody_is_told_to_put_an_old_copy_back(self):
        self.write("opt/backups/pre-migrate-20261226-040000.db", "")
        for more in ["", "-wal", ".before-rebuild"]:
            for file in (self.dir / "opt/data").iterdir():
                file.unlink()
            self.write("opt/data/chorus.db", "x")
            self.write(f"opt/data/chorus.db{more}", f"x{KEY}5")
            for old, knows in [(OLDER, 0), (ASKED, 0), (ASKED, 1)]:
                with self.subTest(more=more, knows=knows, older=old is OLDER):
                    self.write("opt/app.old/chorus-server", old)
                    code, said = self.bash("not-running.sh", **({"KNOWS": 1} if knows else {}))
                    self.assertEqual(code, 1, said)
                    self.assertNotIn("cp -p", said)
                    self.assertNotIn("migrated-aside", said)
                    self.assertIn("go forward", said)
                    self.assertEqual(bool(re.search(r"(^|\s)mv ", said)), bool(knows), "only a program that may use the data is offered")

    def ask(self, **env):
        return self.bash(str(ASK).replace("\\", "/"), "bundle", "opt/data", **env)

    def test_the_deploy_script_asks_the_bundle_it_sends(self):
        for program, key, env, ok in [
            (ASKED, False, {}, True), (ASKED, True, {}, False), (ASKED, True, {"KNOWS": 1}, True),
            (OLDER, False, {}, False), (OLDER, True, {}, False),
        ]:
            for more in ["", "-wal", ".before-rebuild"]:
                with self.subTest(older=program is OLDER, key=key, env=env, more=more):
                    for file in (self.dir / "opt/data").iterdir():
                        file.unlink()
                    self.write("opt/data/chorus.db", "x")
                    if key:
                        self.write(f"opt/data/chorus.db{more}", f"x{KEY}5")
                    self.write("bundle/app/chorus-server", program)
                    code, said = self.ask(**env)
                    self.assertEqual(code == 0, ok, said)
                    self.assertEqual("nothing was changed" in said, not ok, said)
                    self.assertEqual("older than 'may-use'" in said, program is OLDER, said)

    def test_the_first_install_has_nothing_to_ask_about(self):
        shutil.rmtree(self.dir / "opt/data")
        self.write("bundle/app/chorus-server", OLDER)
        code, said = self.ask()
        self.assertEqual(code, 0, said)

    def test_the_deploy_script_asks_before_it_installs(self):
        text = DEPLOY.read_text(encoding="utf-8")
        order = ["$packArgs.NoBuild = $true", "ask-linux-bundle.sh", "ssh $Remote $ask\n    if ($LASTEXITCODE) { throw",
                 "chorus/install.sh; ", "ssh $Remote $remoteScript"]
        self.assertEqual(sorted(order, key=text.index), order)
        # the name of the key is the one the server writes
        rust = INSTALL.parent.parent.parent / "crates/chorus-server/src/held/activation.rs"
        self.assertIn(f'ACTIVATED_SEQ: &str = "{KEY}"', rust.read_text(encoding="utf-8"))
        self.assertIn(KEY, INSTALL.read_text(encoding="utf-8"))


if __name__ == "__main__":
    unittest.main()
