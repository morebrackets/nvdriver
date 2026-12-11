#!/usr/bin/env python3
"""Offline unit tests for capture_stock.sh, replay_live.sh, run_native_hello.py, and bringup_verdict.py."""
from __future__ import annotations

import importlib.util
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


def load_module(name: str, rel_path: str):
    path = ROOT / rel_path
    spec = importlib.util.spec_from_file_location(name, path)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


class TestBringupVerdict(unittest.TestCase):
    def test_pri_error_words_cannot_confirm_register_state(self):
        mod = load_module("bringup_verdict", "tools/bringup_verdict.py")
        # The low bits of these error words happen to match the success masks.
        bar1 = {"result": "00000000", "block_1704_after_bind": "badf0000",
                "bind_status_1710": "badf1000"}
        reasons = mod.bar1_failures(True, bar1)
        self.assertTrue(any("0x1704 AFTER THE BIND" in reason for reason in reasons))
        self.assertTrue(any("BIND STATUS 0x1710" in reason for reason in reasons))
        reasons = mod.failures(8, {"sec2_stop": "bad00005"}, {}, None)
        self.assertTrue(any("SEC2 NOT CONFIRMED STOPPED" in reason for reason in reasons))

    def test_builtin_check_passes(self) -> None:
        res = subprocess.run(
            [sys.executable, str(ROOT / "tools/bringup_verdict.py"), "--check"],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(res.returncode, 0, res.stderr + res.stdout)
        self.assertIn("cases passed", res.stdout)

    def test_malformed_and_bus_error_values(self) -> None:
        mod = load_module("bringup_verdict", "tools/bringup_verdict.py")
        self.assertEqual(mod.outcome({"stage": None}, mod.ACR_COMPLETED), "invalid")
        self.assertEqual(mod.outcome({"stage": "-1"}, mod.ACR_COMPLETED), "invalid")
        self.assertEqual(mod.outcome({"stage": "100000000"}, mod.ACR_COMPLETED), "invalid")
        self.assertEqual(mod.outcome({"stage": "00080000"}, mod.ACR_COMPLETED), "completed")


class TestRunNativeHello(unittest.TestCase):
    def test_import_has_no_side_effects_and_helpers_handle_missing(self) -> None:
        mod = load_module("run_native_hello", "tools/run_native_hello.py")
        with tempfile.TemporaryDirectory() as td:
            self.assertIsNone(mod.binding(Path(td)))
        self.assertIsNone(mod.resolve_libcuda("\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6\n"))
        self.assertIsNone(mod.resolve_libcuda("\tlibcuda.so.1 => not found\n"))

    def test_main_refuses_unbound_device_cleanly(self) -> None:
        mod = load_module("run_native_hello", "tools/run_native_hello.py")
        with self.assertRaises(SystemExit) as ctx:
            mod.main(["--pci", "ffff:ff:ff.0", "--expect-pci-driver", "nvidia_rs", "--label", "test"])
        self.assertIn("refusing mismatched PCI driver: None", str(ctx.exception))


class TestCaptureAndReplayScripts(unittest.TestCase):
    def test_shell_syntax_clean(self) -> None:
        for script in ("tools/ioctl_capture/capture_stock.sh", "tools/ioctl_capture/replay_live.sh"):
            res = subprocess.run(["sh", "-n", str(ROOT / script)], capture_output=True, text=True)
            self.assertEqual(res.returncode, 0, f"{script}: {res.stderr}")

    def test_capture_stock_rejects_bad_bdf_and_path_traversal(self) -> None:
        script = str(ROOT / "tools/ioctl_capture/capture_stock.sh")
        for bad_bdf in ("", "0000:01:00.0;id", "0000:01:00.8", "0000:01:00.A", "ffff:ff:ff.0"):
            env = {**os.environ, "NV_RS_CAPTURE_BDF": bad_bdf}
            res = subprocess.run(["sh", script, "swap"], env=env, capture_output=True, text=True)
            self.assertEqual(res.returncode, 2, f"bdf={bad_bdf!r}: {res.stdout}{res.stderr}")

        for bad_name in ("../escape", "/abs", "a/../b", "bad name", "trailing/"):
            res = subprocess.run(["sh", script, "run", bad_name, "--", "true"], capture_output=True, text=True)
            self.assertEqual(res.returncode, 2, f"name={bad_name!r}: {res.stdout}{res.stderr}")

        res_nocmd = subprocess.run(["sh", script, "run", "okname", "--"], capture_output=True, text=True)
        self.assertEqual(res_nocmd.returncode, 2, res_nocmd.stdout + res_nocmd.stderr)

        res_extra = subprocess.run(["sh", script, "restore", "extra"], capture_output=True, text=True)
        self.assertEqual(res_extra.returncode, 2, res_extra.stdout + res_extra.stderr)

    def test_capture_stock_run_propagates_exit_code_and_creates_subdir(self) -> None:
        script = str(ROOT / "tools/ioctl_capture/capture_stock.sh")
        with tempfile.TemporaryDirectory() as td:
            # Run inside a temporary copy layout so repo captures/ stays clean.
            tmp_root = Path(td)
            (tmp_root / "tools/ioctl_capture").mkdir(parents=True)
            for name in ("capture_stock.sh", "nv_ioctl_capture.c"):
                (tmp_root / "tools/ioctl_capture" / name).write_text(
                    (ROOT / "tools/ioctl_capture" / name).read_text()
                )
            tmp_script = str(tmp_root / "tools/ioctl_capture/capture_stock.sh")
            ok = subprocess.run(
                ["sh", tmp_script, "run", "sub/ok_case", "--", "sh", "-c", "echo hi"],
                capture_output=True,
                text=True,
            )
            self.assertEqual(ok.returncode, 0, ok.stdout + ok.stderr)
            self.assertTrue((tmp_root / "captures/sub/ok_case.jsonl").is_file())
            self.assertEqual((tmp_root / "captures/sub/ok_case.stdout").read_text(), "hi\n")

            fail = subprocess.run(
                ["sh", tmp_script, "run", "sub/fail_case", "--", "sh", "-c", "exit 7"],
                capture_output=True,
                text=True,
            )
            self.assertEqual(fail.returncode, 7, fail.stdout + fail.stderr)
            self.assertIn("exit=7", fail.stdout)

            # NV_CAPTURE_ALLOW_WORKLOAD_FAIL=1 permits ordinary non-zero workload exits when
            # ioctl records were captured, but keeps sudo failures, empty captures (0 records),
            # launch errors (126/127), and timeouts (124) fatal.
            allow_env = {**os.environ, "NV_CAPTURE_ALLOW_WORKLOAD_FAIL": "1"}
            allowed = subprocess.run(
                [
                    "sh",
                    tmp_script,
                    "run",
                    "sub/allowed_fail",
                    "--",
                    "sh",
                    "-c",
                    'printf "{}\\n" >> "$NV_CAPTURE_OUT"; exit 7',
                ],
                env=allow_env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(allowed.returncode, 0, allowed.stdout + allowed.stderr)

            empty_fail = subprocess.run(
                ["sh", tmp_script, "run", "sub/empty_fail", "--", "sh", "-c", "exit 7"],
                env=allow_env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(empty_fail.returncode, 7, empty_fail.stdout + empty_fail.stderr)

            sudo_fail = subprocess.run(
                ["sh", tmp_script, "run", "sub/sudo_fail", "--", "true"],
                env={**allow_env, "CAPTURE_SUDO": "false"},
                capture_output=True,
                text=True,
            )
            self.assertEqual(sudo_fail.returncode, 1, sudo_fail.stdout + sudo_fail.stderr)

            missing = subprocess.run(
                ["sh", tmp_script, "run", "sub/missing_bin", "--", "/nonexistent/capture_bin"],
                env=allow_env,
                capture_output=True,
                text=True,
            )
            self.assertEqual(missing.returncode, 127, missing.stdout + missing.stderr)

            timed = subprocess.run(
                ["sh", tmp_script, "run", "sub/timeout_case", "--", "sleep", "5"],
                env={**allow_env, "CAPTURE_TIMEOUT": "1"},
                capture_output=True,
                text=True,
            )
            self.assertEqual(timed.returncode, 124, timed.stdout + timed.stderr)

            for bad_timeout in ("--help", "0", "-5", "abc"):
                bad_to = subprocess.run(
                    ["sh", tmp_script, "run", "sub/bad_timeout", "--", "true"],
                    env={**allow_env, "CAPTURE_TIMEOUT": bad_timeout},
                    capture_output=True,
                    text=True,
                )
                self.assertEqual(bad_to.returncode, 2, f"timeout={bad_timeout!r}: {bad_to.stdout}{bad_to.stderr}")

    def test_replay_live_arguments_without_golden(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            script = root / "tools/ioctl_capture/replay_live.sh"
            script.parent.mkdir(parents=True)
            script.write_text((ROOT / "tools/ioctl_capture/replay_live.sh").read_text())

            def run(*args):
                return subprocess.run(["sh", script, *args], capture_output=True, text=True, timeout=5)

            for flag in ("-h", "--help"):
                result = run(flag)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("--update", result.stdout)
                self.assertIn("baseline", result.stdout)
                self.assertEqual(result.stderr, "")
            self.assertFalse((root / "captures").exists())

            for args in (("--bogus",), ("--update", "extra"), ("--help", "--update"), ("--update", "-h")):
                result = run(*args)
                self.assertEqual(result.returncode, 2, args)
                self.assertIn("usage:", result.stderr)
            for args in ((), ("--update",)):
                result = run(*args)
                self.assertEqual(result.returncode, 2, args)
                self.assertIn("missing golden capture", result.stderr)


if __name__ == "__main__":
    unittest.main()
