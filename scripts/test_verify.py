"""Command-line tests for verify.py's changed-stage selection, artifact parsing and bundle budgets."""

import contextlib
import io
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import machine
import verify


def setUpModule():
    """These tests call main() with its steps patched away: it must neither wait for the machine nor note a pass."""
    for patcher in (patch.dict(os.environ, {machine.HELD: "1"}), patch.object(verify.passes, "record"),
                    patch.object(verify.passes, "snapshot", return_value="tree"), patch.object(verify.passes, "changed_since", return_value=None)):
        patcher.start()
        unittest.addModuleCleanup(patcher.stop)


@contextlib.contextmanager
def rust_stage_patches(timing=(), built=True):
    """Stand-ins for the compiled-binaries step, so main() never runs cargo in these tests."""
    with (
        patch.object(verify, "build_test_binaries", return_value=[{}] if built else None),
        patch.object(verify, "list_test_binaries", return_value={}),
        patch.object(verify, "validate_timing_tests", return_value=list(timing)),
        patch.object(verify, "run_rust_binaries"),
    ):
        yield


class OptionTests(unittest.TestCase):
    def test_help_and_unknown_options_start_nothing(self):
        for argv in (["--help"], ["-h"], ["--andriod"], ["main"], ["--changed", "main", "HEAD"]):
            with (
                self.subTest(argv=argv),
                patch.object(sys, "argv", ["verify.py", *argv]),
                patch.object(verify.buildenv, "apply", side_effect=AssertionError("the gate started")),
                contextlib.redirect_stdout(io.StringIO()),
            ):
                if "-h" in argv or "--help" in argv:
                    verify.main()
                else:
                    self.assertRaises(SystemExit, verify.main)

    def test_known_options_pass(self):
        for argv in ([], ["--changed", "--perf"], ["--changed", "HEAD~1", "--android"], ["--changed=main", "--offline"]):
            self.assertIsNone(verify.option_problem(argv), argv)


class WebBuildTests(unittest.TestCase):
    def test_build_paths_share_the_optimized_core(self):
        root = Path(verify.ROOT)
        for path, entry in {
            "scripts/build-web-core.ps1": "web/build-core.mjs",
            "scripts/test-linux.sh": "web/build-core.mjs",
            "scripts/e2e-web.sh": "web/build-core.mjs",
            "scripts/deploy.ps1": "build-web-core.ps1",
            "scripts/deploy-linux.ps1": "pack-linux.ps1",
            "scripts/pack-linux.ps1": "build-web-core.ps1",
            ".github/workflows/ci.yml": "node web/build-core.mjs",
            ".github/workflows/release-home.yml": "./scripts/build-web-core.ps1",
        }.items():
            with self.subTest(path=path):
                source = (root / path).read_text(encoding="utf-8")
                self.assertIn(entry, source)
                self.assertNotIn("--out-dir", source)
        ci = (root / ".github/workflows/ci.yml").read_text(encoding="utf-8")
        self.assertIn("verify.bundle_budgets('web/dist')", ci)


