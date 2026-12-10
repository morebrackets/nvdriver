#!/usr/bin/env python3
"""Regression-proof offline integrity gate for the 580.178.04 closed-world operation inventory.

Fails if:
- reports/parity_ledger_580.json is missing any of the 13 required domains,
- any operation has status MISSING or PARTIAL,
- any PORTED row loses its op_id/name/subsystem/binary_handler/rust_impl/oracle_test
  or points to a nonexistent repository file,
- any INTENTIONALLY_EXCLUDED row lacks a justification note,
- docs/PARITY_LEDGER.md drifts from reports/parity_ledger_580.json or drops the
  #381 Phase 4 Subsystem Ownership Map, or
- any DRM ioctl handler in nvidia_rs_drm.c or NVKMS command (0..65) is unmapped.
"""

from __future__ import annotations

import json
import os
import pathlib
import re
import shutil
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[2]
LEDGER_JSON = ROOT / "reports" / "parity_ledger_580.json"
LEDGER_MD = ROOT / "docs" / "PARITY_LEDGER.md"
TRIAGE_MD = ROOT / "docs" / "OPERATION_INVENTORY_TRIAGE.md"

REQUIRED_DOMAINS = (
    "rmapi_escapes",
    "rm_control_table_580",
    "rm_controls_userspace",
    "rm_classes",
    "gsp_rm_rpcs",
    "uvm_ioctls",
    "uvm_ioctls_620",
    "drm_ioctls",
    "nvkms_ioctls",
    "firmware_commands",
    "subsystem_operations",
    "procfs_and_caps",
    "mmio_bus_loss_guards",
)

FILE_PATH_RE = re.compile(r"(?:src|kernel-open|tools|tests|docs)/[A-Za-z0-9_./-]+\.(?:rs|c|h|py|sh|md)")


class LedgerValidationOrderTest(unittest.TestCase):
    def test_stale_ledger_stops_before_build(self) -> None:
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            tools = root / "tools"
            tools.mkdir()
            shutil.copy(ROOT / "tools" / "validate_all.sh", tools)
            (tools / "build_parity_ledger.py").write_text("raise SystemExit(4)\n")
            stock = root / "stock"
            (stock / "nvidia").mkdir(parents=True)
            (stock / "nvidia" / "nv-kernel.o_binary").touch()
            result = subprocess.run(
                ["bash", str(tools / "validate_all.sh"), "--offline"],
                env=dict(os.environ, NV_RS_STOCK_KMODS_DIR=str(stock)),
                text=True, capture_output=True,
            )
            self.assertEqual(result.returncode, 1, result.stderr)
            self.assertEqual(result.stdout.splitlines(), [
                "FAIL parity_ledger_strict (see target/validate-logs/parity_ledger_strict.log)",
            ])


class RelocatedNvKmsTableTest(unittest.TestCase):
    def fixture(self, directory, prefix, count=66, section='.rodata'):
        import subprocess
        source = directory / 'fixture.S'
        source.write_text(f'.section {section},"a"\n.space {prefix}\n'
                          '.type _nv002458kms,@object\n_nv002458kms:\n' +
                          ''.join(f'.zero 24\n.quad {8+i*4}\n.zero 40\n' for i in range(count)) +
                          '.size _nv002458kms,.-_nv002458kms\n')
        output = directory / 'fixture.o'
        subprocess.run(['cc','-c',str(source),'-o',str(output)],check=True)
        return output

    def load_generator(self):
        import importlib.util
        spec=importlib.util.spec_from_file_location('ledger',ROOT/'tools/build_parity_ledger.py')
        mod=importlib.util.module_from_spec(spec);spec.loader.exec_module(mod)
        return mod

    def test_table_follows_elf_symbol_not_link_layout(self):
        import tempfile
        mod=self.load_generator()
        for prefix in (0,32,4096):
            with tempfile.TemporaryDirectory() as t:
                path=self.fixture(pathlib.Path(t),prefix)
                self.assertEqual(mod.nvkms_param_sizes(path),[8+i*4 for i in range(66)])

    def test_wrong_table_size_and_section_are_rejected(self):
        import tempfile
        mod=self.load_generator()
        for count,section in ((65,'.rodata'),(66,'.other')):
            with tempfile.TemporaryDirectory() as t:
                with self.assertRaises(RuntimeError):
                    mod.nvkms_param_sizes(self.fixture(pathlib.Path(t),32,count,section))


