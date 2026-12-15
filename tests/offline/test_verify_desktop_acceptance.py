"""Offline checks for tools/verify_desktop_acceptance.sh."""

from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "tools/verify_desktop_acceptance.sh"


def _source_helpers_snippet() -> str:
    """Extract only the probe helper definitions from verify_desktop_acceptance.sh."""
    text = SCRIPT.read_text(encoding="utf-8")
    body = text.split('EXPECTED_GPU_PATTERN=', 1)[1]
    return "set -euo pipefail\nEXPECTED_GPU_PATTERN=" + body.split(
        'echo "=== 0. Machine safety pre-check ==="', 1
    )[0]


class VerifyDesktopAcceptanceTests(unittest.TestCase):
    def test_bash_syntax_is_valid(self) -> None:
        subprocess.run(["bash", "-n", str(SCRIPT)], check=True)

    def test_no_hardcoded_single_gpu_or_resolution(self) -> None:
        text = SCRIPT.read_text(encoding="utf-8")
        self.assertNotIn("RTX 3080 Ti", text)
        self.assertNotIn("3840x2160", text)
        self.assertIn("EXPECTED_GPU_PATTERN", text)
        self.assertIn("EXPECTED_MODE_PATTERN", text)
        self.assertIn("vaapi_nvdec_profiles", text)
        self.assertIn("hda_hdmi_dp_eld_valid", text)

    def test_vulkan_probe_matches_devices_section_only(self) -> None:
        helpers = _source_helpers_snippet()
        fake_llvmpipe = (
            "Instance Layers: count = 1\n"
            "\tVK_LAYER_NV_optimus NVIDIA Optimus layer\n\n"
            "Devices:\n"
            "========\n"
            "GPU0:\n"
            "\tdeviceName = llvmpipe (LLVM 19.1.0, 256 bits)\n"
        )
        fake_nvidia = (
            "Devices:\n"
            "========\n"
            "GPU0:\n"
            "\tdeviceName = NVIDIA GeForce RTX 4060\n"
        )
        for sample, expected_rc in ((fake_llvmpipe, 1), (fake_nvidia, 0)):
            proc = subprocess.run(
                ["bash", "-c", f'{helpers}\nprintf "%s" "$1" | extract_vulkan_device_names | grep -qE -- "$EXPECTED_GPU_PATTERN"', "test", sample],
                capture_output=True, text=True, check=False,
            )
            self.assertEqual(proc.returncode, expected_rc, proc.stderr)

    def test_connected_mode_probe_scopes_to_nvidia_card_and_no_shell_eval(self) -> None:
        helpers = _source_helpers_snippet()
        with tempfile.TemporaryDirectory() as tmp:
            drm = Path(tmp)
            # Non-NVIDIA card0 has 1920x1080; NVIDIA card1 has only 1280x720.
            (drm / "card0/device").mkdir(parents=True)
            (drm / "card0/device/vendor").write_text("0x8086\n")
            (drm / "card0-HDMI-A-1").mkdir(parents=True)
            (drm / "card0-HDMI-A-1/modes").write_text("1920x1080\n")
            (drm / "card1/device").mkdir(parents=True)
            (drm / "card1/device/vendor").write_text("0x10de\n")
            (drm / "card1-DP-1").mkdir(parents=True)
            (drm / "card1-DP-1/modes").write_text("1280x720\n")

            # Must not match card0's mode when looking for 1920x1080 on NVIDIA card1.
            p_miss = subprocess.run(
                ["bash", "-c", f'DRM_SYSFS_ROOT="{drm}" EXPECTED_MODE_PATTERN="1920x1080"\n{helpers}\nrun_connected_mode_probe'],
                capture_output=True, text=True, check=False,
            )
            self.assertNotEqual(p_miss.returncode, 0)

            # Must match NVIDIA card1's mode and never execute shell metacharacters.
            marker = drm / "pwned"
            p_safe = subprocess.run(
                ["bash", "-c", f'{helpers}\nrun_connected_mode_probe'],
                env={
                    "PATH": "/usr/bin:/bin",
                    "DRM_SYSFS_ROOT": str(drm),
                    "EXPECTED_MODE_PATTERN": f"1280x720|$(touch {marker})",
                },
                capture_output=True, text=True, check=False,
            )
            self.assertEqual(p_safe.returncode, 0, p_safe.stderr)
            self.assertFalse(marker.exists())

    def test_hda_eld_probe_rejects_disconnected_pin_and_accepts_valid_eld(self) -> None:
        helpers = _source_helpers_snippet()
        with tempfile.TemporaryDirectory() as tmp:
            asound = Path(tmp)
            card = asound / "card1"
            card.mkdir()
            (card / "eld#0.0").write_text("monitor_present\t0\neld_valid\t0\n")
            p_empty = subprocess.run(
                ["bash", "-c", f'ASOUND_PROC_ROOT="{asound}"\n{helpers}\nrun_hda_eld_probe'],
                capture_output=True, text=True, check=False,
            )
            self.assertNotEqual(p_empty.returncode, 0)

            (card / "eld#0.1").write_text("monitor_present\t1\neld_valid\t1\nmonitor_name\tDELL\n")
            p_ok = subprocess.run(
                ["bash", "-c", f'ASOUND_PROC_ROOT="{asound}"\n{helpers}\nrun_hda_eld_probe'],
                capture_output=True, text=True, check=False,
            )
            self.assertEqual(p_ok.returncode, 0, p_ok.stderr)


if __name__ == "__main__":
    unittest.main()
