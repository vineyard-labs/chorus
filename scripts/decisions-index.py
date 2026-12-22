#!/usr/bin/env python3
"""Generate or verify docs/DECISIONS_INDEX.md from docs/DECISIONS.md.

    python scripts/decisions-index.py          # regenerate docs/DECISIONS_INDEX.md
    python scripts/decisions-index.py --check  # exit 1 if out of date
"""
import argparse
import os
import re
import sys

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), '..'))
DECISIONS_PATH = os.path.join(ROOT, 'docs', 'DECISIONS.md')
INDEX_PATH = os.path.join(ROOT, 'docs', 'DECISIONS_INDEX.md')
ROW_RE = re.compile(r'^\|\s*(D-(\d+)([a-z]?))\s*\|(.*)$')


def clean_summary(text, limit=96):
    """Turn a Markdown decision cell into a compact single-line summary."""
    plain = re.sub(r'\[([^\]]+)\]\([^)]+\)', r'\1', text)
    plain = plain.replace('**', '').replace('__', '').replace('`', '')
    plain = re.sub(r'\s+', ' ', plain).strip()
    if len(plain) <= limit:
        return plain
    cut = plain[: limit - 1].rsplit(' ', 1)[0]
    if len(cut) < limit // 2:
        cut = plain[: limit - 1]
    return cut.rstrip(' ,;:') + '…'


def parse_rows(markdown):
    """Return sorted list of (num, suffix, id_str, section, source, summary)."""
    section = 'General'
    rows = []
    for line in markdown.splitlines():
        if line.startswith('## '):
            section = line[3:].strip()
            continue
        m = ROW_RE.match(line)
        if not m:
            continue
        did, num_s, suffix, rest = m.groups()
        parts = [p.strip() for p in rest.split('|')]
        decision = parts[0] if parts else ''
        source = parts[1] if len(parts) > 1 else ''
        rows.append((int(num_s), suffix, did, section, source, clean_summary(decision)))
    rows.sort(key=lambda r: (r[0], r[1]))
    return rows


def render_index(markdown):
    """Build docs/DECISIONS_INDEX.md text from docs/DECISIONS.md content."""
    rows = parse_rows(markdown)
    out = [
        '# Decisions Index',
        '',
        'Generated from [DECISIONS.md](DECISIONS.md) by `scripts/decisions-index.py` (never edit by hand).',
        f'All {len(rows)} entries sorted numerically (including rows added out of order in `DECISIONS.md`).',
        'Look up full text and rationale in `DECISIONS.md` by `D-xxx` only when touching that rule.',
        '',
    ]
    bucket = None
    for num, _suffix, did, section, source, summary in rows:
        b_start = (num // 100) * 100
        b_label = f'D-{b_start:03d}–D-{b_start + 99:03d}' if b_start > 0 else 'D-001–D-099'
        if b_label != bucket:
            if bucket is not None:
                out.append('')
            bucket = b_label
            out.append(f'## {bucket}')
            out.append('')
        src = f' *({source})*' if source else ''
        out.append(f'- **{did}**{src}: {summary}')
    out.append('')
    return '\n'.join(out)


def check_index(decisions_path=DECISIONS_PATH, index_path=INDEX_PATH):
    with open(decisions_path, encoding='utf-8') as f:
        expected = render_index(f.read())
    if not os.path.exists(index_path):
        return False, expected
    with open(index_path, encoding='utf-8') as f:
        actual = f.read()
    return actual == expected, expected


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--check', action='store_true', help='Fail if DECISIONS_INDEX.md is out of date')
    args = parser.parse_args()

    ok, expected = check_index()
    if args.check:
        if not ok:
            print('✗ failed: docs/DECISIONS_INDEX.md is stale; run `python scripts/decisions-index.py`', file=sys.stderr)
            sys.exit(1)
        count = len(parse_rows(open(DECISIONS_PATH, encoding='utf-8').read()))
        print(f'decisions-index: {count} decisions indexed in docs/DECISIONS_INDEX.md')
        return
    with open(INDEX_PATH, 'w', encoding='utf-8', newline='\n') as f:
        f.write(expected)
    count = len(parse_rows(open(DECISIONS_PATH, encoding='utf-8').read()))
    print(f'wrote docs/DECISIONS_INDEX.md ({count} entries, {len(expected.encode("utf-8"))} bytes)')


if __name__ == '__main__':
    main()
