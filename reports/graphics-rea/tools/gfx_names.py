#!/usr/bin/env python3
"""R8 seed: name every graphics-delta step from the public 580.178.04 headers [S] and mark whether
the Rust RM already knows the class/control number. Usage: gfx_names.py OPEN_580_ROOT R0.md -o OUT.md"""
import argparse, glob, os, re, sys
ap = argparse.ArgumentParser(); ap.add_argument("root"); ap.add_argument("r0"); ap.add_argument("-o", required=True)
ap.add_argument("--rs", default="src/nvidia/src"); a = ap.parse_args()
inc = os.path.join(a.root, "src/common/sdk/nvidia/inc")
d = re.compile(r"#define\s+(\w+)\s+\(?\s*(0x[0-9a-fA-F]+)[uU]?\s*\)?\s*(?://.*|/\*.*)?$")
cls, cmd = {}, {}
for f in glob.glob(inc + "/class/cl*.h"):
    for l in open(f, errors="ignore"):
        m = d.match(l.strip())
        if m and not re.search(r"_(\w*(MASK|SHIFT|OFFSET|SIZE)|\d+)$", m[1]) and len(m[2]) <= 6 and m[2].lower() != "0x0": cls.setdefault(int(m[2], 16), m[1])
for f in glob.glob(inc + "/ctrl/**/*.h", recursive=True):
    for l in open(f, errors="ignore"):
        m = d.match(l.strip())
        if m and "_CTRL_CMD_" in m[1] and not m[1].endswith("_NULL"): cmd.setdefault(int(m[2], 16), m[1])
rs = "".join(open(p, errors="ignore").read() for p in glob.glob(a.rs + "/**/*.rs", recursive=True)).lower()
seen = {}
for l in open(a.r0):
    m = re.search(r"`(alloc class|control cmd|ioctl node=(\S+) nr)=?(\S+?)(?: size=\d+)?`", l)
    if m and re.search(r"\| (\d+) \|", l):
        k = ("alloc" if m[1].startswith("alloc") else "control" if m[1].startswith("control") else "ioctl:" + m[2], m[3]); seen[k] = 1
out = ["# R8 seed: graphics-delta steps, named from public 580.178.04 headers [S], vs the Rust RM\n",
       "| kind | id | name [S] | in Rust sources |\n|---|---|---|---|"]
miss = 0
for (k, v) in sorted(seen):
    if k.startswith("ioctl"): out.append(f"| {k} | {v} | | n/a |"); continue
    n = int(v, 16); name = (cls if k == "alloc" else cmd).get(n, "?")
    have = n >= 0x1000 and re.search(rf"\b{n:#x}\b", rs) is not None; short = n < 0x1000; miss += not have; y = "yes" if have else ("(short id: unchecked)" if short else "**NO**"); miss -= short
    out.append(f"| {k} | {n:#x} | {name} | {y} |")
out.append(f"\n{miss} class/control ids not found as a literal in {a.rs} (literal grep: a table-driven or generated hit can be missed; verify before acting).")
open(a.o, "w").write("\n".join(out) + "\n"); print("\n".join(out))
