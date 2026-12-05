#!/usr/bin/env python3
"""Keep Kit widget faces backed by theme tokens and style conditions."""

import re
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
KIT = ROOT / "ui/octara-kit/src"
CHECKS = (
    (re.compile(r"\brgba?\s*\("), "use a design token instead of a literal RGB color"),
    (re.compile(r"\btheme\s*\.\s*scheme\s*(?:==|!=)|\bmatch\s+theme\s*\.\s*scheme\b"), "use a style condition for appearance"),
)


def main():
    violations = []
    for path in sorted(KIT.rglob("*.rs")):
        if {"devtools", "tests"}.intersection(path.relative_to(KIT).parts) or path.stem == "tests":
            continue
        text = path.read_text(encoding="utf-8")
        for pattern, message in CHECKS:
            for match in pattern.finditer(text):
                line = text.count("\n", 0, match.start()) + 1
                violations.append(f"{path.relative_to(ROOT)}:{line}: {message}")
    if violations:
        print("\n".join(violations))
        return 1
    print("Kit theme hygiene passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
