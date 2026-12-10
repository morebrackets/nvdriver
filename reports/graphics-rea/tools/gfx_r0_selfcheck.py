#!/usr/bin/env python3
import os
import sys
import unittest

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import gfx_r0 as r0  # noqa: E402


def alloc(cls, status=0, size=8):
    return {"kind": "alloc", "class": cls, "size": size, "status": status}


def ctl(cmd, size=4, status=0):
    return {"kind": "control", "cmd": cmd, "size": size, "status": status}


class Delta(unittest.TestCase):
    def test_subtracts_baseline_and_keeps_failures(self):
        groups = {
            "compute-baseline": [[alloc(0x80), alloc(0xC9C0), ctl(0x2080)]],
            "vkcube": [[alloc(0x80), alloc(0xC997), ctl(0x2080), ctl(0x2080, 8, 0x1F)],
                       [alloc(0x80), alloc(0xC997)]],
        }
        res = r0.delta(groups, "compute-baseline")
        d = res["vkcube"]["delta"]
        self.assertEqual(set(d), {"alloc class=0xc997 size=8", "control cmd=0x2080 size=8"})
        self.assertEqual(d["alloc class=0xc997 size=8"]["runs"], {0, 1})
        self.assertEqual(d["control cmd=0x2080 size=8"]["runs"], {0})  # not stable across runs
        self.assertEqual(d["control cmd=0x2080 size=8"]["status"], {0x1F})
        text = r0.render(res, "compute-baseline")
        self.assertIn("ADA_A (3D)", text)
        self.assertIn("**non-zero**", text)

    def test_group_name_strips_run_suffix(self):
        self.assertEqual(r0.group_name("gfx-vkcube-120f.3"), "gfx-vkcube-120f")
        self.assertEqual(r0.group_name("cuda-basic"), "cuda-basic")


if __name__ == "__main__":
    unittest.main()
