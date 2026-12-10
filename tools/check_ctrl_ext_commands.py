#!/usr/bin/env python3
"""Check the REA-derived control batches for duplicate command IDs.

Each `ctrl_ext*.rs` batch declares `CMD_*` constants and dispatches them in a
single match. The batches run in a fixed `.or_else()` order, so a duplicated
value silently makes the later handler dead code. This gate makes the
uniqueness invariant explicit; it is cheap enough to run with the other
`tools/check_*` gates.

Every `CMD_*` declaration must be a one-line `u32` integer literal. Decimal,
hex, binary and octal literals are accepted (with optional `u32` suffix); any
other expression is rejected rather than skipped, so a declaration the parser
does not understand cannot hide a duplicate.
"""

from __future__ import annotations

import re
import sys
from collections import defaultdict
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
RMAPI = ROOT / "src/nvidia/src/rmapi"

# One-line declarations only; the batches use one line per command.
DECL = re.compile(
    r"^\s*(?:pub(?:\([^)]*\))?\s+)?const\s+(CMD_[A-Z0-9_]+)\s*:\s*u32\s*=\s*([^;]+);\s*(?://.*)?$",
    re.MULTILINE,
)
# Used to find a declaration that the stricter pattern cannot parse.
DECL_START = re.compile(
    r"^\s*(?:pub(?:\([^)]*\))?\s+)?const\s+(CMD_[A-Z0-9_]+)\b",
    re.MULTILINE,
)
VALUE = re.compile(
    r"^(0[xX][0-9a-fA-F_]+|0[bB][01_]+|0[oO][0-7_]+|[0-9][0-9_]*)(?:_?u32)?$"
)


def parse_value(raw: str) -> int:
    """Parse one Rust integer literal, rejecting expressions and overflow."""
    text = raw.strip()
    match = VALUE.match(text)
    if match is None:
        raise ValueError(f"unsupported value `{text}`; use a single integer literal")
    literal = match.group(1).replace("_", "")
    lowered = literal.lower()
    if lowered.startswith("0x"):
        value = int(literal, 16)
    elif lowered.startswith("0b"):
        value = int(literal, 2)
    elif lowered.startswith("0o"):
        value = int(literal, 8)
    else:
        value = int(literal, 10)
    if value > 0xFFFF_FFFF:
        raise ValueError(f"value `{text}` does not fit u32")
    return value


def line_of(text: str, position: int) -> int:
    return text.count("\n", 0, position) + 1


def main() -> int:
    files = sorted(RMAPI.glob("ctrl_ext*.rs"))
    if not files:
        print(f"no ctrl_ext*.rs under {RMAPI}", file=sys.stderr)
        return 1

    by_value: dict[int, list[tuple[str, str]]] = defaultdict(list)
    by_name: dict[str, list[tuple[str, int]]] = defaultdict(list)
    total = 0
    for path in files:
        text = path.read_text(encoding="utf-8")
        declarations = list(DECL.finditer(text))
        starts = list(DECL_START.finditer(text))
        if len(declarations) != len(starts):
            parsed = {declaration.start() for declaration in declarations}
            for start in starts:
                if start.start() not in parsed:
                    print(
                        f"{path.name}:{line_of(text, start.start())}: "
                        f"{start.group(1)}: declaration must be a one-line "
                        "`u32` integer literal",
                        file=sys.stderr,
                    )
            return 1

        found = 0
        for declaration in declarations:
            name = declaration.group(1)
            try:
                value = parse_value(declaration.group(2))
            except ValueError as error:
                print(
                    f"{path.name}:{line_of(text, declaration.start())}: "
                    f"{name}: {error}",
                    file=sys.stderr,
                )
                return 1
            by_value[value].append((path.name, name))
            by_name[name].append((path.name, value))
            found += 1
        if found == 0:
            print(f"{path.name}: no CMD_* declarations found", file=sys.stderr)
            return 1
        total += found

    failed = False
    for value, owners in sorted(by_value.items()):
        if len(owners) > 1:
            print(f"duplicate command value 0x{value:08x}:", file=sys.stderr)
            for file, name in owners:
                print(f"  {file}: {name}", file=sys.stderr)
            failed = True
    for name, owners in sorted(by_name.items()):
        if len(owners) > 1:
            print(f"duplicate command name {name}:", file=sys.stderr)
            for file, value in owners:
                print(f"  {file}: 0x{value:08x}", file=sys.stderr)
            failed = True

    if failed:
        return 1
    print(f"{total} command IDs across {len(files)} batches, all unique")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
