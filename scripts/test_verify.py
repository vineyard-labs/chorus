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

import verify


@contextlib.contextmanager
def rust_stage_patches(timing=()):
    """Stand-ins for the compiled-binaries step, so main() never runs cargo in these tests."""
    with (
        patch.object(verify, "build_test_binaries", return_value=[]),
        patch.object(verify, "list_test_binaries", return_value={}),
        patch.object(verify, "validate_timing_tests", return_value=list(timing)),
        patch.object(verify, "run_rust_binaries"),
    ):
        yield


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


class ListedTestsTargetTests(unittest.TestCase):
    def test_parse_listed_tests_tracks_packages_and_targets(self):
        sample = "\n".join([
            "     Running unittests src\\lib.rs (F:\\DunBuild\\chorus-target\\gate\\deps\\chorus_core-72135a5dee707969.exe)",
            "identity::tests::resolve_500_members: test",
            "     Running tests\\perf.rs (F:\\DunBuild\\chorus-target\\gate\\deps\\perf-0643015601aee4b6.exe)",
            "core_perf: test",
            "     Running unittests src\\lib.rs (target/gate/deps/chorus_server-308add4cd661b528)",
            "blobs::tests::a_page_of_uploads_in_flight_does_not_reset_the_sweep: test",
            "     Running tests\\sync\\main.rs (F:\\DunBuild\\chorus-target\\gate\\deps\\sync-bc3eb454d9b97d10.exe)",
            "chaos::chaos: test",
            "     Running tests\\search.rs (F:\\DunBuild\\chorus-target\\gate\\deps\\search-03292a52206216e6.exe)",
            "sparse_current_view_50k_first_screen_stays_within_budget: test",
            "   Doc-tests chorus_server",
        ])
        parsed = verify.parse_listed_tests(sample)
        self.assertEqual(parsed["identity::tests::resolve_500_members"], ("chorus-core", ("--lib",)))
        self.assertEqual(parsed["core_perf"], ("chorus-core", ("--test", "perf")))
        self.assertEqual(
            parsed["blobs::tests::a_page_of_uploads_in_flight_does_not_reset_the_sweep"],
            ("chorus-server", ("--lib",)),
        )
        self.assertEqual(parsed["chaos::chaos"], ("chorus-server", ("--test", "sync")))
        self.assertEqual(
            parsed["sparse_current_view_50k_first_screen_stays_within_budget"],
            ("chorus-server", ("--test", "search")),
        )

    def test_perf_test_cmd_targets_single_binary(self):
        self.assertEqual(
            verify.perf_test_cmd("gate", "chaos::chaos", ("chorus-server", ("--test", "sync"))),
            ["cargo", "test", "-p", "chorus-server", "--test", "sync", "--profile", "gate", "--", "--include-ignored", "--exact", "--nocapture", "chaos::chaos"],
        )
        self.assertEqual(
            verify.perf_test_cmd("gate", "orphan", None),
            ["cargo", "test", "--workspace", "--profile", "gate", "--", "--include-ignored", "--exact", "--nocapture", "orphan"],
        )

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
