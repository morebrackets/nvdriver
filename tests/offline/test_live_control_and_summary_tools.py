#!/usr/bin/env python3
"""Offline tests for live_control_test, run_live_control,
summarize_original_dispatch, summarize_original_live_init, and
reconcile_native_fifo_live_bootstrap hardening.
"""
import importlib.util
import io
import json
import os
import subprocess
from pathlib import Path
import tempfile
import unittest
from contextlib import redirect_stdout
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]


def _load(name: str, rel: str):
    spec = importlib.util.spec_from_file_location(name, ROOT / rel)
    if spec is None or spec.loader is None:
        raise RuntimeError(f"cannot load module spec for {rel}")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


class LiveControlAndSummaryToolsTest(unittest.TestCase):
    def test_live_control_and_runner_import_cleanly_without_side_effects(self):
        live = _load("live_control_test", "tools/live_control_test.py")
        checks = []
        with self.assertRaises(RuntimeError):
            live.check(checks, "forced_fail", False)
        self.assertEqual(checks, [{"check": "forced_fail", "passed": False}])

        runner = _load("run_live_control", "tools/run_live_control.py")
        self.assertTrue(callable(runner.main))
        self.assertTrue(callable(runner.bindings))

    def test_live_control_expected_version_follows_gsp_route(self):
        live = _load("live_control_test", "tools/live_control_test.py")
        for version, abi, route, expected in (
            ("auto", "620", "Y", b"580.178.04"),
            ("auto", "620", "N", b"620.73.04"),
            ("auto", "580", "Y", b"580.178.04"),
            ("auto", "580", "N", b"580.178.04"),
            ("", "620", None, b"580.178.04"),
            ("580.196.07", "620", "N", b"580.196.07"),
        ):
            with self.subTest(version=version, abi=abi, route=route):
                values = {"driver_version": version, "gsp_abi": abi}
                if route is not None:
                    values["ga10x_gsp"] = route
                # A 580.178.04 GSP-RM image is installed, so the host's firmware does not matter.
                with mock.patch.object(live, "_read_optional_text",
                                       side_effect=lambda path, default: values.get(path.name, default)), \
                        mock.patch.object(live, "_gsp_firmware_installed", return_value=True):
                    self.assertEqual(live.expected_default_versions(), (expected,))

    def test_live_control_expected_version_follows_installed_gsp_firmware(self):
        live = _load("live_control_test", "tools/live_control_test.py")
        # (580.178.04 installed, 580.196.07 installed) -> versions driver_version=auto may answer
        # with ga10x_gsp on; None means only images of unknown loader support are present.
        for has_178, has_196, expected in (
            (True, True, (b"580.178.04",)),
            (True, None, (b"580.178.04",)),
            (False, True, (b"580.196.07",)),
            (False, False, (b"580.178.04",)),
            (False, None, (b"580.196.07", b"580.178.04")),
            (None, True, (b"580.196.07", b"580.178.04")),
            (None, False, (b"580.178.04",)),
            (None, None, (b"580.196.07", b"580.178.04")),
        ):
            with self.subTest(has_178=has_178, has_196=has_196):
                values = {"driver_version": "auto", "gsp_abi": "620", "ga10x_gsp": "Y"}
                installed = {"580.178.04": has_178, "580.196.07": has_196}
                with mock.patch.object(live, "_read_optional_text",
                                       side_effect=lambda path, default: values.get(path.name, default)), \
                        mock.patch.object(live, "_gsp_firmware_installed", side_effect=installed.get):
                    self.assertEqual(live.expected_default_versions(), expected)
        # With the GA10x GSP route off, installed firmware is not consulted.
        values = {"driver_version": "auto", "gsp_abi": "620", "ga10x_gsp": "N"}
        with mock.patch.object(live, "_read_optional_text",
                               side_effect=lambda path, default: values.get(path.name, default)), \
                mock.patch.object(live, "_gsp_firmware_installed", side_effect=AssertionError):
            self.assertEqual(live.expected_default_versions(), (b"620.73.04",))

    def test_live_control_closes_first_fd_when_second_open_fails(self):
        live = _load("live_control_test", "tools/live_control_test.py")
        closed = []
        open_calls = []

        def fake_open(path, flags):
            open_calls.append(path)
            if len(open_calls) == 1:
                return 42
            raise OSError("second open failed")

        with (
            mock.patch.object(live.os, "open", side_effect=fake_open),
            mock.patch.object(live.os, "close", side_effect=lambda fd: closed.append(fd)),
        ):
            with self.assertRaisesRegex(OSError, "second open failed"):
                live.main()
        self.assertEqual(closed, [42])

    def test_run_live_control_emits_failed_report_when_rmmod_raises(self):
        runner = _load("run_live_control", "tools/run_live_control.py")
        for rmmod_exc in (OSError("rmmod missing"), subprocess.TimeoutExpired(["rmmod", "nvidia_rs"], 30)):
            with self.subTest(exc=type(rmmod_exc).__name__), tempfile.TemporaryDirectory() as tmp:
                fake_root = Path(tmp)
                (fake_root / "kernel-open").mkdir()
                (fake_root / "kernel-open" / "nvidia_rs.ko").write_bytes(b"fake-ko")
                (fake_root / "target").mkdir()
                (fake_root / "target" / "compat32-rust-driver").write_bytes(b"fake-bin")

                def fake_run(cmd, **_kwargs):
                    if cmd[0] == "insmod":
                        return subprocess.CompletedProcess(cmd, 0, "", "")
                    if cmd[0] == "rmmod":
                        raise rmmod_exc
                    return subprocess.CompletedProcess(cmd, 1, "", "probe failed")

                buf = io.StringIO()
                with (
                    mock.patch.object(runner, "R", fake_root),
                    mock.patch.object(runner.os, "geteuid", return_value=0),
                    mock.patch.object(runner, "bindings", return_value={}),
                    mock.patch.object(runner.subprocess, "run", side_effect=fake_run),
                    mock.patch.object(runner.Path, "exists", return_value=False),
                    mock.patch.object(runner.Path, "read_text", return_value=""),
                    redirect_stdout(buf),
                ):
                    rc = runner.main()
                self.assertEqual(rc, 1)
                report = json.loads(buf.getvalue())
                self.assertFalse(report["passed"])
                self.assertIn("rmmod failed", report["error"])
                self.assertEqual(report["runs"][-1]["command"], "rmmod")
                self.assertEqual(report["runs"][-1]["exit_code"], -1)

    def test_summarize_dispatch_skips_malformed_kallsyms_and_creates_parent(self):
        mod = _load("summarize_original_dispatch", "tools/summarize_original_dispatch.py")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            syms = root / "kallsyms"
            syms.write_text("not_hex t bogus\n00000010 t _nv000001rm\n", encoding="utf-8")
            sites = root / "sites.json"
            sites.write_text(json.dumps({"sites": [{"runtime_ip": "0x1", "stage": "Load"}]}), encoding="utf-8")
            regs = root / "regs.txt"
            regs.write_text("fixture 1/2 1.000000001: mem:0x1:x: 1 ABI:2 AX:0x10 DI:0x2 SI:0x8 DX:0x0\n", encoding="utf-8")
            out = root / "nested" / "dir" / "out.json"
            rc = mod.main([str(regs), "--kallsyms", str(syms), "--sites", str(sites), "--output", str(out)])
            self.assertEqual(rc, 0)
            data = json.loads(out.read_text(encoding="utf-8"))
            self.assertEqual(data["samples"], 1)
            self.assertEqual(data["events"][0]["callback"]["name"], "_nv000001rm")

            bad_sites = root / "bad_sites.json"
            bad_sites.write_text(json.dumps({"sites": [{"runtime_ip": "0x1"}]}), encoding="utf-8")
            with self.assertRaisesRegex(SystemExit, "invalid sites file"):
                mod.main([str(regs), "--kallsyms", str(syms), "--sites", str(bad_sites), "--output", str(out)])

    def test_run_live_control_bindings_fails_closed_when_sysfs_missing(self):
        runner = _load("run_live_control", "tools/run_live_control.py")
        with mock.patch.object(runner.Path, "is_dir", return_value=False):
            with self.assertRaisesRegex(RuntimeError, "PCI device inventory unavailable"):
                runner.bindings()

    def test_perf_reports_normalize_microseconds_and_nanoseconds(self):
        dispatch = _load("summarize_original_dispatch", "tools/summarize_original_dispatch.py")
        live = _load("summarize_original_live_init", "tools/summarize_original_live_init.py")
        times = ("12.345678", "12.345678901")
        expected = [12_345_678_000, 12_345_678_901]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            syms, sites, regs, out = (root / name for name in ("syms", "sites", "regs", "out"))
            syms.write_text("00000010 t _nv000001rm\n")
            sites.write_text(json.dumps({"sites": [{"runtime_ip": "0x1", "stage": "Load"}]}))
            regs.write_text("".join(
                f"fixture 1/2 {t}: mem:0x1:x: 1 ABI:2 AX:0x10 DI:0x2 SI:0x8 DX:0x0\n"
                for t in times
            ))
            dispatch.main([str(regs), "--kallsyms", str(syms), "--sites", str(sites), "--output", str(out)])
            (root / "rea-evidence-bundle.json").write_text(json.dumps({"records": [{
                "operation": "frida_session_status",
                "normalized_result": {"messages": [], "messages_truncated": False},
            }]}))
            (root / "overflow-aware-init-calls.txt").write_text("".join(
                f"fixture {t}: call 10 _nv000001rm+0x1 ([kernel]) => 20 callee+0x0\n"
                for t in times
            ))
            live.main([str(root)])
            for path, field in ((out, "perf_time_ns"),
                                (root / "live-initialization-timeline.json", "time_perf_ns")):
                with self.subTest(field=field):
                    self.assertEqual([e[field] for e in json.loads(path.read_text())["events"]], expected)

    def test_summarize_live_init_reports_missing_frida_record_cleanly(self):
        mod = _load("summarize_original_live_init", "tools/summarize_original_live_init.py")
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "rea-evidence-bundle.json").write_text(json.dumps({"records": []}), encoding="utf-8")
            (root / "overflow-aware-init-calls.txt").write_text("", encoding="utf-8")
            with self.assertRaisesRegex(SystemExit, "no frida_session_status record"):
                mod.main([str(root)])

    def test_summarize_live_init_rejects_missing_or_non_bool_messages_truncated(self):
        mod = _load("summarize_original_live_init", "tools/summarize_original_live_init.py")
        for bad_norm in (
            {"messages": []},
            {"messages": [], "messages_truncated": "false"},
            {"messages": [], "messages_truncated": None},
        ):
            with self.subTest(bad_norm=bad_norm), tempfile.TemporaryDirectory() as tmp:
                root = Path(tmp)
                bundle = {"records": [{"operation": "frida_session_status", "normalized_result": bad_norm}]}
                (root / "rea-evidence-bundle.json").write_text(json.dumps(bundle), encoding="utf-8")
                (root / "overflow-aware-init-calls.txt").write_text("", encoding="utf-8")
                with self.assertRaisesRegex(SystemExit, "missing boolean messages_truncated"):
                    mod.main([str(root)])

    def test_reconcile_fifo_bootstrap_is_importable_and_honors_env(self):
        mod = _load("reconcile_fifo", "tools/reconcile_native_fifo_live_bootstrap.py")
        with tempfile.TemporaryDirectory() as tmp:
            fake_obj = Path(tmp) / "nv-kernel.o_binary"
            fake_obj.write_bytes(b"")
            with mock.patch.dict(os.environ, {
                "NV_RS_ANALYSIS_ROOT": tmp,
                "NV_RS_RM_OBJECT": str(fake_obj),
            }):
                self.assertEqual(mod._resolve_analysis_root(), Path(tmp))
                self.assertEqual(mod._resolve_rm_object(Path(tmp)), fake_obj)


if __name__ == "__main__":
    unittest.main()
