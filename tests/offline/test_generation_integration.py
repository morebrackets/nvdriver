"""Host-only integration plan acceptance tests."""
import copy
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
import generation_integration as g


class GenerationPlanTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.base = subprocess.check_output(["git", "-C", str(ROOT), "rev-parse", "HEAD"], text=True).strip()

    def setUp(self):
        self.plan = g.create(ROOT, self.base, "17:2", "3f:1")
        self.ref = {"path": "abi/hardware/chip-tuples.json",
                    "sha256": hashlib.sha256((ROOT / "abi/hardware/chip-tuples.json").read_bytes()).hexdigest()}

    def fill(self):
        for c in self.plan["components"]:
            c.update(decision="reuse", interface=[1, 0], reference_interface=[1, 0],
                     evidence=[self.ref], note="Synthetic decision, not physical evidence")

    def test_unknown_future_chip_does_not_inherit_support(self):
        report = g.check(ROOT, self.plan)
        self.assertEqual(report["decisions"]["unknown"], 11)
        self.assertFalse(report["planning_complete"])
        self.assertEqual(report["baseline_review_required"], [])

    def test_reuse_changed_new_and_explicit_extension(self):
        self.fill()
        self.plan["components"][2]["decision"] = "changed"
        self.plan["components"].append(dict(kind="extension:1:42", instance=0, decision="new",
             interface=[1, 0], evidence=[self.ref], note="Synthetic extension",
             requires=[dict(kind="memory", instance=0, interface=[1, 0])]))
        report = g.check(ROOT, self.plan)
        self.assertTrue(report["planning_complete"])
        self.assertLess(report["dependency_order"].index(["memory", 0]),
                        report["dependency_order"].index(["extension:1:42", 0]))
        self.assertEqual(report["decisions"]["new"], 1)

    def test_unknown_and_wrong_version_dependency_rejected(self):
        self.fill()
        self.plan["components"][0]["requires"] = [dict(kind="compute", instance=0, interface=[2, 0])]
        with self.assertRaisesRegex(ValueError, "interface mismatch"):
            g.check(ROOT, self.plan)
        self.plan["components"][0]["requires"][0]["interface"] = [1, 0]
        self.plan["components"][2].update(decision="unknown", interface=None)
        with self.assertRaisesRegex(ValueError, "unknown or absent"):
            g.check(ROOT, self.plan)

    def test_cycles_duplicate_and_missing_domains_rejected(self):
        self.fill()
        self.plan["components"][0]["requires"] = [dict(kind="memory", instance=0, interface=[1, 0])]
        with self.assertRaisesRegex(ValueError, "cycle"):
            g.check(ROOT, self.plan)
        self.plan["components"][0]["requires"] = []
        self.plan["components"].append(copy.deepcopy(self.plan["components"][0]))
        with self.assertRaisesRegex(ValueError, "duplicate component"):
            g.check(ROOT, self.plan)
        self.plan["components"].pop()
        self.plan["components"].pop()
        with self.assertRaisesRegex(ValueError, "missing core"):
            g.check(ROOT, self.plan)

    def test_fabricated_reuse_or_provenance_rejected(self):
        self.fill()
        self.plan["components"][0]["reference_interface"] = [True, False]
        with self.assertRaisesRegex(ValueError, "matching reference"):
            g.check(ROOT, self.plan)
        self.plan["components"][0]["reference_interface"] = [2, 0]
        with self.assertRaisesRegex(ValueError, "matching reference"):
            g.check(ROOT, self.plan)
        self.plan["components"][0]["reference_interface"] = [1, 0]
        self.plan["components"][0]["evidence"] = [dict(self.ref, sha256="0" * 64)]
        with self.assertRaisesRegex(ValueError, "digest mismatch"):
            g.check(ROOT, self.plan)

    def test_historical_table_changes_block_additive_plan(self):
        self.fill()
        original = Path.read_bytes
        def changed(path):
            data = original(path)
            if path == ROOT / "abi/hardware/chip-tuples.json":
                import json
                obj = json.loads(data)
                obj["tuples"].pop(0)
                return json.dumps(obj).encode()
            return data
        with patch.object(Path, "read_bytes", changed):
            # Evidence must still match the changed bytes for this separate test.
            for c in self.plan["components"]:
                c["evidence"] = [{"path": "abi/hardware/product-matrix.json",
                    "sha256": hashlib.sha256((ROOT / "abi/hardware/product-matrix.json").read_bytes()).hexdigest()}]
            result = g.check(ROOT, self.plan)
        self.assertFalse(result["planning_complete"])
        self.assertTrue(any("chip-tuples.json" in x for x in result["baseline_review_required"]))

    def test_render_contracts_deterministically_and_never_activate(self):
        with self.assertRaisesRegex(ValueError, "incomplete"):
            g.render(ROOT, self.plan)
        self.fill()
        self.plan["components"][0]["note"] = "not Rust source: \n }"
        self.plan["components"][1].update(decision="absent", interface=None)
        self.plan["components"].append(dict(kind="extension:1:42", instance=0, decision="new",
             interface=[1, 0], evidence=[self.ref], note="Synthetic extension",
             requires=[dict(kind="memory", instance=0, interface=[1, 0])]))
        out = g.render(ROOT, self.plan)
        self.assertIn("ComponentKind::Extension { namespace: 1, kind: 42 }", out)
        self.assertIn("Requirement { component: ComponentId { kind: ComponentKind::Memory", out)
        self.assertNotIn("ComponentKind::Scheduler", out)
        self.assertNotIn("not Rust source", out)
        self.assertNotIn("Capability::", out)
        self.plan["components"].reverse()
        self.assertEqual(out, g.render(ROOT, self.plan))

    def test_appended_specific_product_overlap_requires_review(self):
        import json
        self.fill()
        original = Path.read_bytes
        def changed(path):
            data = original(path)
            if path == ROOT / "abi/hardware/product-matrix.json":
                obj = json.loads(data)
                row = dict(obj["rows"][0], subvendorid="0xffff", subdevid="0xffff")
                obj["rows"].append(row)
                return json.dumps(obj).encode()
            return data
        with patch.object(Path, "read_bytes", changed):
            out = g.check(ROOT, self.plan)
        self.assertFalse(out["planning_complete"])
        self.assertTrue(any("overlaps a historical identity" in x for x in out["baseline_review_required"]))

    def test_boolean_substitution_is_not_historical_equality(self):
        import json
        self.fill()
        evidence = {"path": "abi/hardware/product-matrix.json",
                    "sha256": hashlib.sha256((ROOT / "abi/hardware/product-matrix.json").read_bytes()).hexdigest()}
        for c in self.plan["components"]:
            c["evidence"] = [evidence]
        original = Path.read_bytes
        def changed(path):
            data = original(path)
            if path == ROOT / "abi/hardware/chip-tuples.json":
                obj = json.loads(data)
                row = next(r for r in obj["tuples"] if r["soc_combined"] == 0)
                row["soc_combined"] = False
                return json.dumps(obj).encode()
            return data
        with patch.object(Path, "read_bytes", changed):
            out = g.check(ROOT, self.plan)
            self.assertFalse(out["planning_complete"])
            self.assertTrue(any("historical rows changed" in x for x in out["baseline_review_required"]))
            with self.assertRaisesRegex(ValueError, "incomplete"):
                g.render(ROOT, self.plan)

    def test_source_observation_does_not_claim_reuse(self):
        import json
        # Use a controlled file read to test hash validation and metadata
        # observation without adding any synthetic records to the real inventory.
        data = {"source_version": "fixture", "chip_ids": {"GA102": 0x172, "FX101": 0x3f1},
                "chips": {"GA102": [["OLD", 1, "ENG_GPU", None]],
                          "FX101": [["OLD", 1, "ENG_GPU", None], ["NEW", 2, "ENG_FUTURE", 0]]},
                "unknown_engine_kinds": [["FX101", "ENG_FUTURE"]]}
        with tempfile.TemporaryDirectory(dir=ROOT / "target" if (ROOT / "target").is_dir() else ROOT) as d:
            db = Path(d) / "class-db.json"
            db.write_text(json.dumps(data))
            out = g.observe(ROOT, self.plan, db)
            self.assertEqual(out["class_observation"]["unknown_engine_kinds"], ["ENG_FUTURE"])
            self.assertEqual(len(out["class_observation"]["added_rows"]), 1)
            self.assertEqual(g.check(ROOT, out)["decisions"]["unknown"], 11)
            out["class_observation"]["added_rows"][0][3] = False
            with self.assertRaisesRegex(ValueError, "observation mismatch"):
                g.check(ROOT, out)
            out["class_observation"]["added_rows"][0][3] = 0
            self.assertEqual(g.check(ROOT, out)["decisions"]["unknown"], 11)
            out["class_observation"]["target_rows"] = 999
            with self.assertRaisesRegex(ValueError, "observation mismatch"):
                g.check(ROOT, out)

    def test_generated_contracts_compile_when_requested(self):
        import os
        if os.environ.get("NV_RS_VERIFY_GENERATION") != "1":
            self.skipTest("set NV_RS_VERIFY_GENERATION=1 for the compiler integration check")
        self.fill()
        self.plan["components"].append(dict(kind="extension:1:42", instance=0, decision="new",
             interface=[1, 0], evidence=[self.ref], note="Synthetic extension",
             requires=[dict(kind="memory", instance=0, interface=[1, 0])]))
        out = g.verify(ROOT, self.plan)
        self.assertTrue(out["passed"])
        self.assertIn("12 generated contracts", out["verification"])

    def test_baseline_cannot_be_silently_replaced(self):
        self.plan["baseline_sha256"]["abi/hardware/chip-tuples.json"] = "0" * 64
        with self.assertRaisesRegex(ValueError, "baseline digest"):
            g.check(ROOT, self.plan)


if __name__ == "__main__":
    unittest.main()