class ChangedBaseTests(unittest.TestCase):
    def test_perf_android_forwards_budget_flag(self):
        with (
            patch.object(sys, "argv", ["verify.py", "--perf", "--android"]),
            patch.object(verify, "run") as run,
            rust_stage_patches(),
            patch.object(verify, "bundle_budgets"),
            patch.object(verify, "has_node_modules", return_value=False),
            patch.object(os.path, "exists", return_value=True),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            verify.main()
            gradle = next(c for c in run.call_args_list if "testDebugUnitTest" in c.args[0])
            self.assertEqual(gradle.kwargs["env"].get("PERF"), "1")

    def test_web_perf_runs_once_for_web_only_and_core_changes(self):
        for path in ("web/src/app.ts", "crates/chorus-core/src/lib.rs"):
            for installed in (True, False):
                with (
                    self.subTest(path=path, installed=installed),
                    patch.object(sys, "argv", ["verify.py", "--perf", "--changed=HEAD"]),
                    patch.object(verify, "changed_paths", return_value=[path]),
                    patch.object(verify, "run") as run,
                    rust_stage_patches(),
                    patch.object(verify, "bundle_budgets"),
                    patch.object(verify, "has_node_modules", return_value=installed),
                    contextlib.redirect_stdout(io.StringIO()) as output,
                ):
                    verify.main()
                    commands = [call.args[0] for call in run.call_args_list]
                    self.assertEqual(commands.count(["node", "web/build-core.mjs"]), int(installed))
                    perf = [c for c in run.call_args_list if "acting-perf.test.ts" in c.args[0]]
                    self.assertEqual(len(perf), int(installed))
                    if installed:
                        self.assertEqual(perf[0].kwargs["env"]["PERF"], "1")
                        self.assertNotIn(["npm", "test"], [c.args[0] for c in run.call_args_list
                                                          if c.kwargs.get("cwd") == os.path.join(verify.ROOT, "web")])
                    else:
                        self.assertIn("skipped", output.getvalue())

    def test_every_web_file_with_a_budget_runs_under_perf(self):
        src = os.path.join(verify.ROOT, "web", "src")
        found = set()
        for folder, _, names in os.walk(src):
            for name in names:
                if name.endswith(".test.ts"):
                    with open(os.path.join(folder, name), encoding="utf-8") as f:
                        if "process.env.PERF" in f.read():
                            found.add(name)
        self.assertEqual(found, set(verify.WEB_PERF_TESTS))

    def test_a_client_is_not_tested_against_a_core_that_did_not_build(self):
        with (
            patch.object(sys, "argv", ["verify.py", "--changed=HEAD"]),
            patch.object(verify, "changed_paths", return_value=["crates/chorus-core/src/lib.rs"]),
            patch.object(verify, "run", side_effect=lambda cmd, *a, **k: "build-core" not in " ".join(cmd)) as run,
            rust_stage_patches(built=False),
            patch.object(verify, "has_node_modules", return_value=True),
            patch.object(os.path, "exists", return_value=True),
            contextlib.redirect_stdout(io.StringIO()) as output,
        ):
            verify.main()
        commands = [" ".join(c.args[0]) for c in run.call_args_list]
        web = os.path.join(verify.ROOT, "web")
        self.assertFalse([c for c in run.call_args_list if c.kwargs.get("cwd") == web])
        self.assertFalse([c for c in commands if "testDebugUnitTest" in c])
        self.assertIn("web: skipped", output.getvalue())
        self.assertIn("android: skipped", output.getvalue())

    def test_web_rebuilds_bindings_before_checking_and_bundling(self):
        for path in ("web/src/app.ts", "crates/chorus-core/src/lib.rs"):
            with (
                self.subTest(path=path),
                patch.object(sys, "argv", ["verify.py", "--changed=HEAD"]),
                patch.object(verify, "changed_paths", return_value=[path]),
                patch.object(verify, "run") as run,
                rust_stage_patches(),
                patch.object(verify, "bundle_budgets") as budgets,
                patch.object(verify, "has_node_modules", return_value=True),
                contextlib.redirect_stdout(io.StringIO()),
            ):
                verify.main()
                commands = [call.args[0] for call in run.call_args_list]
                build = ["node", "web/build-core.mjs"]
                self.assertEqual(commands.count(build), 1)
                self.assertLess(commands.index(build), commands.index(["npm", "run", "check"]))
                budgets.assert_called_once()

    def test_changed_base(self):
        cases = (
            (["--changed"], "main"),
            (["--changed", "--quick"], "main"),
            (["--changed", "--android"], "main"),
            (["--changed", "branch"], "branch"),
            (["--changed=branch"], "branch"),
        )
        for args, base in cases:
            with self.subTest(args=args):
                with (
                    patch.object(sys, "argv", ["verify.py", *args]),
                    patch.object(verify, "changed_paths", return_value=["docs/NOTES.md"]) as changed,
                    patch.object(verify, "run"),
                    contextlib.redirect_stdout(io.StringIO()),
                ):
                    verify.main()
                changed.assert_called_once_with(base)

    def test_every_run_includes_the_script_tests(self):
        # lbf4 opus 2: these tests guard verify.py's own argument parsing, so every run, even a
        # docs-only one, must run them; otherwise a regression comes back with a green gate
        with (
            patch.object(sys, "argv", ["verify.py", "--changed=main"]),
            patch.object(verify, "changed_paths", return_value=["docs/NOTES.md"]),
            patch.object(verify, "run") as run,
            contextlib.redirect_stdout(io.StringIO()),
        ):
            verify.main()
        commands = [call.args[0] for call in run.call_args_list]
        self.assertIn([sys.executable, "-m", "unittest", "discover", "-s", "scripts", "-p", "test_*.py"], commands)


class PassTests(unittest.TestCase):
    def outcome(self, argv, since_pass, step=lambda *a, **k: True):
        """The bases main() asked `changed_paths` for, and whether it noted a pass."""
        with (
            patch.object(sys, "argv", ["verify.py", *argv]),
            patch.object(verify.passes, "changed_since", return_value=since_pass),
            patch.object(verify.passes, "record") as record,
            patch.object(verify, "changed_paths", return_value=["docs/NOTES.md"]) as changed,
            patch.object(verify, "run", side_effect=step),
            rust_stage_patches(),
            patch.object(verify, "bundle_budgets"),
            patch.object(verify, "has_node_modules", return_value=True),
            patch.object(os.path, "exists", return_value=True),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            verify.main()
        return [c.args[0] for c in changed.call_args_list], record.called

    def test_failed_client_scan_does_not_advance_the_last_pass(self):
        def step(cmd, *args, **kwargs):
            if 'guards' in cmd:
                verify.fail('guards')
                return False
            return True

        with patch.object(verify, 'finish'):
            self.assertEqual(self.outcome(['--changed'], ['web/src/app.ts'], step), ([], False))

    def test_changed_starts_from_the_last_pass(self):
        self.assertEqual(self.outcome(["--changed"], ["web/src/app.ts"]), ([], True))
        self.assertEqual(self.outcome(["--changed"], None), (["main"], True))

    def test_a_run_of_every_stage_is_a_pass_whatever_it_was_asked_for(self):
        with patch.object(verify, "stages_for", return_value=set(verify.EVERYTHING)):
            self.assertTrue(self.outcome(["--changed=HEAD~1"], None)[1])

    def test_a_run_that_left_something_out_is_no_pass(self):
        self.assertTrue(self.outcome(["--android"], None)[1])
        for argv in ([], ["--quick", "--android"], ["--perf", "--android"], ["--changed=HEAD~1"]):
            with self.subTest(argv=argv):
                self.assertFalse(self.outcome(argv, None)[1])

    def test_a_checkpoint_builds_on_the_edit_loop_and_the_gate_optimised(self):
        for argv, profile in ((["--changed"], "iter"), ([], "gate"), (["--changed", "--perf"], "gate"), (["--changed", "--release"], "release")):
            with self.subTest(argv=argv), patch.object(sys, "argv", ["verify.py", *argv]):
                self.assertEqual(verify.rust_profile(False)[0], profile)


class SharedBuildTests(unittest.TestCase):
    def commands(self, argv, path):
        with (
            patch.object(sys, "argv", ["verify.py", *argv]),
            patch.object(verify, "changed_paths", return_value=[path]),
            patch.object(verify, "run") as run,
            patch.dict(os.environ),
            rust_stage_patches(),
            patch.object(verify, "bundle_budgets"),
            patch.object(verify, "has_node_modules", return_value=False),
            patch.object(os.path, "exists", return_value=True),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            verify.main()
            return [c.args[0] for c in run.call_args_list], os.environ["CHORUS_FFI_PROFILE"]

    def test_client_changes_run_only_the_client_scans_once(self):
        for path in ('web/src/app.ts', 'android/app/src/main/A.kt'):
            with self.subTest(path=path):
                commands, _ = self.commands(['--changed=HEAD'], path)
                self.assertEqual([c for c in commands if c[:2] == ['cargo', 'test']], [
                    ['cargo', 'test', '--workspace', '--profile', 'iter', '--test', 'guards', '--test', 'access_choke_point'],
                    ['cargo', 'test', '--workspace', '--profile', 'iter', '--test', 'sync', '--',
                     'version_gate::relationship_warning_ownership::'],
                ])
                self.assertEqual(verify.stages_for([path, 'crates/chorus-server/src/lib.rs']), {'rust', path.split('/')[0]})

    def test_android_tests_load_the_library_the_rust_stage_built(self):
        core = "crates/chorus-core/src/lib.rs"
        for argv, path, profile, own in (
            (["--changed=HEAD"], core, "iter", False),
            (["--changed=HEAD"], "android/app/src/A.kt", "iter", True),
            (["--android"], core, "gate", False),
            (["--android", "--quick"], core, "debug", False),
        ):
            with self.subTest(argv=argv, path=path):
                commands, used = self.commands(argv, path)
                self.assertEqual(used, profile)
                self.assertEqual(verify.ffi_build("iter") in commands, own)
                self.assertTrue([c for c in commands if "testDebugUnitTest" in c])

    def test_a_full_run_tests_the_default_features_and_a_checkpoint_checks_them(self):
        for argv, verb in ((["--changed=HEAD"], "check"), ([], "test")):
            with self.subTest(argv=argv):
                commands, _ = self.commands(argv, "crates/chorus-core/src/lib.rs")
                self.assertEqual([c[1] for c in commands if "chorus-core" in c], [verb])


class TestBinaryTests(unittest.TestCase):
    def test_parse_artifact_executables_and_perf_exe_cmd(self):
        messages = "\n".join([
            json.dumps({
                "reason": "compiler-artifact",
                "package_id": "path+file:///C:/repo/crates/chorus-core#0.1.0",
                "manifest_path": "C:/repo/crates/chorus-core/Cargo.toml",
                "profile": {"test": True},
                "target": {"kind": ["lib"], "name": "chorus_core"},
                "executable": "F:/DunBuild/chorus-target/gate/deps/chorus_core-111.exe",
            }),
            json.dumps({
                "reason": "compiler-artifact",
                "package_id": "path+file:///C:/repo/crates/chorus-server#0.1.0",
                "manifest_path": "C:/repo/crates/chorus-server/Cargo.toml",
                "profile": {"test": True},
                "target": {"kind": ["test"], "name": "sync"},
                "executable": "F:/DunBuild/chorus-target/gate/deps/sync-222.exe",
            }),
            json.dumps({
                "reason": "compiler-artifact",
                "package_id": "path+file:///C:/repo/crates/chorus-server#0.1.0",
                "manifest_path": "C:/repo/crates/chorus-server/Cargo.toml",
                "profile": {"test": False},
                "target": {"kind": ["bin"], "name": "chorus-server"},
                "executable": "F:/DunBuild/chorus-target/gate/chorus-server.exe",
            }),
        ])
        bins = verify.parse_artifact_executables(messages)
        self.assertEqual(len(bins), 2)
        self.assertEqual(bins[0]["pkg"], "chorus-core")
        self.assertEqual(bins[0]["target"], ("chorus-core", ("--lib",)))
        self.assertEqual(bins[1]["pkg"], "chorus-server")
        self.assertEqual(bins[1]["target"], ("chorus-server", ("--test", "sync")))
        self.assertEqual(
            verify.perf_exe_cmd(bins[1], "chaos::chaos"),
            ["F:/DunBuild/chorus-target/gate/deps/sync-222.exe", "--include-ignored", "--exact", "--nocapture", "chaos::chaos"],
        )

    def test_validate_timing_tests_rejects_stale_and_ambiguous(self):
        listed = {}
        for i, name in enumerate((*verify.TIMING_TESTS, *verify.LOAD_SENSITIVE_TESTS)):
            listed[f"mod_{i}::{name}"] = (("chorus-server", ("--lib",)), {"exe": "x.exe"})
        matched = verify.validate_timing_tests(listed)
        self.assertEqual(len(matched), len(verify.TIMING_TESTS) + len(verify.LOAD_SENSITIVE_TESTS))

        missing = dict(listed)
        del missing["mod_0::sparse_current_view_50k_first_screen_stays_within_budget"]
        with contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit):
                verify.validate_timing_tests(missing)

        ambiguous = dict(listed)
        ambiguous["dup::chaos"] = (("chorus-server", ("--lib",)), {"exe": "y.exe"})
        with contextlib.redirect_stderr(io.StringIO()):
            with self.assertRaises(SystemExit):
                verify.validate_timing_tests(ambiguous)


class PerfArgsTests(unittest.TestCase):
    def test_perf_pass_runs_ignored_benches(self):
        # resolve_500_members and the front benches are #[ignore]d; the perf pass must still run them
        self.assertIn('--include-ignored', verify.perf_args('resolve_500_members'))
        self.assertEqual(verify.perf_args('x')[-1], 'x')

    def test_perf_pass_warms_up_before_timed_tests(self):
        order = []
        first = {"exe": "first.exe", "manifest_dir": verify.ROOT, "pkg": "chorus-core", "name": "lib"}
        second = {"exe": "second.exe", "manifest_dir": verify.ROOT, "pkg": "chorus-server", "name": "sync"}
        timing = [("first_budget", (None, first)), ("second_budget", (None, second))]

        def record_run(cmd, *args, **kw):
            if cmd and cmd[0] in ("first.exe", "second.exe"):
                order.append(("run", cmd))

        with (
            patch.object(sys, "argv", ["verify.py", "--perf", "--changed=HEAD"]),
            patch.object(verify, "changed_paths", return_value=["crates/chorus-core/src/lib.rs"]),
            rust_stage_patches(timing),
            patch.object(verify, "run_perf_warmup",
                         side_effect=lambda b, n, env=None: order.append(("warmup", b["exe"], n))),
            patch.object(verify, "run", side_effect=record_run),
            patch.object(verify, "has_node_modules", return_value=False),
            patch.object(verify, "bundle_budgets"),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            verify.main()
        self.assertEqual(order[0], ("warmup", "first.exe", "first_budget"))
        self.assertEqual(order[1], ("run", verify.perf_exe_cmd(first, "first_budget")))
        self.assertEqual(order[2], ("run", verify.perf_exe_cmd(second, "second_budget")))

    def test_perf_warmup_discards_exit_code(self):
        fake = unittest.mock.Mock(returncode=101)
        binary = {"exe": "first.exe", "manifest_dir": verify.ROOT}
        with (
            patch.object(verify.subprocess, "run", return_value=fake) as sub,
            contextlib.redirect_stdout(io.StringIO()),
        ):
            verify.run_perf_warmup(binary, "first_budget")
        sub.assert_called_once()
        self.assertEqual(sub.call_args.kwargs["stdout"], verify.subprocess.DEVNULL)
        self.assertEqual(sub.call_args.kwargs["stderr"], verify.subprocess.DEVNULL)


class WasmBudgetTests(unittest.TestCase):
    def make_dist(self, root, wasm_bytes):
        os.makedirs(os.path.join(root, 'assets'))
        with open(os.path.join(root, 'index.html'), 'w', encoding='utf-8') as f:
            f.write('<script type="module" src="/assets/app.js"></script>')
        with open(os.path.join(root, 'assets', 'app.js'), 'w', encoding='utf-8') as f:
            f.write('console.log("ok");')
        with open(os.path.join(root, 'assets', 'chorus_wasm_bg.wasm'), 'wb') as f:
            f.write(wasm_bytes)
        with open(os.path.join(root, 'sw.js'), 'w', encoding='utf-8') as f:
            f.write('const ASSETS = ["/", "/assets/app.js"];\n')

    def test_wasm_size_under_560kb_gz(self):
        # D-542: the shipped wasm budget is 640 KB gzip-9 (exact bytes: 640 * 1024).
        self.assertEqual(verify.WASM_BUDGET_KB, 640)
        with tempfile.TemporaryDirectory() as root:
            # Incompressible bytes over the ceiling fail; zero bytes compress well under it.
            dist = os.path.join(root, 'over')
            self.make_dist(dist, os.urandom(verify.WASM_BUDGET_KB * 1024))
            with (
                contextlib.redirect_stdout(io.StringIO()),
                contextlib.redirect_stderr(io.StringIO()),
                self.assertRaises(SystemExit),
            ):
                verify.bundle_budgets(dist)
            dist = os.path.join(root, 'under')
            self.make_dist(dist, b'\0' * (verify.WASM_BUDGET_KB * 1024))
            with contextlib.redirect_stdout(io.StringIO()):
                verify.bundle_budgets(dist)


if __name__ == "__main__":
    unittest.main()
