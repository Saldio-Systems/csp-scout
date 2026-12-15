#!/usr/bin/env python3
"""Fails when a pull request changes or removes existing tests (ADR 0023).

Adding tests is free. Changing or deleting lines of existing tests, or skipping them, needs a reason
with a concrete example in the pull request and the label `test-change-approved` from a maintainer.

Usage: test-guard.py <base> [<head>]   check <head> (default HEAD) against its merge base with <base>
       test-guard.py --self-test
"""
import re
import subprocess
import sys

# Changing these could switch the guard off, so they count as tests.
GUARD = ('.github/workflows/test-guard.yml', 'scripts/test-guard.py')
HUNK = re.compile(r'^@@ -(\d+)(?:,(\d+))? \+')
# Added lines that switch an existing test off. `#[ignore]` is not listed: CI runs ignored tests too.
SKIP = re.compile(r'\b(it|test|describe)\.(skip|todo|fails|skipIf|runIf)\b|\bx(it|describe)\(')


def git(*args: str) -> str:
    return subprocess.run(['git', *args], check=True, capture_output=True, text=True).stdout


def test_start(base: str, path: str) -> int | None:
    """First line of the test part of `path` in `base`; None when the file holds no tests there."""
    if path.startswith(('frontend/test/', 'backend/tests/')) or path in GUARD:
        return 1
    if path.startswith('backend/') and path.endswith('.rs'):
        try:
            src = git('show', f'{base}:{path}')
        except subprocess.CalledProcessError:
            return None  # new file
        # Each Rust file keeps its one test module at the end (checked when this guard was added).
        for n, line in enumerate(src.splitlines(), 1):
            if line.strip() == '#[cfg(test)]':
                return n
    return None


def findings(diff: str, start: int) -> list[str]:
    """Changed or removed base lines at or after `start`, and added skip markers, in a `git diff -U0`."""
    out = []
    in_tests = False
    for line in diff.splitlines():
        m = HUNK.match(line)
        if m:
            first, count = int(m[1]), int(m[2] or 1)
            in_tests = first + max(count, 1) > start  # a pure addition sits after line `first`
            changed = [n for n in range(first, first + count) if n >= start]
            if changed:
                out.append(f'line {changed[0]}' if len(changed) == 1 else f'lines {changed[0]}-{changed[-1]}')
        elif in_tests and line.startswith('+') and not line.startswith('+++') and SKIP.search(line):
            out.append(f'skips a test: {line[1:].strip()}')
    return out


def main(base: str, head: str = 'HEAD') -> int:
    mb = git('merge-base', base, head).strip()
    report = []
    for path in git('diff', '--name-only', '--no-renames', mb, head).split():
        start = test_start(mb, path)
        if start is None:
            continue
        found = findings(git('diff', '-U0', '--no-renames', mb, head, '--', path), start)
        report += [f'{path}: {f}' for f in found]
    if not report:
        print('No existing test was changed.')
        return 0
    print('Existing tests were changed or skipped:\n  ' + '\n  '.join(report))
    print(
        '\nA failing test is fixed in the code, not in the test. If the test itself is wrong, explain why in the'
        "\npull request under 'Changes to existing tests', with a concrete example, and ask a maintainer for the"
        '\nlabel test-change-approved. See docs/adr/0023-existing-tests-change-only-with-approval.md.'
    )
    return 1


def self_test() -> None:
    # Pure addition after line 10, inside the tests (start 5): allowed.
    assert findings('@@ -10,0 +11,2 @@\n+  #[test]\n+  fn new() {}', 5) == []
    # Changed line 12 and removed lines 20-21, tests from 5.
    assert findings('@@ -12 +12 @@\n-a\n+b\n@@ -20,2 +19,0 @@\n-x\n-y', 5) == ['line 12', 'lines 20-21']
    # Changes before the test module are code, not tests.
    assert findings('@@ -3,2 +3,2 @@\n-a\n-b\n+c\n+d', 5) == []
    # A skip marker added to the tests is reported; the same text in code is not.
    assert findings("@@ -9,0 +10 @@\n+it.skip('x', () => {})", 5) == ["skips a test: it.skip('x', () => {})"]
    assert findings("@@ -1,0 +2 @@\n+const s = 'it.skip('", 5) == []
    assert findings('@@ -9,0 +10 @@\n+xit("x")', 1) == ['skips a test: xit("x")']
    print('self-test ok')


if __name__ == '__main__':
    if sys.argv[1:] == ['--self-test']:
        self_test()
    elif len(sys.argv) in (2, 3):
        sys.exit(main(*sys.argv[1:]))
    else:
        sys.exit(__doc__)
