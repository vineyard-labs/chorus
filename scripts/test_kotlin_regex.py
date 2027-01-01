"""Android's regex engine (ICU) refuses a bare `{` or `}` that Java on the PC reads as itself, so a pattern can
pass every unit test and crash the app (RemapShare.fillCopy, 2027-01-02). This scans the app's patterns instead.

It reads the Kotlin outside `src/test` and finds `Regex(…)`, `Pattern.compile(…)`, `.toRegex()` and `.toPattern()`.
A pattern that is one string literal without a template is inspected, with the string's escapes undone. Any other
one (joined strings, `${…}` or `$name`, a variable, a function reference) can't be read here, so it is refused too,
unless READ_BY_HAND lists its line. What makes a pattern by another name (an import alias, a helper, Java code) is
not found. Only braces are judged: ICU differs from Java in other ways as well."""

from pathlib import Path
import re
import unittest


ROOT = Path(__file__).resolve().parents[1]
# (path from the repo's root, the line as written): patterns this can't read, which somebody has tried on Android.
READ_BY_HAND = set()

# what may hold or carry a brace: an escape (`\p{L}`, `\x{1F600}`, `\{`), then a quantifier
FINE = re.compile(r'\\[pPxN]\{[^{}]*\}|\\k<\w+>|\\.|\{\d+(?:,\d*)?\}', re.S)
WORD = re.compile(r'`[^`\n]+`|[^\W\d]\w*')
SKIP = re.compile(r'\s+|//[^\n]*')
CHAR = re.compile(r"'(?:\\u[0-9a-fA-F]{4}|\\.|[^\\'\n])'")
QUOTES = re.compile('"+')
ESCAPES = {'t': '\t', 'b': '\b', 'n': '\n', 'r': '\r'}
OPEN, CLOSE = '([{', ')]}'


def tokens(source, at=0, inside=False):
    """Kotlin as `(kind, value, offset)`, without spaces and comments, and where it ended. Kinds: 'str' (its text, or
    None with a template in it), 'word', 'op'. `inside` a template it ends at the closing brace. The code in
    templates is looked at too: its tokens follow the string, behind a ';'."""
    out, depth = [], 0
    while at < len(source):
        if m := SKIP.match(source, at) or CHAR.match(source, at):
            at = m.end()
        elif source.startswith('/*', at):
            nested, at = 1, at + 2  # Kotlin's comments nest
            while nested and at < len(source):
                step = {'/*': 1, '*/': -1}.get(source[at:at + 2], 0)
                nested, at = nested + step, at + (2 if step else 1)
        elif source[at] == '"':
            text, end, code = string(source, at)
            out += [('str', text, at), *([('op', ';', at), *code, ('op', ';', at)] if code else [])]
            at = end
        elif m := WORD.match(source, at):
            out.append(('word', m[0].strip('`'), at))
            at = m.end()
        else:
            if inside and source[at] == '}' and depth == 0:
                break
            depth += {'{': 1, '}': -1}.get(source[at], 0)
            out.append(('op', source[at], at))
            at += 1
    return out, at


def string(source, at):
    """The string literal at [at]: its text (None when a template is part of it), its end, the code in its templates."""
    raw = source.startswith('"""', at)
    # `$$"…"` moves what a template looks like: not read
    text, code, plain = [], [], source[at - 1:at] != '$'
    at += 3 if raw else 1
    while at < len(source):
        c = source[at]
        if c == '"':
            run = QUOTES.match(source, at).end() - at
            if not raw:
                return (''.join(text) if plain else None), at + 1, code
            if run >= 3:  # the last three close it
                return (''.join(text) + '"' * (run - 3) if plain else None), at + run, code
            text.append('"' * run)
            at += run
        elif c == '\\' and not raw:
            if source[at + 1:at + 2] == 'u':
                text.append(chr(int(source[at + 2:at + 6], 16)))
                at += 6
            else:
                text.append(ESCAPES.get(source[at + 1], source[at + 1]))
                at += 2
        elif source.startswith('${', at):
            more, end = tokens(source, at + 2, inside=True)
            plain, code, at = False, [*code, *more, ('op', ';', at)], end + 1
        elif c == '$' and WORD.match(source, at + 1):
            plain, at = False, WORD.match(source, at + 1).end()
        else:
            text.append(c)
            at += 1
    raise ValueError('a string that does not end')


def literal(part):
    """The text of an expression that is one readable string, in brackets or not; else None."""
    while len(part) > 2 and part[0][1] == '(' and part[-1][1] == ')' and part[0][0] == part[-1][0] == 'op':
        part = part[1:-1]
    return part[0][1] if len(part) == 1 and part[0][0] == 'str' else None


def argument(toks, i):
    """The first argument of the call whose `(` is at [i]."""
    depth, start = 0, i + 1
    for j in range(start, len(toks)):
        kind, value, _ = toks[j]
        if kind != 'op':
            continue
        if depth == 0 and value in (',', ')'):
            part = toks[start:j]
            return part[2:] if [t[1] for t in part[:2]] == ['pattern', '='] else part
        depth += (value in OPEN) - (value in CLOSE)
    return []


