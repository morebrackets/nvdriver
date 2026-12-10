"""Synthetic report fragments; no hardware operation or qualification claim."""
import json
import subprocess
import sys
from pathlib import Path
import unittest
import test_qualify_composable_hardware as fixtures

COMMIT, MODULE = fixtures.COMMIT, fixtures.MODULE
from assemble_qualification_evidence import assemble_row, combine


class AssemblyTests(unittest.TestCase):
    def setUp(self):
        self.fixture = fixtures.MatrixTests("test_two_architectures_required")
        self.fixture.setUp()
        self.addCleanup(self.fixture.doCleanups)
        self.root = self.fixture.root

    def row(self, arch, **changes):
        data = self.fixture.row(arch)
        args = {k: data[k]["path"] for k in ("first_open", "parity", "performance")}
        args.update(host_id=data["first_open_host_id"], firmware=data["first_open_firmware"],
                    parity_module_sha256=MODULE)
        args.update(changes)
        return assemble_row(self.root, COMMIT, arch, data["implementation"], **args)

    def save(self, name, fragment):
        (self.root / name).write_text(json.dumps(fragment))
        return name

    def test_one_row_is_not_full_qualification(self):
        m, v = self.row(0x17)
        self.assertEqual(len(m["architectures"]), 1)
        self.assertEqual(v["architectures_passing"], 1)
        self.assertFalse(v["passes_declared_checks"])
        self.assertFalse(v["rows"][0]["blockers"])

    def test_two_fragments_reuse_full_gate(self):
        a, _ = self.row(0x17)
        b, _ = self.row(0x19)
        names = [self.save("a.json", a), self.save("b.json", b)]
        m, v = combine(self.root, COMMIT, names)
        self.assertEqual(m["architectures"], a["architectures"] + b["architectures"])
        self.assertTrue(v["passes_declared_checks"])
        _, v = combine(self.root, COMMIT, [names[0], names[0]])
        self.assertFalse(v["passes_declared_checks"])
        self.assertIn("architecture repeated", v["rows"][1]["blockers"])

    def test_preserve_pins_after_artifact_edit(self):
        a, _ = self.row(0x17)
        b, _ = self.row(0x19)
        names = [self.save("a.json", a), self.save("b.json", b)]
        p = self.root / a["architectures"][0]["parity"]["path"]
        p.write_bytes(p.read_bytes() + b" ")
        m, v = combine(self.root, COMMIT, names)
        self.assertFalse(v["passes_declared_checks"])
        self.assertEqual(m["architectures"][0]["parity"], a["architectures"][0]["parity"])
        self.assertTrue(any("digest mismatch" in x for x in v["rows"][0]["blockers"]))

    def test_operator_attestation_mismatch(self):
        _, v = self.row(0x17, host_id="other")
        self.assertTrue(v["rows"][0]["blockers"])
        _, v = self.row(0x19, parity_module_sha256="c"*64)
        self.assertIn("parity revision/module binding missing or mismatched", v["rows"][0]["blockers"])

    def test_mixed_commits_and_paths_refused(self):
        a, _ = self.row(0x17)
        a["candidate_commit"] = "c"*40
        with self.assertRaisesRegex(ValueError, "candidate commit mismatch"):
            combine(self.root, COMMIT, [self.save("wrong.json", a)])
        with self.assertRaisesRegex(ValueError, "relative report path"):
            self.row(0x19, first_open="/etc/passwd")
        # A symlink within the root may not escape it.
        (self.root / "outside").symlink_to("/etc/passwd")
        with self.assertRaisesRegex(ValueError, "outside artifact directory"):
            self.row(0x19, first_open="outside")

    def test_cli_reports_blockers_without_emitting_bad_fragment(self):
        m, _ = self.row(0x17)
        row = m["architectures"][0]
        script = Path(__file__).resolve().parents[2]/"tools"/"assemble_qualification_evidence.py"
        command = [sys.executable, "-O", "-B", str(script), "--artifact-dir", str(self.root),
                   "--candidate-commit", COMMIT, "row", "--arch", "0x17",
                   "--implementation", "2", "--attest-report-linkage",
                   "--first-open", row["first_open"]["path"], "--parity", row["parity"]["path"],
                   "--performance", row["performance"]["path"], "--host-id", row["first_open_host_id"],
                   "--firmware", row["first_open_firmware"], "--parity-module-sha256", MODULE]
        good = subprocess.run(command, capture_output=True, text=True)
        self.assertEqual(good.returncode, 0, good.stderr)
        self.assertEqual(json.loads(good.stdout), m)
        self.assertFalse(json.loads(good.stderr)["passes_declared_checks"])
        bad = subprocess.run(command[:-1]+["c"*64], capture_output=True, text=True)
        self.assertEqual(bad.returncode, 1)
        self.assertEqual(bad.stdout, "")
        self.assertTrue(json.loads(bad.stderr)["rows"][0]["blockers"])


if __name__ == "__main__":
    unittest.main()
