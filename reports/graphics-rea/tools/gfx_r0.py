#!/usr/bin/env python3
"""R0: what the stock driver does for graphics beyond a compute-only baseline.

  gfx_r0.py [--baseline REGEX] [--ignore REGEX] [-o OUT.md] CAPTURE...

CAPTURE is a raw nv_ioctl_capture .jsonl (one run) or a golden .json (replay_diff.py golden).
Runs named NAME.1, NAME.2, ... are grouped as NAME. Every step seen in a group matching
--baseline (default: compute-baseline|cuda-basic) is subtracted from the other groups; what is
left is what graphics needs on top of compute. Statuses other than 0 are kept: a stock probe
that fails tells us what the driver gates. Handles, addresses and pids are never compared
(same step model as replay_diff.py).
"""
import argparse
import collections
import json
import os
import re
import sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", "..", "..", "tools", "ioctl_capture"))
import replay_diff as rd  # noqa: E402

CLASS_NAMES = {
    0x0: "NV01_ROOT", 0x41: "NV01_ROOT_CLIENT", 0x80: "NV01_DEVICE_0", 0x2080: "NV20_SUBDEVICE_0",
    0x902D: "FERMI_TWOD_A", 0x90F1: "FERMI_VASPACE_A", 0xC397: "VOLTA_A (3D)", 0xC56F: "AMPERE_CHANNEL_GPFIFO_A",
    0xC797: "AMPERE_B (3D)", 0xC7B5: "AMPERE_DMA_COPY_B", 0xC997: "ADA_A (3D)", 0xC9C0: "ADA_COMPUTE_A",
}


def group_name(name):
    return re.sub(r"\.\d+$", "", name)


def load(paths):
    groups = collections.defaultdict(list)  # group -> one step list per run
    for p in paths:
        if p.endswith(".json"):
            with open(p) as f:
                for n, steps in json.load(f)["workloads"].items():
                    groups[group_name(n)].append(steps)
        else:
            groups[group_name(os.path.basename(p).removesuffix(".jsonl"))].append(rd.load_raw(p))
    return groups


def ident(step):
    k = rd.key(step)
    if step["kind"] in ("alloc", "control"):
        k += f" size={step['size']}"
    return k


def fmt(v):
    return f"{v:#x}" if isinstance(v, int) else str(v)


def delta(groups, base_re, ignore_re=None):
    """{group: {ident: {step, first, runs, per_run, status}}} for steps absent from every baseline group."""
    base = {ident(s) for g, runs in groups.items() if re.search(base_re, g) for r in runs for s in r}
    out = {}
    for g, runs in groups.items():
        if re.search(base_re, g) or (ignore_re and re.search(ignore_re, g)):
            continue
        info = {}
        for ri, run in enumerate(runs):
            seen = collections.Counter()
            for i, s in enumerate(run):
                k = ident(s)
                if k in base:
                    continue
                seen[k] += 1
                d = info.setdefault(k, {"step": s, "first": i, "runs": set(), "per_run": 0, "status": set()})
                d["first"] = min(d["first"], i)
                d["runs"].add(ri)
                d["status"].add(s["status"])
            for k, n in seen.items():
                info[k]["per_run"] = max(info[k]["per_run"], n)
        out[g] = {"runs": len(runs), "steps": len(runs[0]), "delta": info}
    return out


def render(res, base_re):
    L = [f"# R0: graphics delta over `{base_re}`", ""]
    agg = collections.defaultdict(lambda: {"step": None, "groups": set(), "status": set()})
    for g, r in sorted(res.items()):
        stable = sum(1 for d in r["delta"].values() if len(d["runs"]) == r["runs"])
        L += [f"## {g}", f"{r['runs']} run(s), {r['steps']} steps in the first run, {len(r['delta'])} steps not in "
              f"the baseline ({stable} present in every run).", "",
              "| # | step | class | per run | statuses | stable |", "|---|---|---|---|---|---|"]
        for k, d in sorted(r["delta"].items(), key=lambda kv: kv[1]["first"]):
            c = d["step"].get("class")
            name = CLASS_NAMES.get(c, "") if isinstance(c, int) else ""
            L.append(f"| {d['first']} | `{k}` | {name} | {d['per_run']} | {', '.join(sorted(map(fmt, d['status'])))} "
                     f"| {'yes' if len(d['runs']) == r['runs'] else 'NO'} |")
            a = agg[k]
            a["step"] = d["step"]
            a["groups"].add(g)
            a["status"] |= d["status"]
        L.append("")
    for title, kind in (("Classes allocated for graphics, not for compute", "alloc"),
                        ("RM controls issued for graphics, not for compute", "control"),
                        ("Other ioctls (node, nr) for graphics, not for compute", "ioctl")):
        rows = sorted((k, a) for k, a in agg.items() if a["step"]["kind"] == kind)
        L += [f"## {title}", ""]
        if not rows:
            L += ["none", ""]
            continue
        L += ["| step | class | statuses | seen in |", "|---|---|---|---|"]
        for k, a in rows:
            c = a["step"].get("class")
            bad = [s for s in a["status"] if s not in (0, "ok")]
            L.append(f"| `{k}` | {CLASS_NAMES.get(c, '') if isinstance(c, int) else ''} | "
                     f"{', '.join(sorted(map(fmt, a['status'])))}{' **non-zero**' if bad else ''} | "
                     f"{', '.join(sorted(a['groups']))} |")
        L.append("")
    return "\n".join(L)


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("captures", nargs="+")
    ap.add_argument("--baseline", default="compute-baseline|cuda-basic")
    ap.add_argument("--ignore", help="regex of groups to leave out (e.g. nvidia-smi)")
    ap.add_argument("-o", "--output")
    a = ap.parse_args(argv)
    groups = load(a.captures)
    if not any(re.search(a.baseline, g) for g in groups):
        print(f"error: no group matches baseline {a.baseline!r} (groups: {sorted(groups)})", file=sys.stderr)
        return 1
    text = render(delta(groups, a.baseline, a.ignore), a.baseline)
    if a.output:
        with open(a.output, "w") as f:
            f.write(text + "\n")
    else:
        print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