class RmClassesAuditTest(unittest.TestCase):
    def load_generator(self):
        import importlib.util
        spec = importlib.util.spec_from_file_location("ledger", ROOT / "tools/build_parity_ledger.py")
        mod = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(mod)
        return mod

    def test_primary_classes_cover_every_architecture_row(self) -> None:
        entries = {e["id"]: e for e in self.load_generator().audit_rm_classes()}
        arch_rows = [e for key, e in entries.items() if key.startswith("arch:")]
        self.assertEqual(len(arch_rows), 8)
        self.assertEqual([e["id"] for e in arch_rows if e["status"] != "PORTED"], [])
        # Maxwell 1 compute, graphics, channel and copy classes from primary_classes.
        for cls in ("0xb0c0", "0xb097", "0xb06f", "0xb0b5"):
            self.assertEqual(entries[cls]["status"], "PORTED", cls)

    def test_missing_primary_classes_fails_closed(self) -> None:
        import shutil
        import tempfile

        mod = self.load_generator()
        with tempfile.TemporaryDirectory() as directory:
            root = pathlib.Path(directory)
            for rel in (
                "src/nvidia/src/rmapi/providers/class_db_gv100.rs",
                "src/nvidia/src/rmapi/providers/class_db.rs",
                "src/nvidia/src/gpu/chip_arch.rs",
            ):
                (root / rel).parent.mkdir(parents=True, exist_ok=True)
                shutil.copy(ROOT / rel, root / rel)
            chip_arch = root / "src/nvidia/src/gpu/chip_arch.rs"
            chip_arch.write_text(chip_arch.read_text().replace("fn primary_classes", "fn renamed_classes"))
            mod.ROOT = root
            with self.assertRaisesRegex(RuntimeError, "primary_classes"):
                mod.audit_rm_classes()


class ParityLedgerIntegrityTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cls.data = json.loads(LEDGER_JSON.read_text())
        cls.entries = cls.data["entries"]
        cls.md = LEDGER_MD.read_text()

    def test_all_required_domains_present_and_nonempty(self) -> None:
        by_domain: dict[str, list[dict]] = {}
        for e in self.entries:
            by_domain.setdefault(e["domain"], []).append(e)
        for dom in REQUIRED_DOMAINS:
            self.assertIn(dom, by_domain, f"Missing required domain {dom}")
            self.assertGreater(len(by_domain[dom]), 0, f"Domain {dom} is empty")

    def test_zero_missing_and_zero_partial(self) -> None:
        bad = [
            (e["domain"], e.get("op_id") or e.get("id"), e["status"])
            for e in self.entries
            if e["status"] in ("MISSING", "PARTIAL")
        ]
        self.assertEqual(bad, [], f"Found MISSING/PARTIAL operations: {bad[:10]}")

    def test_ported_rows_have_complete_schema_and_existing_files(self) -> None:
        checked_paths: set[str] = set()
        for e in self.entries:
            for field in ("op_id", "name", "subsystem", "port_status"):
                self.assertTrue(
                    e.get(field),
                    f"Entry {e.get('id')} missing required field {field!r}",
                )
            if e["status"] == "PORTED":
                self.assertTrue(
                    e.get("binary_handler"),
                    f"PORTED entry {e.get('id')} missing binary_handler",
                )
                self.assertTrue(
                    e.get("rust_impl"),
                    f"PORTED entry {e.get('id')} missing rust_impl",
                )
                self.assertTrue(
                    e.get("oracle_test"),
                    f"PORTED entry {e.get('id')} missing oracle_test",
                )
                for field_val in (str(e["rust_impl"]), str(e["oracle_test"])):
                    for p in FILE_PATH_RE.findall(field_val):
                        if p not in checked_paths:
                            self.assertTrue(
                                (ROOT / p).exists(),
                                f"PORTED entry {e.get('id')} references nonexistent path {p}",
                            )
                            checked_paths.add(p)
            elif e["status"] == "INTENTIONALLY_EXCLUDED":
                self.assertTrue(
                    e.get("note") and len(str(e["note"]).strip()) >= 12,
                    f"INTENTIONALLY_EXCLUDED entry {e.get('id')} missing technical justification",
                )

    def test_markdown_totals_and_ownership_map_in_sync(self) -> None:
        # Recompute per-domain and overall counts directly from entries so cached
        # summary/totals fields cannot drift from the actual entry list.
        recomputed_summary: dict[str, dict[str, int]] = {}
        recomputed_totals = {
            "PORTED": 0,
            "PARTIAL": 0,
            "MISSING": 0,
            "INTENTIONALLY_EXCLUDED": 0,
        }
        for e in self.entries:
            dom = e["domain"]
            st = e["status"]
            dom_counts = recomputed_summary.setdefault(
                dom,
                {"PORTED": 0, "PARTIAL": 0, "MISSING": 0, "INTENTIONALLY_EXCLUDED": 0},
            )
            dom_counts[st] = dom_counts.get(st, 0) + 1
            recomputed_totals[st] = recomputed_totals.get(st, 0) + 1

        self.assertEqual(self.data["summary"], recomputed_summary)
        self.assertEqual(self.data["totals"], recomputed_totals)
        self.assertEqual(recomputed_totals["MISSING"], 0)
        self.assertEqual(recomputed_totals["PARTIAL"], 0)
        self.assertIn("## Subsystem Ownership Map", self.md)
        for owner in ("morebrackets", "brauliobo", "ChrisMythos", "LIghtJUNction", "gdevenyi", "PiercingXX", "ehartford"):
            self.assertIn(owner, self.md, f"Ownership map missing @{owner}")
        for dom, counts in recomputed_summary.items():
            row_pat = (
                rf"\|\s*`{re.escape(dom)}`\s*\|\s*{counts['PORTED']}\s*\|\s*"
                rf"{counts['PARTIAL']}\s*\|\s*{counts['MISSING']}\s*\|\s*"
                rf"{counts['INTENTIONALLY_EXCLUDED']}\s*\|"
            )
            self.assertRegex(
                self.md,
                row_pat,
                f"docs/PARITY_LEDGER.md domain row for {dom} out of sync with JSON",
            )
        total_pat = (
            rf"\|\s*\*\*TOTAL\*\*\s*\|\s*\*\*{recomputed_totals['PORTED']}\*\*\s*\|\s*"
            rf"\*\*{recomputed_totals['PARTIAL']}\*\*\s*\|\s*\*\*{recomputed_totals['MISSING']}\*\*\s*\|\s*"
            rf"\*\*{recomputed_totals['INTENTIONALLY_EXCLUDED']}\*\*\s*\|"
        )
        self.assertRegex(
            self.md,
            total_pat,
            "docs/PARITY_LEDGER.md TOTAL row out of sync with JSON totals",
        )

    def test_drm_and_nvkms_dispatch_tables_fully_mapped(self) -> None:
        # Every DRM_IOCTL_DEF_DRV(NVIDIA_*, ...) in nvidia_rs_drm.c must have a drm_ioctls entry.
        drm_c = (ROOT / "kernel-open" / "nvidia-drm" / "nvidia_rs_drm.c").read_text()
        drm_entries = {e["id"] for e in self.entries if e["domain"] == "drm_ioctls"}
        aliases = {
            "NVIDIA_GRANT_PERMISSIONS": "nv_drm_grant_permission_ioctl",
            "NVIDIA_REVOKE_PERMISSIONS": "nv_drm_revoke_permission_ioctl",
        }
        for macro in re.findall(r"DRM_IOCTL_DEF_DRV\((NVIDIA_[A-Z0-9_]+)\s*,", drm_c):
            sym = aliases.get(macro, f"nv_drm_{macro[len('NVIDIA_'):].lower()}_ioctl")
            self.assertIn(
                sym,
                drm_entries,
                f"DRM ioctl {macro} ({sym}) in nvidia_rs_drm.c is unmapped in parity_ledger_580.json",
            )
        # All 66 NVKMS commands (0..65) must be mapped.
        nvkms_ids = {
            int(str(e["id"]).split(":", 1)[0])
            for e in self.entries
            if e["domain"] == "nvkms_ioctls"
        }
        self.assertEqual(nvkms_ids, set(range(66)), "NVKMS 0..65 dispatch table incomplete")

    def test_open_pr_triage_document_present(self) -> None:
        self.assertTrue(TRIAGE_MD.exists(), "docs/OPERATION_INVENTORY_TRIAGE.md missing")
        text = TRIAGE_MD.read_text()
        self.assertIn("## Open PR Mapping Table", text)


if __name__ == "__main__":
    unittest.main(verbosity=2)
