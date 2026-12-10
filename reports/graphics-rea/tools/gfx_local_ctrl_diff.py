#!/usr/bin/env python3
"""Diff RM_CONTROL (nr 0x2a) pout bytes of selected controls between stock and nvidia_rs captures.
Pairs workloads by name (stock NAME.1.jsonl vs rs NAME.2.jsonl); occurrences matched by order per (cmd).
Usage: gfx_local_ctrl_diff.py STOCK_DIR RS_DIR cmd[,cmd...]"""
import json, struct, sys, collections
S, R = sys.argv[1], sys.argv[2]
cmds = {int(x, 16) for x in sys.argv[3].split(',')}
def load(f):
    d = collections.defaultdict(list)
    for l in open(f):
        r = json.loads(l)
        if r['nr'] != '0x2a': continue
        i = bytes.fromhex(r['in']); o = bytes.fromhex(r['out'])
        k = struct.unpack_from('<I', i, 8)[0]
        if k in cmds:
            d[k].append((struct.unpack_from('<I', o, 0x1c)[0], bytes.fromhex(r.get('pin', '')), bytes.fromhex(r.get('pout', ''))))
    return d
for w in ('eglinfo', 'vulkaninfo-summary', 'gl-vk-probe', 'vulkan-smoke'):
    try: a = load(f'{S}/{w}.1.jsonl'); b = load(f'{R}/{w}.2.jsonl')
    except FileNotFoundError: continue
    for k in sorted(cmds):
        x, y = a.get(k, []), b.get(k, [])
        diffs = collections.Counter(); st = collections.Counter(); ex = {}
        for (s1, p1, o1), (s2, p2, o2) in zip(x, y):
            if s1 != s2: st[(hex(s1), hex(s2))] += 1
            if len(o1) != len(o2): diffs['len %d/%d' % (len(o1), len(o2))] += 1; continue
            for n in range(0, len(o1)):
                if o1[n] != o2[n]: diffs[n] += 1; ex.setdefault(n, (o1[n:n+8].hex(), o2[n:n+8].hex()))
        print(f'{w} {k:#x} n stock/rs {len(x)}/{len(y)} status-diff {dict(st)} byte-diffs {len(diffs)}', {str(n): (c, ex.get(n)) for n, c in list(diffs.items())[:12]})
