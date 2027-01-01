"""Android's regex engine (ICU) refuses a bare `{` or `}` that Java on the PC reads as itself, so a pattern can
pass every unit test and crash the app (RemapShare.fillCopy, 2027-01-02). This scans the app's patterns instead."""

from pathlib import Path
import re
import unittest


ROOT = Path(__file__).resolve().parents[1]
STRING = r'"""(?P<raw>.*?)"""(?!")|"(?P<plain>(?:[^"\\\n]|\\.)*)"'
CALL = re.compile(rf'(?:\bRegex|\.toRegex|\.toPattern|\bPattern\.compile)\s*\(\s*(?:pattern\s*=\s*)?(?:{STRING})?', re.S)
BEFORE = re.compile(rf'(?:{STRING})\s*(?:\.trimIndent\(\)\s*)?\.to(?:Regex|Pattern)\b', re.S)
# a template's braces are Kotlin's, not the pattern's
TEMPLATE = re.compile(r'\$\{[^{}]*\}')
# what may hold or carry a brace: an escape (`\p{L}`, `\x{1F600}`, `\{`), then a quantifier
FINE = re.compile(r'\\[pPxN]\{[^{}]*\}|\\k<\w+>|\\.|\{\d+(?:,\d*)?\}', re.S)


def patterns(source):
    """Every pattern written as a literal, as the regex engine gets it."""
    for m in [*CALL.finditer(source), *BEFORE.finditer(source)]:
        if m['raw'] is not None:
            yield TEMPLATE.sub('', m['raw'])
        elif m['plain'] is not None:
            # the string's own escapes: `\\` is one backslash, `\$` a dollar
            yield re.sub(r'\\(.)', r'\1', TEMPLATE.sub('', m['plain']), flags=re.S)


def refused(pattern):
    """Whether Android may refuse it: a brace is left that is neither escaped nor part of `{m,n}`."""
    return bool(re.search(r'[{}]', FINE.sub('', pattern)))


class KotlinRegexTests(unittest.TestCase):
    def test_the_apps_patterns_escape_their_braces(self):
        # unit tests run on the PC's Java; everything else may run on a phone
        files = [p for p in (ROOT / 'android').glob('*/src/**/*.kt') if 'src/test/' not in p.as_posix()]
        found = [(p, pattern) for p in files for pattern in patterns(p.read_text(encoding='utf-8'))]
        self.assertGreater(len(found), 30, 'the scan no longer finds the patterns')
        self.assertEqual([f'{p.relative_to(ROOT).as_posix()}: {pattern}' for p, pattern in found if refused(pattern)], [],
                         'escape { and } in these: \\{ and \\}')

    def test_what_it_refuses(self):
        for source in (r'Regex("\\{(\\w+)}")', r'Regex("""\{(\w+)}""")', r'Regex("{a}")', r'"\\{x}".toRegex()', r'Regex("a{,3}")',
                       '"""x}""".toRegex(RegexOption.IGNORE_CASE)', r'java.util.regex.Pattern.compile("}")', r'"a}".toPattern()',
                       'Regex(\n    "[{}]",\n    RegexOption.MULTILINE)', r'Regex(pattern = "}")'):
            self.assertEqual([refused(p) for p in patterns(source)], [True], source)

    def test_what_it_takes(self):
        for source in (r'Regex("\\{(\\w+)\\}")', r'Regex("""\{(\w+)\}""")', r'Regex("[0-9a-f]{64}$")', r'Regex("a{2,}b{1,32}")',
                       r'Regex("[^\\p{L}\\p{N}_.-]+")', r'Regex("""^${name}\d+$""")', r'Regex("""<path d="([^"]*)"""")'):
            self.assertEqual([refused(p) for p in patterns(source)], [False], source)


if __name__ == '__main__':
    unittest.main()
