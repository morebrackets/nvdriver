#!/usr/bin/env python3
"""Assemble existing physical test reports; never run or authorize hardware tests."""
import argparse
import hashlib
import json
from pathlib import Path
import sys

from qualify_composable_hardware import COMMIT, HEX, checked_report, qualify


def require(condition, message):
    if not condition:
        raise ValueError(message)


def reference(root, name):
    require(isinstance(name, str) and bool(name) and not Path(name).is_absolute(),
            "relative report path required")
    path = (root / name).resolve(strict=True)
    require(path.is_file() and path.is_relative_to(root), "report outside artifact directory")
    return {"path": path.relative_to(root).as_posix(),
            "sha256": hashlib.sha256(path.read_bytes()).hexdigest()}


def assemble_row(directory, commit, arch, impl, *, first_open, parity, performance,
                 host_id, firmware, parity_module_sha256, build_receipt=None):
    """Operator explicitly attests source/module/host/firmware linkage."""
    root = directory.resolve(strict=True)
    require(isinstance(commit, str) and COMMIT.fullmatch(commit), "exact candidate commit required")
    require(type(arch) is int and 0 <= arch <= 0x3f and type(impl) is int and 0 <= impl <= 0xf,
            "invalid architecture tuple")
    require(all(isinstance(v, str) and v.strip() for v in (host_id, firmware)),
            "explicit sanitized host and firmware identity required")
    require(isinstance(parity_module_sha256, str) and HEX.fullmatch(parity_module_sha256),
            "explicit parity module digest required")
    refs = {key: reference(root, name) for key, name in
            (("first_open", first_open), ("parity", parity), ("performance", performance))}
    row = {"arch": arch, "implementation": impl, **refs,
           "first_open_candidate_commit": commit, "parity_candidate_commit": commit,
           "first_open_host_id": host_id, "parity_host_id": host_id,
           "first_open_firmware": firmware, "parity_firmware": firmware,
           "parity_module_sha256": parity_module_sha256}
    if build_receipt is not None:
        row["build_receipt"] = reference(root, build_receipt)
    matrix = {"schema": 2 if build_receipt is not None else 1,
              "candidate_commit": commit, "architectures": [row]}
    return matrix, qualify(matrix, root)


def combine(directory, commit, fragments):
    """Preserve all supplied artifact pins and run the existing full matrix gate."""
    root = directory.resolve(strict=True)
    require(isinstance(commit, str) and COMMIT.fullmatch(commit), "exact candidate commit required")
    require(bool(fragments), "at least one fragment required")
    rows = []
    schema = None
    for name in fragments:
        fragment = checked_report(root, reference(root, name))
        require(type(fragment.get("schema")) is int and fragment["schema"] in (1, 2) and
                fragment.get("candidate_commit") == commit, "fragment schema or candidate commit mismatch")
        require(schema is None or schema == fragment["schema"], "mixed fragment schemas")
        schema = fragment["schema"]
        entries = fragment.get("architectures")
        require(isinstance(entries, list) and len(entries) == 1, "each fragment must contain exactly one row")
        rows.append(entries[0])
    matrix = {"schema": schema, "candidate_commit": commit, "architectures": rows}
    return matrix, qualify(matrix, root)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--artifact-dir", type=Path, required=True)
    p.add_argument("--candidate-commit", required=True)
    sub = p.add_subparsers(dest="mode", required=True)
    row = sub.add_parser("row", help="assemble one caller-attested tester fragment")
    row.add_argument("--arch", type=lambda v: int(v, 0), required=True)
    row.add_argument("--implementation", type=lambda v: int(v, 0), required=True)
    for key in ("first-open", "parity", "performance", "host-id", "firmware", "parity-module-sha256"):
        row.add_argument("--" + key, required=True)
    row.add_argument("--build-receipt", help="pinned audited build receipt; selects schema 2")
    row.add_argument("--attest-report-linkage", action="store_true", required=True,
                     help="affirm actual report linkage; not an independent attestation")
    merge = sub.add_parser("combine", help="revalidate single-row fragments against shared artifact root")
    merge.add_argument("fragments", nargs="+")
    args = p.parse_args()
    try:
        if args.mode == "row":
            matrix, verdict = assemble_row(args.artifact_dir, args.candidate_commit,
                args.arch, args.implementation, first_open=args.first_open, parity=args.parity,
                performance=args.performance, host_id=args.host_id, firmware=args.firmware,
                parity_module_sha256=args.parity_module_sha256, build_receipt=args.build_receipt)
            # A validated fragment is intentionally NOT a passing matrix.
            ok = not verdict["rows"][0]["blockers"]
        else:
            matrix, verdict = combine(args.artifact_dir, args.candidate_commit, args.fragments)
            ok = verdict["passes_declared_checks"]
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as exc:
        p.error(str(exc))
    print(json.dumps(verdict, indent=2), file=sys.stderr)
    if ok:
        print(json.dumps(matrix, indent=2))
    return 0 if ok else 1


if __name__ == "__main__":
    raise SystemExit(main())
