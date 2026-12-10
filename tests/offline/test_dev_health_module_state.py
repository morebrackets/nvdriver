#!/usr/bin/env python3
"""Run the health gate with isolated sysfs/procfs and stubbed host commands."""
import os
import re
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


class HealthModuleState(unittest.TestCase):
    def exercise(self, mode, state):
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            for directory in ("tools", "bin", "proc/sys/kernel", "sys/module"):
                (root / directory).mkdir(parents=True)
            (root / "proc/sys/kernel/tainted").write_text("0\n")
            if state is not None:
                module = root / "sys/module/nvidia_rs"
                module.mkdir()
                if state == "unreadable":
                    (module / "initstate").mkdir()
                else:
                    (module / "initstate").write_text(state + "\n")
            source = (ROOT / "tools/dev_health.sh").read_text()
            source = re.sub(r"/(sys|proc)/", lambda m: f"{root}/{m[1]}/", source)
            script = root / "tools/dev_health.sh"
            script.write_text(source)
            for name, body in {
                "ps": "exit 0\n",  # No matching D-state task; initstate is independent.
                "sudo": 'case "$*" in\n'
                '"-n true") exit 0 ;;\n'
                '"-n nvidia-smi -L") echo probe >> "$TEST_LOG"; echo "GPU 0: fixture" ;;\n'
                '"-n dmesg "*) exit 0 ;;\n'
                '*) exit 97 ;;\nesac\n',
            }.items():
                command = root / "bin" / name
                command.write_text("#!/bin/sh\n" + body)
                command.chmod(0o755)
            log = root / "probe.log"
            proc = subprocess.run(
                ["sh", str(script), mode],
                env=dict(os.environ, PATH=f"{root / 'bin'}:{os.defpath}", TEST_LOG=str(log)),
                capture_output=True, text=True, timeout=5,
            )
            return proc, log.exists()

    def test_nonlive_or_unreadable_state_blocks_pre_and_post(self):
        for state in ("coming", "going", "unexpected", "", "unreadable"):
            for mode in ("pre", "post"):
                with self.subTest(state=state, mode=mode):
                    proc, probed = self.exercise(mode, state)
                    self.assertEqual(proc.returncode, 1, proc.stdout + proc.stderr)
                    self.assertIn("nvidia_rs is not live", proc.stdout)
                    self.assertFalse(probed)

    def test_live_module_allows_post_probe(self):
        proc, probed = self.exercise("post", "live")
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertTrue(probed)

    def test_absent_module_allows_pre_but_not_post(self):
        for mode, expected in (("pre", 0), ("post", 1)):
            proc, probed = self.exercise(mode, None)
            self.assertEqual(proc.returncode, expected, proc.stdout + proc.stderr)
            self.assertFalse(probed)


if __name__ == "__main__":
    unittest.main()