def receiver(toks, dot):
    """What stands before the `.` at [dot], when that is a string or something in brackets; else nothing."""
    end = dot - 1 if dot and toks[dot - 1][:2] != ('op', '?') else dot - 2
    if end < 0 or toks[end][0] == 'str':
        return toks[end:end + 1] if end >= 0 else []
    if toks[end][:2] != ('op', ')'):
        return []
    depth = 0
    for j in range(end, -1, -1):
        if toks[j][0] == 'op':
            depth += (toks[j][1] in CLOSE) - (toks[j][1] in OPEN)
        if depth == 0:
            called = j and (toks[j - 1][0] == 'word' or toks[j - 1][1] in (')', ']', '>'))
            return [] if called else toks[j:end + 1]
    return []


def patterns(source):
    """`(line, text)` of each pattern; the text is None where it can't be read."""
    toks, _ = tokens(source)
    name = [t[1] if t[0] == 'word' else None for t in toks]
    op = [t[1] if t[0] == 'op' else None for t in toks] + [None, None]
    for i, word in enumerate(name):
        before, call = op[i - 1] if i else None, op[i + 1] == '('
        if word is None or i and name[i - 1] in ('fun', 'class') or i > 2 and before == '.' and name[i - 3] == 'fun':
            continue  # declared, not used
        reference = before == ':' and i > 1 and op[i - 2] == ':'
        if word == 'Regex' and (call or reference) or word == 'compile' and before == '.' and name[i - 2] == 'Pattern':
            text = literal(argument(toks, i + 1)) if call else None
        elif word in ('toRegex', 'toPattern') and (call or reference):
            text = literal(receiver(toks, i - 1)) if before == '.' else None
        else:
            continue
        at = toks[i][2]
        end = source.find('\n', at)
        yield source[source.rfind('\n', 0, at) + 1:end if end >= 0 else None].strip(), text


def refused(pattern):
    """Whether Android may refuse it: a brace is left that is neither escaped nor part of `{m,n}`."""
    return bool(re.search(r'[{}]', FINE.sub('', pattern)))


class KotlinRegexTests(unittest.TestCase):
    def found(self, source):
        return [text for _, text in patterns(source)]

    def test_the_apps_patterns_escape_their_braces(self):
        # unit tests run on the PC's Java; everything else may run on a phone
        files = [p for p in (ROOT / 'android').glob('*/src/**/*.kt') if 'src/test/' not in p.as_posix()]
        found = [(p.relative_to(ROOT).as_posix(), *pattern) for p in files for pattern in patterns(p.read_text(encoding='utf-8'))]
        self.assertGreater(len(found), 30, 'the scan no longer finds the patterns')
        self.assertEqual([f'{p}: {line}' for p, line, text in found if text is not None and refused(text)], [],
                         'escape { and } in these: \\{ and \\}')
        unread = {(p, line) for p, line, text in found if text is None}
        self.assertEqual(unread - READ_BY_HAND, set(), 'write these as one plain string, or try them on Android and list them')
        self.assertEqual(READ_BY_HAND - unread, set(), 'listed, but not there any more')

    def test_what_it_refuses(self):
        for source in (r'Regex("\\{(\\w+)}")', r'Regex("""\{(\w+)}""")', r'Regex("{a}")', r'"\\{x}".toRegex()', r'Regex("a{,3}")',
                       '"""x}""".toRegex(RegexOption.IGNORE_CASE)', r'java.util.regex.Pattern.compile("}")', r'"a}".toPattern()',
                       'Regex(\n    "[{}]",\n    RegexOption.MULTILINE)', r'Regex(pattern = "}")', r'("x}").toRegex()', r'(("x}"))?.toRegex()',
                       r'Regex(("}"))', r'Regex("x\u007d")', r'Regex("\u007bx")', 'Regex("""a"}""""")', r'Regex(/* a "quote */ "}")',
                       r'"x" + "}".toRegex()', r'"${Regex("}")}"'):
            self.assertEqual([t is not None and refused(t) for t in self.found(source)], [True], source)

    def test_what_it_takes(self):
        for source in (r'Regex("\\{(\\w+)\\}")', r'Regex("""\{(\w+)\}""")', r'Regex("[0-9a-f]{64}$")', r'Regex("a{2,}b{1,32}")',
                       r'Regex("[^\\p{L}\\p{N}_.-]+")', r'Regex("""<path d="([^"]*)"""")', r'Regex("\\\u007d")', r'("a{2}").toRegex()',
                       r'Regex("a") + "}"', r'Regex("a", setOf(x("}")))'):
            self.assertEqual([t is not None and not refused(t) for t in self.found(source)], [True], source)

    def test_what_it_cannot_read_is_never_guessed(self):
        for source in (r'Regex("x" + "}")', r'Regex("a" + "b")', r'("x" + "}").toRegex()', r'Regex("${Regex.escape("x")}}")',
                       'Regex("""a{${min},${max}}""")', r'Regex("$name}")', r'Regex("a$name")', r'Regex(pattern)', r'text.toRegex()',
                       r'escape("}").toRegex()', r'Regex("""a""".trimIndent())', r'names.map(::Regex)', r'names.map(String::toRegex)',
                       r'with("}") { toRegex() }', r'Regex($$"a$x}")', r'Regex(option = X, pattern = "}")'):
            self.assertEqual(self.found(source), [None], source)

    def test_what_is_no_pattern(self):
        for source in (r'// Regex("}")', r'/* a /* b */ Regex("}") */', r'''"Regex(\"}\")"''', '"""Regex("}")"""', r'Regex.escape("}")',
                       r'fun String.toRegex(): Regex = other', r'val r: Regex = other', "val c = '\"'; val d = '}'"):
            self.assertEqual(self.found(source), [], source)


if __name__ == '__main__':
    unittest.main()
