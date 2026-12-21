"""D-443. Both add drawers consume the core picker, never the type's raw role lists."""

from pathlib import Path
import re
import unittest


ROOT = Path(__file__).resolve().parents[1]
DRAWERS = (
    "web/src/lib/ui/ProfileRelationships.svelte",
    "android/app/src/main/kotlin/garden/vayne/chorus/ui/RelationshipsScreen.kt",
)


def bypass(source):
    return "relationshipPicker(" not in source or bool(re.search(
        r"""(?:\.ends\??\.|(?:opt|get)JSONObject\("ends"\)\??\.)(?:from|peer|to\b|(?:opt|get)JSONArray)|"""
        r"""(?:role\s*:|put\("role",)\s*['"](?:peer|from|to)['"]""", source))


class RelationshipPickerTest(unittest.TestCase):
    def test_callers_use_the_picker(self):
        for path in DRAWERS:
            source = (ROOT / path).read_text(encoding="utf-8")
            self.assertFalse(bypass(source), path)
            for planted in ('type.ends.peer.includes(kind)', 'fields.getJSONObject("ends").getJSONArray("to")',
                            'put("role", "to")', "role: 'from'"):
                self.assertTrue(bypass(source + planted), planted)
        core = (ROOT / "crates/chorus-core/src/api.rs").read_text(encoding="utf-8")
        picker = core.split("pub fn relationship_picker(", 1)[1].split("\n}", 1)[0]
        self.assertIn("ends_fit_type(", picker)
