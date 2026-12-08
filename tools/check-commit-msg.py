#!/usr/bin/env python3
"""Validate conventional commit subject formatting and forbid AI attribution trailers."""

import re
import sys
from pathlib import Path

SUBJECT_RE = re.compile(
    r"^(feat|fix|chore|refactor|docs|test|perf|ci|build)(\([a-z0-9,._/-]+\))?!?: [a-z0-9].*$"
)
FORBIDDEN_COAUTHOR = re.compile(
    r"^co-authored-by:.*\b(claude|cursor|copilot|gpt|codex|gemini|anthropic|openai|antigravity)\b",
    re.I,
)
FORBIDDEN_TRAILER = re.compile(r"^(made-with|generated-by|assisted-by)\s*:", re.I)


def validate_commit_message(message: str) -> None:
    """Validate commit message subject and trailers; raise ValueError with fix instructions."""
    lines = [
        line.rstrip("\r")
        for line in message.splitlines()
        if not line.lstrip().startswith("#")
    ]
    while lines and not lines[0].strip():
        lines.pop(0)
    if not lines:
        raise ValueError("Empty commit message; expected `type(scope): summary`")

    subject = lines[0]
    if not subject.startswith(("Merge ", "Revert ")):
        if len(subject) > 72:
            raise ValueError(
                f"Commit subject exceeds 72 chars ({len(subject)}): {subject!r}. Shorten the summary."
            )
        if subject.endswith("."):
            raise ValueError(f"Commit subject must not end with a period: {subject!r}")
        if not SUBJECT_RE.match(subject):
            raise ValueError(
                f"Invalid commit subject {subject!r}; use `type(scope): lowercase summary` "
                "(e.g. `fix(engine): clamp negative outline radius`)"
            )

    for lineno, line in enumerate(lines[1:], 2):
        stripped = line.strip()
        if FORBIDDEN_COAUTHOR.match(stripped) or FORBIDDEN_TRAILER.match(stripped):
            raise ValueError(
                f"Forbidden AI attribution trailer at line {lineno}: {stripped!r}. "
                "Remove all Co-authored-by / Made-with / Generated-by / Assisted-by AI lines."
            )


def main() -> None:
    if len(sys.argv) == 2 and sys.argv[1] != "-":
        msg = Path(sys.argv[1]).read_text()
    elif len(sys.argv) <= 2:
        msg = sys.stdin.read()
    else:
        raise SystemExit("Usage: check-commit-msg.py [commit-msg-file | -]")

    try:
        validate_commit_message(msg)
    except ValueError as exc:
        raise SystemExit(str(exc)) from exc


if __name__ == "__main__":
    main()
