"""Unit tests for scripts/decisions-index.py."""

import importlib.util
import os
import tempfile
import unittest

SCRIPT_DIR = os.path.dirname(__file__)
SPEC = importlib.util.spec_from_file_location("decisions_index", os.path.join(SCRIPT_DIR, "decisions-index.py"))
decisions_index = importlib.util.module_from_spec(SPEC)
assert SPEC.loader is not None
SPEC.loader.exec_module(decisions_index)


class DecisionsIndexTests(unittest.TestCase):
    def test_sorts_numerically_including_suffix_and_out_of_order_rows(self):
        sample = "\n".join([
            "## Product",
            "| D-010 | Ten **bold** [link](docs/SPEC.md) decision. | Owner |",
            "| D-002 | Two decision. | Spec |",
            "## Architecture",
            "| D-535 | Latest architecture rule. | Owner |",
            "| D-328 | Early late-added rule with `code` formatting. | Owner |",
            "| D-345a | One active tab amendment. | Owner |",
        ])
        rows = decisions_index.parse_rows(sample)
        self.assertEqual([r[2] for r in rows], ["D-002", "D-010", "D-328", "D-345a", "D-535"])
        rendered = decisions_index.render_index(sample)
        self.assertLess(rendered.index("**D-328**"), rendered.index("**D-345a**"))
        self.assertLess(rendered.index("**D-345a**"), rendered.index("**D-535**"))
        self.assertIn("- **D-010** *(Owner)*: Ten bold link decision.", rendered)

    def test_check_index_detects_stale_or_missing_output(self):
        sample = "| D-001 | Alpha rule. | Owner |\n"
        with tempfile.TemporaryDirectory() as tmp:
            dec = os.path.join(tmp, "DECISIONS.md")
            idx = os.path.join(tmp, "DECISIONS_INDEX.md")
            with open(dec, "w", encoding="utf-8", newline="\n") as f:
                f.write(sample)
            ok, expected = decisions_index.check_index(dec, idx)
            self.assertFalse(ok)
            with open(idx, "w", encoding="utf-8", newline="\n") as f:
                f.write(expected)
            ok, _ = decisions_index.check_index(dec, idx)
            self.assertTrue(ok)
            with open(idx, "w", encoding="utf-8", newline="\n") as f:
                f.write(expected + "\nstale\n")
            ok, _ = decisions_index.check_index(dec, idx)
            self.assertFalse(ok)


if __name__ == "__main__":
    unittest.main()
