"""Boot-loader module selection in a private filesystem with recording commands."""
from pathlib import Path
import subprocess
import tempfile
import unittest

from test_uninstall_unbind_order import sandbox_works

ROOT = Path(__file__).resolve().parents[2]


@unittest.skipUnless(sandbox_works(), "requires bubblewrap and a usable namespace")
class DesktopStockModulesTests(unittest.TestCase):
    def test_stage1_loads_stock_modules_in_their_installed_format(self):
        # Run the installer's own hook renderer (the `{ ... } > /usr/local/sbin/nvidia-rs-boot.sh` block) for the 580
        # form, with tools/desktop_release.sh loaded for the helpers it embeds through `declare -f`, without installing
        # its units or boot files.
        installer = (ROOT / "tools/install_desktop_boot.sh").read_text()
        renderer = installer.split("\n{\n    cat <<'EOF'\n#!/usr/bin/env bash\n", 1)
        renderer = "{\n    cat <<'EOF'\n#!/usr/bin/env bash\n" + renderer[1]
        renderer = renderer.split("\n} > /usr/local/sbin/nvidia-rs-boot.sh\n", 1)[0] + "\n}\n"
        script = '. "$1"\nPCI_BDF=0000:01:00.0\nNV_RS_FORM=580\n' + renderer
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            loader = subprocess.check_output(
                ["bash", "-c", script, "render", str(ROOT / "tools/desktop_release.sh")], text=True)
            self.assertIn("nv_rs_load_stock_deps ()", loader)
            self.assertIn("nv_rs_stock_580_ko ()", loader)
            (work / "loader").write_text(loader)
            (work / "cmdline").write_text("nv_rs_desktop=stage1\n")
            (work / "sys/bus/pci/drivers/nvidia_rs/0000:01:00.0").mkdir(parents=True)
            for stock_dir in ("nvidia-580-open", "nvidia-580srv-open", "nvidia-580", "nvidia-580srv"):
                stock = work / "modules/test-kernel/kernel" / stock_dir
                stock.mkdir(parents=True)
                (work / "hooks").write_text(
                    "uname() { echo test-kernel; }\nmodprobe() { :; }\nmodinfo() { echo 580; }\n"
                    "mknod() { :; }\nudevadm() { :; }\n"
                    f"insmod() {{ case \"$1\" in */{stock_dir}/*) "
                    "echo \"$1\" >> /work/loaded; test -f \"$1\" ;; *) : ;; esac; }\n"
                )
                for ext in (".zst", ".xz", ".gz", ""):
                    with self.subTest(stock_dir=stock_dir, ext=ext):
                        files = [stock / (name + ".ko" + ext) for name in ("nvidia-modeset", "nvidia-drm")]
                        for file in files:
                            file.touch()
                        (work / "loaded").unlink(missing_ok=True)
                        proc = subprocess.run(
                            ["bwrap", "--unshare-all", "--die-with-parent", "--cap-drop", "ALL",
                             "--ro-bind", "/usr", "/usr", "--symlink", "usr/bin", "/bin",
                             "--symlink", "usr/lib", "/lib", "--symlink", "usr/lib64", "/lib64",
                             "--dev", "/dev", "--tmpfs", "/run", "--bind", tmp, "/work",
                             "--ro-bind", str(work / "sys"), "/sys",
                             "--ro-bind", str(work / "cmdline"), "/proc/cmdline",
                             "--ro-bind", str(work / "modules"), "/usr/lib/modules", "--clearenv",
                             "--setenv", "PATH", "/usr/bin:/bin", "--setenv", "BASH_ENV", "/work/hooks",
                             "/bin/bash", "/work/loader"], capture_output=True, text=True, timeout=5,
                        )
                        selected = [Path(line).name for line in (work / "loaded").read_text().splitlines()]
                        self.assertEqual(selected, [file.name for file in files])
                        self.assertEqual(proc.returncode, 0, proc.stderr)
                        for file in files:
                            file.unlink()
                stock.rmdir()


if __name__ == "__main__":
    unittest.main()
