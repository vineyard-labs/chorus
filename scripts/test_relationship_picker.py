"""D-443. What the relationship screens show and write is core's answer (`relationship_view`):
the drawers read the picker, the lists read the rows, and neither reads an end's role."""

from pathlib import Path
import re
import unittest


ROOT = Path(__file__).resolve().parents[1]
KT = "android/app/src/main/kotlin/garden/vayne/chorus/"
CALLERS = {
    "web/src/lib/ui/ProfileRelationships.svelte": ("relationshipPicker(", "relationshipRows("),
    "web/src/lib/ui/RelationMore.svelte": ("relationshipRows(",),
    "web/src/lib/relationship-rows.ts": ("core.relationshipRows(",),
    KT + "ui/RelationshipsScreen.kt": ("relationshipPicker(",),
    KT + "data/LocalRelationships.kt": ("uniffi.chorus_ffi.relationshipRows(",),
    KT + "ui/RelationMoreSheet.kt": (),
}
ROLE = re.compile(
    r"""(?:\.ends\??\.|(?:opt|get)JSONObject\("ends"\)\??\.)(?:from|peer|to\b|(?:opt|get)JSONArray)|"""
    r"""(?:role\s*:|put\("role",)\s*['"](?:peer|from|to)['"]|"""
    r"""(?:\.role|String\("role"\))\s*[!=]==?\s*['"](?:peer|from|to)['"]|inverse_name|inverseName|directionalOf\(|\.directional\b|Boolean\("directional\"""")


def bypass(source, calls=()):
    # the types list may name a type both ways; a row's label may not be built from it
    source = re.sub(r"picker\.role === '(?:from|to)'", "", source)  # the picker's own answer, shown
    source = re.sub(r"\{#if !type\.is_symmetric && type\.inverse_name\} / \{type\.inverse_name\}\{/if\}", "", source)
    return any(c not in source for c in calls) or bool(ROLE.search(source))


class RelationshipPickerTest(unittest.TestCase):
    def test_callers_use_core(self):
        for path, calls in CALLERS.items():
            source = (ROOT / path).read_text(encoding="utf-8")
            if path.endswith("LocalRelationships.kt"):  # its first half reads and writes types
                source = source.split("internal data class View", 1)[1]
            self.assertFalse(bypass(source, calls), path)
            for planted in ('type.ends.peer.includes(kind)', 'fields.getJSONObject("ends").getJSONArray("to")',
                            'put("role", "to")', "role: 'from'", "e.role !== 'to'", 'optString("role") == "from"',
                            "type.inverseName", "directionalOf(shape)", 'fields.optBoolean("directional", true)'):
                self.assertTrue(bypass(source + planted, calls), planted)
        core = (ROOT / "crates/chorus-core/src/relationship_view.rs").read_text(encoding="utf-8")
        self.assertIn("ends_fit_type(", core.split("pub fn picker(", 1)[1].split("\n}", 1)[0])
        self.assertIn("needs_for(", core.split("fn needs_ident4(", 1)[1].split("\n}", 1)[0])
