#!/usr/bin/env python3
"""Offline tests for version-aware bridge symbol conformance gating."""
from __future__ import annotations

import importlib.util
import json
import os
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]


def load_module(name: str, rel_path: str):
    spec = importlib.util.spec_from_file_location(name, ROOT / rel_path)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


class TestBridgeConformanceVersionGate(unittest.TestCase):
    def test_read_reference_driver_version_parses_version_mk(self) -> None:
        uvm = load_module("check_uvm_symbol_conformance", "tools/check_uvm_symbol_conformance.py")
        ms = load_module("check_modeset_symbol_conformance", "tools/check_modeset_symbol_conformance.py")
        self.assertEqual(uvm.read_reference_driver_version(), "580.178.04")
        self.assertEqual(ms.read_reference_driver_version(), "580.178.04")

    def test_uvm_skips_exact_gate_on_stock_version_mismatch_but_enforces_internal_wiring(self) -> None:
        uvm = load_module("check_uvm_symbol_conformance", "tools/check_uvm_symbol_conformance.py")
        with tempfile.TemporaryDirectory() as tmpdir:
            tmp = Path(tmpdir)
            for name in ("rust.o", "nv_rs.ko", "nv_rs.symvers", "bridge.ko", "bridge.symvers",
                         "stock-uvm.ko", "stock-nv.ko"):
                (tmp / name).write_text("dummy\n")
            report_path = tmp / "report.json"

            ffi_syms = {f"nv_rs_uvm_iface_fn{i}" for i in range(76)}
            ffi_syms.update(uvm.REQUIRED_BRIDGE_HELPERS)
            symvers_map = {s: "0x11111111" for s in ffi_syms}

            def fake_run(*args: str) -> str:
                if args[1:] == ("-n", "nvidia-uvm"):
                    return str(tmp / "stock-uvm.ko")
                if args[1:] == ("-n", "nvidia"):
                    return str(tmp / "stock-nv.ko")
                if args[1] == "-F" and args[2] == "version":
                    return "580.196.07\n"
                raise AssertionError(f"unexpected run args: {args}")

            def fake_elf(path: Path):
                if path.name == "stock-uvm.ko":
                    return set(), {"nvUvmInterfaceFoo", "nv_vma_start_write"}
                if path.name == "stock-nv.ko":
                    return {"nvUvmInterfaceFoo", "nv_vma_start_write"}, set()
                if path.name == "bridge.ko":
                    return {"nvUvmInterfaceFoo"}, set(ffi_syms)
                if path.name == "rust.o":
                    return set(ffi_syms), set()
                raise AssertionError(f"unexpected elf path: {path}")

            def fake_modvers(path: Path):
                if path.name == "stock-uvm.ko":
                    return {"nvUvmInterfaceFoo": "0xdeadbeef", "nv_vma_start_write": "0x815d7af2"}
                if path.name == "bridge.ko":
                    return dict(symvers_map)
                raise AssertionError(f"unexpected modvers path: {path}")

            def fake_symvers(path: Path):
                if path.name == "bridge.symvers":
                    return {"nvUvmInterfaceFoo": "0x12345678"}
                if path.name == "nv_rs.symvers":
                    return dict(symvers_map)
                raise AssertionError(f"unexpected symvers path: {path}")

            with (
                mock.patch.object(uvm, "RUST_OBJ", tmp / "rust.o"),
                mock.patch.object(uvm, "NVIDIA_RS_KO", tmp / "nv_rs.ko"),
                mock.patch.object(uvm, "NVIDIA_RS_SYMVERS", tmp / "nv_rs.symvers"),
                mock.patch.object(uvm, "BRIDGE_KO", tmp / "bridge.ko"),
                mock.patch.object(uvm, "BRIDGE_SYMVERS", tmp / "bridge.symvers"),
                mock.patch.object(uvm, "REPORT_OUT", report_path),
                mock.patch.object(uvm, "find_tool", side_effect=lambda name: name),
                mock.patch.object(uvm, "run", side_effect=fake_run),
                mock.patch.object(uvm, "parse_elf_symbols", side_effect=fake_elf),
                mock.patch.object(uvm, "parse_modversions", side_effect=fake_modvers),
                mock.patch.object(uvm, "parse_symvers", side_effect=fake_symvers),
                mock.patch.object(sys, "argv", ["check_uvm_symbol_conformance.py"]),
                mock.patch.dict(os.environ, {}, clear=True),
            ):
                rc = uvm.main()
                self.assertEqual(rc, 0)
                report = json.loads(report_path.read_text())
                self.assertTrue(report["passed"])
                self.assertTrue(report["skipped_exact_gate"])
                self.assertEqual(report["reference_driver_version"], "580.178.04")
                self.assertEqual(report["stock_nvidia_version"], "580.196.07")
                self.assertFalse(report["checks"]["all_stock_uvm_modversions_crcs_match"])

                # Strict mode forces exact gate even on version mismatch.
                with mock.patch.dict(os.environ, {"NV_RS_STRICT_CONFORMANCE": "1"}):
                    self.assertEqual(uvm.main(), 1)

    def test_modeset_skips_exact_gate_on_stock_version_mismatch_but_enforces_internal_wiring(self) -> None:
        ms = load_module("check_modeset_symbol_conformance", "tools/check_modeset_symbol_conformance.py")
        with tempfile.TemporaryDirectory() as tmpdir:
            tmp = Path(tmpdir)
            for name in ("rust.o", "nv_rs.ko", "nv_rs.symvers", "bridge.ko", "bridge.symvers",
                         "stock-ms.ko", "stock-drm.ko", "stock-nv.ko"):
                (tmp / name).write_text("dummy\n")
            report_path = tmp / "report.json"

            ffi_syms = {f"nv_rs_modeset_fn{i}" for i in range(8)}
            symvers_map = {s: "0x22222222" for s in ffi_syms}

            def fake_run(*args: str) -> str:
                if args[1:] == ("-n", "nvidia-modeset"):
                    return str(tmp / "stock-ms.ko")
                if args[1:] == ("-n", "nvidia-drm"):
                    return str(tmp / "stock-drm.ko")
                if args[1:] == ("-n", "nvidia"):
                    return str(tmp / "stock-nv.ko")
                if args[1] == "-F" and args[2] == "version":
                    return "580.196.07\n"
                raise AssertionError(f"unexpected run args: {args}")

            def fake_elf(path: Path):
                if path.name == "stock-ms.ko":
                    return set(), {"nvidia_get_rm_ops", "nv_vma_start_write"}
                if path.name == "stock-drm.ko":
                    return set(), set()
                if path.name == "stock-nv.ko":
                    return {"nvidia_get_rm_ops", "nv_vma_start_write"}, set()
                if path.name == "bridge.ko":
                    return {"nvidia_get_rm_ops"}, set(ffi_syms)
                if path.name == "rust.o":
                    return set(ffi_syms), set()
                raise AssertionError(f"unexpected elf path: {path}")

            def fake_modvers(path: Path):
                if path.name == "stock-ms.ko":
                    return {"nvidia_get_rm_ops": "0xaaaaaaaa", "nv_vma_start_write": "0x815d7af2"}
                if path.name == "stock-drm.ko":
                    return {}
                if path.name == "bridge.ko":
                    return dict(symvers_map)
                raise AssertionError(f"unexpected modvers path: {path}")

            def fake_symvers(path: Path):
                if path.name == "bridge.symvers":
                    return {"nvidia_get_rm_ops": "0xaaaaaaaa"}
                if path.name == "nv_rs.symvers":
                    return dict(symvers_map)
                raise AssertionError(f"unexpected symvers path: {path}")

            with (
                mock.patch.object(ms, "RUST_OBJ", tmp / "rust.o"),
                mock.patch.object(ms, "NVIDIA_RS_KO", tmp / "nv_rs.ko"),
                mock.patch.object(ms, "NVIDIA_RS_SYMVERS", tmp / "nv_rs.symvers"),
                mock.patch.object(ms, "BRIDGE_KO", tmp / "bridge.ko"),
                mock.patch.object(ms, "BRIDGE_SYMVERS", tmp / "bridge.symvers"),
                mock.patch.object(ms, "UVM_BRIDGE_KO", tmp / "missing-uvm.ko"),
                mock.patch.object(ms, "UVM_BRIDGE_SYMVERS", tmp / "missing-uvm.symvers"),
                mock.patch.object(ms, "REPORT_OUT", report_path),
                mock.patch.object(ms, "find_tool", side_effect=lambda name: name),
                mock.patch.object(ms, "run", side_effect=fake_run),
                mock.patch.object(ms, "parse_elf_symbols", side_effect=fake_elf),
                mock.patch.object(ms, "parse_modversions", side_effect=fake_modvers),
                mock.patch.object(ms, "parse_symvers", side_effect=fake_symvers),
                mock.patch.object(sys, "argv", ["check_modeset_symbol_conformance.py"]),
                mock.patch.dict(os.environ, {}, clear=True),
            ):
                rc = ms.main()
                self.assertEqual(rc, 0)
                report = json.loads(report_path.read_text())
                self.assertTrue(report["passed"])
                self.assertTrue(report["skipped_exact_gate"])
                self.assertEqual(report["reference_driver_version"], "580.178.04")
                self.assertEqual(report["stock_nvidia_version"], "580.196.07")
                self.assertFalse(report["checks"]["all_stock_modeset_drm_nvidia_symbols_exported_by_bridge"])

                with mock.patch.dict(os.environ, {"NV_RS_STRICT_CONFORMANCE": "1"}):
                    self.assertEqual(ms.main(), 1)


if __name__ == "__main__":
    unittest.main()
