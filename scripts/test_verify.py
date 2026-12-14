"""Command-line tests for verify.py's changed-stage selection."""

import contextlib
import io
import sys
import unittest
from unittest.mock import patch

import verify


class ChangedBaseTests(unittest.TestCase):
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


if __name__ == '__main__':
    unittest.main()
