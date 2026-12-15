"""Offline checks for tools/verify_desktop_acceptance.sh."""

from pathlib import Path
import subprocess
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "tools/verify_desktop_acceptance.sh"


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


if __name__ == "__main__":
    unittest.main()
