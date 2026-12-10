"""Synthetic log fixtures, not physical GPU observations."""
import sys
from pathlib import Path
import unittest
sys.path.insert(0, str(Path(__file__).resolve().parents[2] / "tools"))
from parse_startup_provenance import parse

PREFIX = "[ 42.5] nvidia_rs 0000:0d:00.0: "
D = "ab" * 32

def lines(gmc=0):
    version = "620.73.04" if gmc else "580.178.04"
    records = ["provenance v1 begin attempt=10 generation=7",
               f"provenance v1 staged attempt=10 role=0 version={version} size=256 sha256={D}"]
    if gmc:
        records.append(f"provenance v1 staged attempt=10 role=1 version=620.73.04 size=64 sha256={D}")
    records += [
        "ga10x: provenance v1 identity (attempt, chip, product, subsystem) a 193 10de2705 10de0000",
        f"ga10x: provenance v1 revisions (attempt, boot42 revisions, pci rev, gmc) a 101 a1 {gmc}",
        "ga10x: provenance v1 engine report (attempt, caps0, caps1, caps2) a 400 0 1",
        "ga10x: provenance v1 memory (attempt, fb bytes, heap base, heap limit) a 400000000 10000 3ffffff00",
        "ga10x: provenance v1 bars (attempt, bar0 bytes, bar1 bytes, bar2 bytes) a 1000000 10000000 2000000",
        "ga10x: provenance v1 limits (attempt, pma bytes, max user va, split vas) a 0 ffffffff 1"]
    return [PREFIX + x for x in records]

class ProvenanceTests(unittest.TestCase):
    def test_legacy_and_gmc_roles(self):
        for gmc in [0, 1]:
            row, = parse("\n".join(lines(gmc)))
            self.assertTrue(row["capture_complete"])
            self.assertEqual(row["attempt"], 10)
            self.assertEqual(row["facts"]["identity"][0], 0x193)
            self.assertEqual(len(row["firmware"]), 1 + gmc)
            self.assertNotIn("board_limits_digest", row)

    def test_incomplete_digest_and_auxiliary(self):
        records = lines(1)
        records.pop(2)
        records[1] = records[1].replace("sha256=" + D, "digest_error=-12")
        row, = parse("\n".join(records))
        self.assertFalse(row["capture_complete"])
        self.assertEqual(set(row["missing_or_inconsistent"]), {"firmware role 1", "firmware role 0 digest"})

    def test_missing_begin_and_duplicate_records(self):
        for records in [lines()[1:], lines()+lines()[:1], lines()+lines()[-1:]]:
            with self.assertRaises(ValueError):
                parse("\n".join(records))

    def test_interleaved_different_devices(self):
        one = lines()
        two = [x.replace("0d:00.0", "0e:00.0") for x in lines(1)]
        rows = parse("\n".join([one[0], two[0], *two[1:], *one[1:]]))
        self.assertEqual(len(rows), 2)
        self.assertTrue(all(r["capture_complete"] for r in rows))

    def test_bad_values_and_unknown_record(self):
        for records in [
            lines()[:-1] + [lines()[-1].replace(" ffffffff 1", " ffffffff 2")],
            lines() + [PREFIX + "provenance v1 unsupported"],
            lines()[:1] + [lines()[1].replace(D, "0"*64)],
        ]:
            with self.assertRaises(ValueError):
                parse("\n".join(records))

    def test_out_of_order_auxiliary_or_staging_after_facts(self):
        records = lines(1)
        for altered in ([records[0], records[2], records[1], *records[3:]],
                        [records[0], *records[3:], records[1], records[2]]):
            with self.assertRaisesRegex(ValueError, "out-of-order"):
                parse("\n".join(altered))

    def test_truncated_record_is_not_silently_ignored(self):
        for tail in (PREFIX + "provenance v1 ", PREFIX + "provenance v1", "nvidia_rs broken: provenance v1 begin"):
            with self.assertRaisesRegex(ValueError, "malformed provenance"):
                parse("\n".join(lines() + [tail]))

    def test_inconsistent_release(self):
        records = lines(1)
        records[2] = records[2].replace("620.73.04", "620.85.02")
        row, = parse("\n".join(records))
        self.assertFalse(row["capture_complete"])

if __name__ == "__main__":
    unittest.main()
