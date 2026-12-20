"""Command-line tests for verify.py's changed-stage selection and bundle budgets."""

import contextlib
import io
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

import verify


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
            patch.object(verify, "timing_tests", return_value=[]),
            patch.object(verify, "bundle_budgets"),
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
                    patch.object(verify, "timing_tests", return_value=[]),
                    patch.object(verify, "bundle_budgets"),
                    patch.object(os.path, "isdir", return_value=installed),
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
                        self.assertIn("SKIP", output.getvalue())

    def test_web_rebuilds_bindings_before_checking_and_bundling(self):
        for path in ("web/src/app.ts", "crates/chorus-core/src/lib.rs"):
            with (
                self.subTest(path=path),
                patch.object(sys, "argv", ["verify.py", "--changed=HEAD"]),
                patch.object(verify, "changed_paths", return_value=[path]),
                patch.object(verify, "run") as run,
                patch.object(verify, "timing_tests", return_value=[]),
                patch.object(verify, "bundle_budgets") as budgets,
                patch.object(os.path, "isdir", return_value=True),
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


class PerfArgsTests(unittest.TestCase):
    def test_perf_pass_runs_ignored_benches(self):
        # resolve_500_members and the front benches are #[ignore]d; the perf pass must still run them
        self.assertIn('--include-ignored', verify.perf_args('resolve_500_members'))
        self.assertEqual(verify.perf_args('x')[-1], 'x')

    def test_perf_pass_warms_up_before_timed_tests(self):
        order = []
        with (
            patch.object(sys, "argv", ["verify.py", "--perf", "--changed=HEAD"]),
            patch.object(verify, "changed_paths", return_value=["crates/chorus-core/src/lib.rs"]),
            patch.object(verify, "timing_tests", return_value=["first_budget", "second_budget"]),
            patch.object(verify, "run_perf_warmup", side_effect=lambda p, n, env=None: order.append(("warmup", p, n))),
            patch.object(verify, "run", side_effect=lambda cmd, **kw: order.append(("run", cmd)) if cmd[:2] == ["cargo", "test"] and "first_budget" in cmd or "second_budget" in cmd else None),
            patch.object(verify, "bundle_budgets"),
            patch.object(os.path, "isdir", return_value=False),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            verify.main()
        self.assertEqual(order[0], ("warmup", "gate", "first_budget"))
        self.assertEqual(order[1][0], "run")
        self.assertIn("first_budget", order[1][1])
        self.assertEqual(order[2][0], "run")
        self.assertIn("second_budget", order[2][1])

    def test_perf_warmup_discards_exit_code(self):
        fake = unittest.mock.Mock(returncode=101)
        with (
            patch.object(verify.subprocess, "run", return_value=fake) as sub,
            contextlib.redirect_stdout(io.StringIO()),
        ):
            verify.run_perf_warmup("gate", "first_budget")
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


if __name__ == '__main__':
    unittest.main()
