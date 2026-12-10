"""Offline coverage for source-defined generation discovery."""
import copy
import json
import hashlib
from unittest.mock import patch
import sys
import tempfile
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools"))
import gmc_class_db as db
import driver_profile as profile


class DiscoveryTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.ref = self.root / db.REF_FILE
        self.hal = self.root / db.HAL_FILE
        self.ref.parent.mkdir(parents=True)
        self.hal.parent.mkdir(parents=True)
        self.ref.write_text("#define NV_PMC_BOOT_42_ARCHITECTURE_FUTURE 0x3f\n"
                            "#define NV_PMC_BOOT_42_IMPLEMENTATION_1 0x1\n")
        self.hal.write_text("{ NV_PMC_BOOT_42_ARCHITECTURE_FUTURE, NV_PMC_BOOT_42_IMPLEMENTATION_1, 0x0 }, // FX101\n"
                            "{ 0x0, 0x0, 0x0 }, // DISABLED (disabled)\n"
                            "{ NV_PMC_BOOT_42_ARCHITECTURE_FUTURE, NV_PMC_BOOT_42_IMPLEMENTATION_1, 0x1 }, // SOC\n")

    def test_source_tuple_not_name_arithmetic(self):
        self.assertEqual(db.discovered_chips(self.root), {"FX101": 0x3f1})

    def test_duplicate_identity_and_unknown_constant_rejected(self):
        old = self.hal.read_text()
        self.hal.write_text(old + old.splitlines()[0].replace("FX101", "OTHER") + "\n")
        with self.assertRaisesRegex(ValueError, "ambiguous"):
            db.discovered_chips(self.root)
        self.hal.write_text(old.replace("IMPLEMENTATION_1", "IMPLEMENTATION_2", 1))
        with self.assertRaisesRegex(ValueError, "unresolved"):
            db.discovered_chips(self.root)

    def test_render_exact_explicit_chip_identity(self):
        data = {"source_version":"2","chips":{"FX101":[["CLASS",1,"ENG_GPU",None]]},
                "chip_ids":{"FX101":0x3f1},"engine_types":{}}
        self.assertIn("chip_id: 0x3f1", profile.render_class_db("2", data))
        old = copy.deepcopy(data)
        old["source_version"] = "1"
        old["chip_ids"]["FX101"] = 0x3f2
        delta = profile.class_db_delta_items("2", "1", data, old)
        self.assertTrue(any(i["id"] == "hardware:chip-id:FX101" and i["blocking"] for i in delta))

    def test_interrupted_tables_preserve_independently_verified_class_coverage(self):
        data_root = self.root / "profiles"
        version = "2.0.0"
        release = data_root / version
        release.mkdir(parents=True)
        db_file = release / "class-db.json"
        db_file.write_text(json.dumps({"source_version": version, "chips": {"AD102": [], "GA102": []},
                       "chip_ids": {"AD102": 0x192, "GA102": 0x172}, "engine_types": {}}))
        (release / "sources.json").write_text("new partial publication")
        (release / "rmapi-tables-open.json").write_text("tables")
        digest = lambda p: hashlib.sha256(p.read_bytes()).hexdigest()
        (release / "facts.json").write_text(json.dumps({"generation": {
            "data/class-db.json": digest(db_file),
            "data/rmapi-tables-open.json": digest(release / "rmapi-tables-open.json"),
            "data/sources.json": "old digest",
        }}))
        with patch.object(profile, "DATA", data_root):
            self.assertFalse(profile.published_generation_complete(version))
            self.assertEqual(profile.published_class_selection(version), {"GA102"})
            db_file.write_text("{}")
            self.assertIsNone(profile.published_class_selection(version))

    def test_missing_existing_class_database_requires_explicit_selection(self):
        data_root = self.root / "profiles"
        release = data_root / "2.0.0"
        release.mkdir(parents=True)
        with patch.object(profile, "DATA", data_root):
            self.assertEqual(profile.class_selection_for_add("2.0.0", []), set())
            (release / "facts.json").write_text('{}')
            with self.assertRaisesRegex(SystemExit, "selection is not digest-verified"):
                profile.class_selection_for_add("2.0.0", [])
            self.assertEqual(profile.class_selection_for_add("2.0.0", ["GA102"]), {"GA102"})

    def test_stale_publication_refuses_before_replacing_files(self):
        data_root = self.root / "profiles"
        version = "2.0.0"
        release = data_root / version
        release.mkdir(parents=True)
        target = release / "class-db.json"
        target.write_text("initial")
        staged = self.root / "staged"
        staged.write_text("stale candidate")
        with patch.object(profile, "DATA", data_root), patch.object(profile, "PROFILE_DIR", self.root / "rust"):
            signature = profile.generation_signature(version)
            target.write_text("new coverage")
            with self.assertRaisesRegex(SystemExit, "generation changed"):
                profile.publish_all([(staged, target)], self.root / "rollback-stale", version, signature)
            self.assertEqual(target.read_text(), "new coverage")
            signature = profile.generation_signature(version)
            profile.publish_all([(staged, target)], self.root / "rollback-current", version, signature)
            self.assertEqual(target.read_text(), "stale candidate")

    def test_review_only_never_rendered_and_legacy_identity_preserved(self):
        data = {"chips":{"AD102":[]},"engine_types":{}}
        self.assertEqual(db.chip_ids(data), {"AD102":0x192})
        with self.assertRaisesRegex(ValueError, "changed chip identity"):
            db.chip_ids(dict(data,chip_ids={"AD102":0x193}))
        with self.assertRaisesRegex(ValueError, "review-only"):
            db.rows(dict(data, review_only=True), "AD102")


if __name__ == "__main__":
    unittest.main()
