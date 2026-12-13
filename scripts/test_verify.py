"""Command-line tests for verify.py's changed-stage selection and artifact parsing."""

import contextlib
import io
import json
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
            ["F:/DunBuild/chorus-target/gate/deps/sync-222.exe", "--exact", "--nocapture", "chaos::chaos"],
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


if __name__ == "__main__":
    unittest.main()
