#!/usr/bin/env python3
"""Parse opt-in nvdriver startup observations, never certify hardware support."""
import argparse
import hashlib
import json
from pathlib import Path
import re

PREFIX = re.compile(r"\bnvidia_rs\s+([0-9a-f]{4}:[0-9a-f]{2}:[0-9a-f]{2}\.[0-7]):\s+(?:ga10x: )?provenance v1 (.+)$")
BEGIN = re.compile(r"begin attempt=([0-9]+) generation=([0-9]+)")
STAGED = re.compile(r"staged attempt=([0-9]+) role=([01]) version=([0-9]+\.[0-9]+\.[0-9]+) size=([0-9]+) (?:sha256=([0-9a-fA-F]{64})|digest_error=(-[0-9]+))")
FIELDS = {
    "identity (attempt, chip, product, subsystem)": "identity",
    "revisions (attempt, boot42 revisions, pci rev, gmc)": "revisions",
    "engine report (attempt, caps0, caps1, caps2)": "engine_report",
    "memory (attempt, fb bytes, heap base, heap limit)": "memory",
    "bars (attempt, bar0 bytes, bar1 bytes, bar2 bytes)": "bars",
    "limits (attempt, pma bytes, max user va, split vas)": "limits",
}

def bounded(value, maximum=(1 << 64) - 1):
    if not 0 <= value <= maximum:
        raise ValueError("numeric field out of range")
    return value

def parse(raw):
    """One module lifetime per input; a duplicate begin is ambiguous."""
    attempts = {}
    for lineno, line in enumerate(raw.splitlines(), 1):
        match = PREFIX.search(line)
        if not match:
            if re.search(r"\bnvidia_rs\b.*\bprovenance v1\b", line):
                raise ValueError(f"line {lineno}: malformed provenance prefix or truncated record")
            continue
        bdf, record = match.groups()
        try:
            if m := BEGIN.fullmatch(record):
                attempt, generation = (bounded(int(x)) for x in m.groups())
                key = (bdf, attempt)
                if attempt == 0 or key in attempts:
                    raise ValueError("zero or duplicate attempt (separate module lifetimes)")
                attempts[key] = {"bdf": bdf, "attempt": attempt, "generation": generation,
                                 "firmware": {}, "facts": {}}
                continue
            if m := STAGED.fullmatch(record):
                a, role, version, size, digest, error = m.groups()
                row = attempts[(bdf, bounded(int(a)))]
                if role in row["firmware"] or row["facts"] or (role == "1" and "0" not in row["firmware"]):
                    raise ValueError("duplicate or out-of-order staged observation")
                size = bounded(int(size))
                if not size:
                    raise ValueError("zero-sized firmware")
                entry = {"version": version, "size": size}
                if digest:
                    if digest == "0" * 64:
                        raise ValueError("zero digest")
                    entry["sha256"] = digest.lower()
                else:
                    entry["digest_error"] = int(error)
                row["firmware"][role] = entry
                continue
            for label, name in FIELDS.items():
                if record.startswith(label + " "):
                    values = record[len(label)+1:].split()
                    if len(values) != 4 or not all(re.fullmatch(r"[0-9a-f]{1,16}", v) for v in values):
                        raise ValueError("invalid fact tuple")
                    attempt, *facts = [bounded(int(v, 16)) for v in values]
                    row = attempts[(bdf, attempt)]
                    if name in row["facts"]:
                        raise ValueError("duplicate fact")
                    if name == "identity":
                        bounded(facts[0], 0x3ff)
                        bounded(facts[1], 0xffffffff)
                        bounded(facts[2], 0xffffffff)
                    elif name == "revisions":
                        bounded(facts[0], 0xfff)
                        bounded(facts[1], 0xff)
                        bounded(facts[2], 1)
                    elif name == "engine_report":
                        for v in facts:
                            bounded(v, 0xffffffff)
                    elif name == "limits":
                        bounded(facts[2], 1)
                    row["facts"][name] = facts
                    break
            else:
                raise ValueError("unrecognized provenance record")
        except (ValueError, KeyError) as exc:
            raise ValueError(f"line {lineno}: {exc}") from exc
    out = []
    for row in attempts.values():
        missing = sorted(set(FIELDS.values()) - set(row["facts"]))
        gmc = row["facts"].get("revisions", [0, 0, None])[2]
        roles = {"0", "1"} if gmc == 1 else {"0"}
        missing += ["firmware role " + r for r in sorted(roles - set(row["firmware"]))]
        missing += ["firmware role " + r + " digest" for r, x in row["firmware"].items() if "sha256" not in x]
        if gmc == 0 and "1" in row["firmware"]:
            missing.append("unexpected ucodes role for legacy path")
        if len({x["version"] for x in row["firmware"].values()}) > 1:
            missing.append("inconsistent firmware release versions")
        row["capture_complete"] = not missing
        row["missing_or_inconsistent"] = missing
        row["scope"] = "partial observed facts and staged-container hashes; not qualified DeviceScope"
        out.append(row)
    return out

def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("log", type=Path, help="one module lifetime, including the begin records")
    a = p.parse_args()
    try:
        raw = a.log.read_bytes()
        rows = parse(raw.decode("utf-8", errors="strict"))
        print(json.dumps({"schema": 1, "input_sha256": hashlib.sha256(raw).hexdigest(),
                          "attempts": rows, "qualification": "not established"}, indent=2))
        return 0 if rows and all(r["capture_complete"] for r in rows) else 1
    except (OSError, UnicodeError, ValueError) as exc:
        p.error(str(exc))

if __name__ == "__main__":
    raise SystemExit(main())
