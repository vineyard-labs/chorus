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
            ["cargo", "test", "-p", "chorus-server", "--test", "sync", "--profile", "gate", "--", "--exact", "--nocapture", "chaos::chaos"],
        )
        self.assertEqual(
            verify.perf_test_cmd("gate", "orphan", None),
            ["cargo", "test", "--workspace", "--profile", "gate", "--", "--exact", "--nocapture", "orphan"],
        )


if __name__ == "__main__":
    unittest.main()
