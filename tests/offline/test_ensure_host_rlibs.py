#!/usr/bin/env python3
"""Offline tests for tools/ensure_host_rlibs.py and tools/host_rlib_env.sh."""

from __future__ import annotations

import concurrent.futures
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import unittest

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location(
    "ensure_host_rlibs", ROOT / "tools/ensure_host_rlibs.py"
)
if SPEC is None or SPEC.loader is None:
    raise RuntimeError("cannot load tools/ensure_host_rlibs.py")
mod = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(mod)


class EnsureHostRlibsTests(unittest.TestCase):
    @staticmethod
    def _copy_builder(root: Path) -> Path:
        script = root / "tools/ensure_host_rlibs.py"
        script.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / "tools/ensure_host_rlibs.py", script)
        toolchain_file = ROOT / "rust-toolchain.toml"
        if toolchain_file.is_file():
            shutil.copyfile(toolchain_file, root / "rust-toolchain.toml")
        return script

    def test_common_flags_preserve_debug_assertions_and_overflow_checks(self) -> None:
        flags = list(mod.COMMON_FLAGS)
        self.assertIn("debug-assertions=yes", flags)
        self.assertIn("overflow-checks=yes", flags)

    def test_parse_dep_info_handles_escapes_env_deps_colons_and_dollars(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            dep = Path(td) / "sample.d"
            dep.write_text(
                "# unrelated comment: ignored\n"
                "# env-dep:NV_FOO=bar=baz\n"
                "# env-dep:NV_UNSET\n"
                "/tmp/job:1/out/lib.rlib: src/a.rs \\\n"
                "  src/dir\\ with\\ space/b$$1.rs src/hash\\#file.rs src/trail\\ \n"
                "src/a.rs:\n",
                encoding="utf-8",
            )
            deps, env_deps = mod.parse_dep_info(dep)
            self.assertEqual(
                deps,
                {
                    ROOT / "src/a.rs",
                    ROOT / "src/dir with space/b$$1.rs",
                    ROOT / "src/hash\\#file.rs",
                    ROOT / "src/trail ",
                },
            )
            self.assertEqual(env_deps, {"NV_FOO": "bar=baz", "NV_UNSET": None})

    def test_parse_dep_info_matches_real_rustc_producer(self) -> None:
        rustc = mod.resolve_rustc(None)
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            for dirname in ("dir$$name", r"dir\#hash", "dir with spaces", "dir:colon"):
                with self.subTest(dirname=dirname):
                    d = base / dirname
                    d.mkdir()
                    src = d / "lib.rs"
                    src.write_text("pub fn probe() -> u32 { 1 }\n", encoding="utf-8")
                    out = d / "libprobe.rlib"
                    dep = d / "libprobe.d"
                    subprocess.run(
                        [
                            str(rustc),
                            "--edition=2024",
                            "--crate-name",
                            "probe",
                            "--crate-type=rlib",
                            f"--emit=dep-info={dep},link",
                            str(src),
                            "-o",
                            str(out),
                        ],
                        cwd=mod.ROOT,
                        check=True,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                        text=True,
                    )
                    deps, _ = mod.parse_dep_info(dep)
                    self.assertIn(src, deps)

    def test_receipt_invalidation_on_content_tampered_output_env_and_flags(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td)
            abi = root / mod.ABI_SRC
            core = root / mod.CORE_SRC
            blob = root / "src/nvidia/src/blob.bin"
            abi.parent.mkdir(parents=True)
            core.parent.mkdir(parents=True)
            abi.write_text("pub const X: u32 = 1;\n", encoding="utf-8")
            core.write_text("pub const Y: u32 = 2;\n", encoding="utf-8")
            blob.write_bytes(b"BLOB0001")
            out_dir = root / f"v{mod.RECEIPT_VERSION}-deadbeef"
            out_dir.mkdir()
            for name in mod.OUTPUT_NAMES:
                (out_dir / name).write_bytes(b"rlib-ok!")

            rs_hashes = {
                mod.ABI_SRC.as_posix(): mod.sha256_file(abi),
                mod.CORE_SRC.as_posix(): mod.sha256_file(core),
            }
            input_hashes = {
                **rs_hashes,
                "src/nvidia/src/blob.bin": mod.sha256_file(blob),
            }
            receipt = {
                "version": mod.RECEIPT_VERSION,
                "rustc_version": "rustc 1.100.0",
                "flags": list(mod.COMMON_FLAGS),
                "env_deps": {"NV_RS_TEST_ENV_DEP": None},
                "outputs": {
                    name: mod.output_info(out_dir / name) for name in mod.OUTPUT_NAMES
                },
                "inputs": input_hashes,
                "rs_manifest": rs_hashes,
            }
            (out_dir / "receipt.json").write_text(
                json.dumps(receipt), encoding="utf-8"
            )

            orig_root = mod.ROOT
            orig_env = os.environ.pop("NV_RS_TEST_ENV_DEP", None)
            mod.ROOT = root
            try:
                self.assertTrue(
                    mod.verify_receipt_dir(
                        out_dir, "rustc 1.100.0", list(mod.COMMON_FLAGS)
                    )
                )
                # Wrong rustc version or flags invalidates cache.
                self.assertFalse(
                    mod.verify_receipt_dir(
                        out_dir, "rustc 1.101.0", list(mod.COMMON_FLAGS)
                    )
                )
                self.assertFalse(
                    mod.verify_receipt_dir(
                        out_dir, "rustc 1.100.0", ["--edition=2024"]
                    )
                )
                # Env-dep change invalidates cache.
                os.environ["NV_RS_TEST_ENV_DEP"] = "1"
                self.assertFalse(
                    mod.verify_receipt_dir(
                        out_dir, "rustc 1.100.0", list(mod.COMMON_FLAGS)
                    )
                )
                os.environ.pop("NV_RS_TEST_ENV_DEP", None)

                # Same-size, same-mtime .rs change invalidates via rs_manifest sha256.
                st = core.stat()
                core.write_text("pub const Y: u32 = 3;\n", encoding="utf-8")
                os.utime(core, ns=(st.st_atime_ns, st.st_mtime_ns))
                self.assertFalse(
                    mod.verify_receipt_dir(
                        out_dir, "rustc 1.100.0", list(mod.COMMON_FLAGS)
                    )
                )
                core.write_text("pub const Y: u32 = 2;\n", encoding="utf-8")
                self.assertTrue(
                    mod.verify_receipt_dir(
                        out_dir, "rustc 1.100.0", list(mod.COMMON_FLAGS)
                    )
                )

                # Same-size, same-mtime non-.rs input change invalidates via inputs sha256.
                bst = blob.stat()
                blob.write_bytes(b"BLOB0002")
                os.utime(blob, ns=(bst.st_atime_ns, bst.st_mtime_ns))
                self.assertFalse(
                    mod.verify_receipt_dir(
                        out_dir, "rustc 1.100.0", list(mod.COMMON_FLAGS)
                    )
                )
                blob.write_bytes(b"BLOB0001")
                self.assertTrue(
                    mod.verify_receipt_dir(
                        out_dir, "rustc 1.100.0", list(mod.COMMON_FLAGS)
                    )
                )

                # Legacy v2 receipt (without rs_manifest) and malformed rs_manifest are rejected.
                for bad_receipt in (
                    {k: v for k, v in receipt.items() if k != "rs_manifest"} | {"version": 2},
                    receipt | {"rs_manifest": ["not-a-dict"]},
                ):
                    (out_dir / "receipt.json").write_text(
                        json.dumps(bad_receipt), encoding="utf-8"
                    )
                    self.assertFalse(
                        mod.verify_receipt_dir(
                            out_dir, "rustc 1.100.0", list(mod.COMMON_FLAGS)
                        )
                    )
                (out_dir / "receipt.json").write_text(
                    json.dumps(receipt), encoding="utf-8"
                )

                # Invalid UTF-8 in receipt.json or latest.json invalidates metadata
                # without aborting verification or skipping later valid candidates.
                (out_dir / "receipt.json").write_bytes(b"\xff\xfe\x00")
                self.assertFalse(
                    mod.verify_receipt_dir(
                        out_dir, "rustc 1.100.0", list(mod.COMMON_FLAGS)
                    )
                )
                (out_dir / "receipt.json").write_text(
                    json.dumps(receipt), encoding="utf-8"
                )
                (root / "latest.json").write_bytes(b"\xff\xfe\x00")
                damaged_dir = root / f"v{mod.RECEIPT_VERSION}-ffffffff"
                damaged_dir.mkdir()
                (damaged_dir / "receipt.json").write_bytes(b"\xff\xfe\x00")
                self.assertEqual(
                    mod.find_fresh_artifact_dir(
                        root, "rustc 1.100.0", list(mod.COMMON_FLAGS)
                    ),
                    out_dir,
                )

                # Same-size, same-mtime output tampering invalidates via output sha256.
                out_core = out_dir / "libnv_rs_core.rlib"
                ost = out_core.stat()
                out_core.write_bytes(b"TAMPERED")
                os.utime(out_core, ns=(ost.st_atime_ns, ost.st_mtime_ns))
                self.assertFalse(
                    mod.verify_receipt_dir(
                        out_dir, "rustc 1.100.0", list(mod.COMMON_FLAGS)
                    )
                )
            finally:
                mod.ROOT = orig_root
                if orig_env is not None:
                    os.environ["NV_RS_TEST_ENV_DEP"] = orig_env
                else:
                    os.environ.pop("NV_RS_TEST_ENV_DEP", None)

    def test_module_shadowing_invalidates_cache_and_fails_real_rustc(self) -> None:
        rustc = mod.resolve_rustc(None)
        with tempfile.TemporaryDirectory() as td:
            root = Path(td) / "repo"
            script = self._copy_builder(root)
            abi = root / mod.ABI_SRC
            core = root / mod.CORE_SRC
            compute = root / "src/nvidia/src/compute.rs"
            abi.parent.mkdir(parents=True)
            core.parent.mkdir(parents=True)
            abi.write_text("pub const ABI_VAL: u32 = 1;\n", encoding="utf-8")
            core.write_text("pub mod compute;\n", encoding="utf-8")
            compute.write_text("pub const COMPUTE_VAL: u32 = 2;\n", encoding="utf-8")

            cache_root = root / "target/host-rlib"
            cmd = [
                sys.executable,
                str(script),
                "--out-dir",
                str(cache_root),
                "--rustc",
                str(rustc),
            ]
            first = subprocess.run(cmd, cwd=root, capture_output=True, text=True, check=True)
            artifact_dir = Path(first.stdout.strip())
            self.assertTrue(artifact_dir.is_dir())

            verify_cmd = [
                sys.executable,
                str(script),
                "--verify-only",
                "--out-dir",
                str(artifact_dir),
                "--rustc",
                str(rustc),
            ]
            self.assertEqual(
                subprocess.run(verify_cmd, cwd=root, capture_output=True, text=True).returncode,
                0,
            )

            # Adding compute/mod.rs without touching lib.rs or compute.rs must
            # invalidate the cached receipt and trigger rustc's E0761 error.
            shadow = root / "src/nvidia/src/compute/mod.rs"
            shadow.parent.mkdir()
            shadow.write_text("pub const COMPUTE_VAL: u32 = 3;\n", encoding="utf-8")
            self.assertNotEqual(
                subprocess.run(verify_cmd, cwd=root, capture_output=True, text=True).returncode,
                0,
            )
            failed = subprocess.run(cmd, cwd=root, capture_output=True, text=True)
            self.assertNotEqual(failed.returncode, 0)
            self.assertIn("E0761", failed.stderr)

            # A directory literally named compute/mod.rs also breaks rustc and must invalidate.
            shadow.unlink()
            shadow.mkdir()
            self.assertNotEqual(
                subprocess.run(verify_cmd, cwd=root, capture_output=True, text=True).returncode,
                0,
            )
            failed_dir = subprocess.run(cmd, cwd=root, capture_output=True, text=True)
            self.assertNotEqual(failed_dir.returncode, 0)
            self.assertIn("E0761", failed_dir.stderr)
            shadow.rmdir()
            shadow.parent.rmdir()

            # A symlinked directory exposing compute/mod.rs must also invalidate and trigger E0761.
            ext_dir = Path(td) / "external_compute"
            ext_dir.mkdir()
            (ext_dir / "mod.rs").write_text("pub const COMPUTE_VAL: u32 = 4;\n", encoding="utf-8")
            shadow.parent.symlink_to(ext_dir)
            self.assertNotEqual(
                subprocess.run(verify_cmd, cwd=root, capture_output=True, text=True).returncode,
                0,
            )
            failed_sym = subprocess.run(cmd, cwd=root, capture_output=True, text=True)
            self.assertNotEqual(failed_sym.returncode, 0)
            self.assertIn("E0761", failed_sym.stderr)

            # A valid symlinked module directory (without compute.rs) builds and caches cleanly.
            saved_compute = compute.read_text(encoding="utf-8")
            compute.unlink()
            sym_ok = subprocess.run(cmd, cwd=root, capture_output=True, text=True, check=True)
            sym_artifact = Path(sym_ok.stdout.strip())
            self.assertNotEqual(sym_artifact, artifact_dir)
            self.assertEqual(
                subprocess.run(cmd, cwd=root, capture_output=True, text=True, check=True).stdout.strip(),
                str(sym_artifact),
            )
            shadow.parent.unlink()
            compute.write_text(saved_compute, encoding="utf-8")

            # Removing the shadowing entry restores cache hit on the original artifact dir.
            reused = subprocess.run(cmd, cwd=root, capture_output=True, text=True, check=True)
            self.assertEqual(Path(reused.stdout.strip()), artifact_dir)

            # A broken .rs symlink fails closed even when rustc itself ignores it.
            broken = root / "src/nvidia/src/unused_broken.rs"
            broken.symlink_to(Path(td) / "does_not_exist.rs")
            self.assertNotEqual(
                subprocess.run(verify_cmd, cwd=root, capture_output=True, text=True).returncode,
                0,
            )
            broken_build = subprocess.run(cmd, cwd=root, capture_output=True, text=True)
            self.assertNotEqual(broken_build.returncode, 0)
            self.assertIn("cannot snapshot source manifest", broken_build.stderr)
            broken.unlink()

            # An ancestor symlink cycle (-> ROOT) fails closed immediately without escaping SOURCE_TREES.
            up_cycle = root / "src/nvidia/src/up_cycle"
            up_cycle.symlink_to(root)
            self.assertNotEqual(
                subprocess.run(verify_cmd, cwd=root, capture_output=True, text=True).returncode,
                0,
            )
            cycle_build = subprocess.run(cmd, cwd=root, capture_output=True, text=True)
            self.assertNotEqual(cycle_build.returncode, 0)
            self.assertIn("symlink cycle", cycle_build.stderr)
            up_cycle.unlink()

    def test_symlink_retarget_invalidates_non_rs_include_cache(self) -> None:
        rustc = mod.resolve_rustc(None)
        with tempfile.TemporaryDirectory() as td:
            base = Path(td)
            root = base / "repo"
            script = self._copy_builder(root)
            abi = root / mod.ABI_SRC
            core = root / mod.CORE_SRC
            abi.parent.mkdir(parents=True)
            core.parent.mkdir(parents=True)
            abi.write_text("pub const ABI_VAL: u32 = 1;\n", encoding="utf-8")
            core.write_text(
                "pub mod symdir;\n"
                'pub const BLOB: &[u8] = include_bytes!("blob.bin");\n',
                encoding="utf-8",
            )

            blob_a = base / "blob_a.bin"
            blob_b = base / "blob_b.bin"
            blob_a.write_bytes(b"BLOB_A")
            blob_b.write_bytes(b"BLOB_B")

            ext_a = base / "ext_a"
            ext_b = base / "ext_b"
            ext_a.mkdir()
            ext_b.mkdir()
            mod_src = 'pub const DATA: &[u8] = include_bytes!("data.bin");\n'
            (ext_a / "mod.rs").write_text(mod_src, encoding="utf-8")
            (ext_b / "mod.rs").write_text(mod_src, encoding="utf-8")
            (ext_a / "data.bin").write_bytes(b"DATA_A")
            (ext_b / "data.bin").write_bytes(b"DATA_B")

            blob_link = root / "src/nvidia/src/blob.bin"
            dir_link = root / "src/nvidia/src/symdir"
            blob_link.symlink_to(blob_a)
            dir_link.symlink_to(ext_a)

            cache_root = root / "target/host-rlib"
            cmd = [
                sys.executable,
                str(script),
                "--out-dir",
                str(cache_root),
                "--rustc",
                str(rustc),
            ]
            first = subprocess.run(cmd, cwd=root, capture_output=True, text=True, check=True)
            artifact_a = Path(first.stdout.strip())
            receipt_a = json.loads((artifact_a / "receipt.json").read_text(encoding="utf-8"))
            self.assertIn("src/nvidia/src/blob.bin", receipt_a["inputs"])
            self.assertIn("src/nvidia/src/symdir/data.bin", receipt_a["inputs"])
            self.assertNotIn(str(blob_a.resolve()), receipt_a["inputs"])
            self.assertNotIn(str((ext_a / "data.bin").resolve()), receipt_a["inputs"])

            verify_cmd = [
                sys.executable,
                str(script),
                "--verify-only",
                "--out-dir",
                str(artifact_a),
                "--rustc",
                str(rustc),
            ]
            # Unchanged symlink targets with unchanged content keep the cache hit.
            self.assertEqual(
                subprocess.run(verify_cmd, cwd=root, capture_output=True, text=True).returncode,
                0,
            )
            self.assertEqual(
                Path(
                    subprocess.run(cmd, cwd=root, capture_output=True, text=True, check=True).stdout.strip()
                ),
                artifact_a,
            )

            # Retargeting the symlinked include file while target A remains unchanged invalidates.
            blob_link.unlink()
            blob_link.symlink_to(blob_b)
            self.assertNotEqual(
                subprocess.run(verify_cmd, cwd=root, capture_output=True, text=True).returncode,
                0,
            )
            artifact_b = Path(
                subprocess.run(cmd, cwd=root, capture_output=True, text=True, check=True).stdout.strip()
            )
            self.assertNotEqual(artifact_b, artifact_a)

            # Restoring blob_link hits artifact_a again.
            blob_link.unlink()
            blob_link.symlink_to(blob_a)
            self.assertEqual(
                Path(
                    subprocess.run(cmd, cwd=root, capture_output=True, text=True, check=True).stdout.strip()
                ),
                artifact_a,
            )

            # Retargeting the symlinked directory with matching .rs but different include_bytes!
            # invalidates even though ext_a remains unchanged on disk.
            dir_link.unlink()
            dir_link.symlink_to(ext_b)
            self.assertNotEqual(
                subprocess.run(verify_cmd, cwd=root, capture_output=True, text=True).returncode,
                0,
            )
            artifact_c = Path(
                subprocess.run(cmd, cwd=root, capture_output=True, text=True, check=True).stdout.strip()
            )
            self.assertNotEqual(artifact_c, artifact_a)

            # Upgrade case: a legacy v3 receipt that recorded resolved symlink
            # targets must be rejected even while the original targets remain
            # intact on disk and rs_manifest still matches.
            dir_link.unlink()
            dir_link.symlink_to(ext_a)
            blob_link.unlink()
            blob_link.symlink_to(blob_b)
            upgrade_cache = root / "target/host-rlib-upgrade"
            v3_dir = upgrade_cache / "v3-legacy"
            shutil.copytree(artifact_a, v3_dir)
            v3_inputs = dict(receipt_a["inputs"])
            v3_inputs[str(blob_a.resolve())] = v3_inputs.pop("src/nvidia/src/blob.bin")
            v3_inputs[str((ext_a / "data.bin").resolve())] = v3_inputs.pop(
                "src/nvidia/src/symdir/data.bin"
            )
            v3_receipt = receipt_a | {"version": 3, "inputs": v3_inputs}
            (v3_dir / "receipt.json").write_text(
                json.dumps(v3_receipt), encoding="utf-8"
            )
            (upgrade_cache / "latest.json").write_text(
                json.dumps({"dir": v3_dir.name}), encoding="utf-8"
            )
            self.assertNotEqual(
                subprocess.run(
                    [
                        sys.executable,
                        str(script),
                        "--verify-only",
                        "--out-dir",
                        str(v3_dir),
                        "--rustc",
                        str(rustc),
                    ],
                    cwd=root,
                    capture_output=True,
                    text=True,
                ).returncode,
                0,
            )
            upgraded = Path(
                subprocess.run(
                    [
                        sys.executable,
                        str(script),
                        "--out-dir",
                        str(upgrade_cache),
                        "--rustc",
                        str(rustc),
                    ],
                    cwd=root,
                    capture_output=True,
                    text=True,
                    check=True,
                ).stdout.strip()
            )
            self.assertNotEqual(upgraded, v3_dir)
            self.assertTrue(upgraded.name.startswith(f"v{mod.RECEIPT_VERSION}-"))
            upgraded_receipt = json.loads(
                (upgraded / "receipt.json").read_text(encoding="utf-8")
            )
            self.assertEqual(upgraded_receipt["version"], mod.RECEIPT_VERSION)
            self.assertEqual(
                upgraded_receipt["inputs"]["src/nvidia/src/blob.bin"],
                mod.sha256_file(blob_b),
            )

    def test_mid_build_added_rs_file_refuses_stale_cache(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            root = Path(td) / "repo"
            script = self._copy_builder(root)
            abi = root / mod.ABI_SRC
            core = root / mod.CORE_SRC
            abi.parent.mkdir(parents=True)
            core.parent.mkdir(parents=True)
            abi.write_text("pub const X: u32 = 1;\n", encoding="utf-8")
            core.write_text("pub const Y: u32 = 2;\n", encoding="utf-8")

            shadow_dir = root / "src/nvidia/src/extra"
            fake_rustc = Path(td) / "fake_rustc"
            fake_rustc.write_text(
                "#!/usr/bin/env python3\n"
                "import pathlib, sys\n"
                "args = sys.argv[1:]\n"
                "if '-vV' in args:\n"
                "    print('rustc fake 1.100.0')\n"
                "    raise SystemExit(0)\n"
                "out = pathlib.Path(args[args.index('-o') + 1])\n"
                "dep = pathlib.Path([a for a in args if a.startswith('--emit=dep-info=')][0].split('=', 2)[2].split(',')[0])\n"
                "src = [a for a in args if a.endswith('.rs')][0]\n"
                f"sdir = pathlib.Path({str(shadow_dir)!r})\n"
                "sdir.mkdir(exist_ok=True)\n"
                "# Mutate an added *.rs file on every compile attempt to force refusal.\n"
                "counter = len(list(sdir.glob('added_*.rs')))\n"
                "(sdir / f'added_{counter}.rs').write_text(f'pub const N: u32 = {counter};\\n', encoding='utf-8')\n"
                "out.write_bytes(b'fake-rlib')\n"
                "escaped_src = src.replace(' ', '\\\\ ')\n"
                "dep.write_text(f'{out}: {escaped_src}\\n', encoding='utf-8')\n",
                encoding="utf-8",
            )
            fake_rustc.chmod(0o755)

            cache_root = root / "target/host-rlib"
            proc = subprocess.run(
                [
                    sys.executable,
                    str(script),
                    "--out-dir",
                    str(cache_root),
                    "--rustc",
                    str(fake_rustc),
                ],
                cwd=root,
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("source inputs changed during host rlib build", proc.stderr)
            self.assertFalse((cache_root / "latest.json").exists())
            self.assertEqual(list(cache_root.glob("v*-*")), [])
            self.assertEqual(
                [p for p in cache_root.glob(".build.*") if p.name != ".build.lock"], []
            )

    def test_concurrent_builds_and_verify_only_with_fake_rustc(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            scratch = Path(td)
            cache = scratch / "job:1" / "rlibs"
            fake_rustc = scratch / "fake_rustc"
            fake_rustc.write_text(
                "#!/usr/bin/env python3\n"
                "import pathlib, sys\n"
                "args = sys.argv[1:]\n"
                "if '-vV' in args:\n"
                "    print('rustc fake 1.100.0')\n"
                "    raise SystemExit(0)\n"
                "print('noisy stdout that must not leak to HOST_RLIB_DIR')\n"
                "out = pathlib.Path(args[args.index('-o') + 1])\n"
                "dep = pathlib.Path([a for a in args if a.startswith('--emit=dep-info=')][0].split('=', 2)[2].split(',')[0])\n"
                "src = [a for a in args if a.endswith('.rs')][0]\n"
                "out.write_bytes(b'fake-rlib:' + src.encode())\n"
                "escaped_src = src.replace(' ', '\\\\ ')\n"
                "dep.write_text(f'{out}: {escaped_src}\\n', encoding='utf-8')\n",
                encoding="utf-8",
            )
            fake_rustc.chmod(0o755)

            def run_once() -> str:
                proc = subprocess.run(
                    [
                        sys.executable,
                        str(ROOT / "tools/ensure_host_rlibs.py"),
                        "--out-dir",
                        str(cache),
                        "--rustc",
                        str(fake_rustc),
                    ],
                    cwd=ROOT,
                    capture_output=True,
                    text=True,
                    check=True,
                )
                return proc.stdout.strip()

            with concurrent.futures.ThreadPoolExecutor(max_workers=4) as pool:
                results = list(pool.map(lambda _: run_once(), range(4)))

            self.assertEqual(len(set(results)), 1)
            artifact_dir = Path(results[0])
            self.assertTrue(artifact_dir.is_dir())
            self.assertEqual(artifact_dir.parent, cache.resolve())
            self.assertTrue((artifact_dir / "libnv_rs_abi.rlib").is_file())
            self.assertTrue((artifact_dir / "libnv_rs_core.rlib").is_file())

            # --verify-only accepts the immutable artifact dir and rejects cache root.
            ok = subprocess.run(
                [
                    sys.executable,
                    str(ROOT / "tools/ensure_host_rlibs.py"),
                    "--verify-only",
                    "--out-dir",
                    str(artifact_dir),
                    "--rustc",
                    str(fake_rustc),
                ],
                cwd=ROOT,
                capture_output=True,
                text=True,
            )
            self.assertEqual(ok.returncode, 0, ok.stderr)
            self.assertEqual(ok.stdout.strip(), str(artifact_dir))

            bad = subprocess.run(
                [
                    sys.executable,
                    str(ROOT / "tools/ensure_host_rlibs.py"),
                    "--verify-only",
                    "--out-dir",
                    str(cache),
                    "--rustc",
                    str(fake_rustc),
                ],
                cwd=ROOT,
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(bad.returncode, 0)

    def test_host_rlib_env_unset_home_and_fail_closed_override(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            bin_dir = Path(td) / "bin"
            bin_dir.mkdir()
            for tool in ("sh", "dirname", "python3"):
                resolved = shutil.which(tool)
                if resolved:
                    os.symlink(resolved, bin_dir / tool)
            # Unset HOME under set -eu reports missing rustc instead of unbound HOME.
            proc = subprocess.run(
                ["sh", "-eu", "-c", ". ./tools/host_rlib_env.sh"],
                cwd=ROOT,
                env={"PATH": str(bin_dir)},
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("rustc not found", proc.stderr)
            self.assertNotIn("unbound", proc.stderr)
            self.assertNotIn("not set", proc.stderr)

            # Stale/empty NV_RS_HOST_RLIB_DIR fails closed via --verify-only.
            fake_rustc = Path(td) / "rustc"
            fake_rustc.write_text("#!/bin/sh\necho 'rustc fake'\n", encoding="utf-8")
            fake_rustc.chmod(0o755)
            proc = subprocess.run(
                ["sh", "-eu", "-c", ". ./tools/host_rlib_env.sh"],
                cwd=ROOT,
                env={
                    "PATH": str(bin_dir),
                    "RUSTC": str(fake_rustc),
                    "NV_RS_HOST_RLIB_DIR": td,
                },
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("missing, stale, or mismatched", proc.stderr)

    def test_clippy_driver_rejects_mismatched_version(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            scratch = Path(td)
            fake_rustc = scratch / "rustc"
            fake_rustc.write_text(
                "#!/bin/sh\n"
                'if [ "$1" = "--print" ]; then echo /fake/sysroot; exit 0; fi\n'
                'echo "rustc 1.100.0"\n',
                encoding="utf-8",
            )
            fake_rustc.chmod(0o755)
            bad_clippy = scratch / "clippy-driver"
            bad_clippy.write_text(
                '#!/bin/sh\necho "rustc 1.99.0"\n', encoding="utf-8"
            )
            bad_clippy.chmod(0o755)

            # Pre-seed valid artifact dir matching fake_rustc? We only need the function.
            helper_body = (ROOT / "tools/host_rlib_env.sh").read_text(encoding="utf-8")
            fn_start = helper_body.index("nv_rs_resolve_clippy_driver()")
            script = scratch / "check_clippy.sh"
            script.write_text(
                "set -eu\n"
                + helper_body[fn_start:]
                + "\nnv_rs_resolve_clippy_driver\n",
                encoding="utf-8",
            )
            proc = subprocess.run(
                ["sh", str(script)],
                env={
                    "PATH": "/usr/bin:/bin",
                    "RUSTC": str(fake_rustc),
                    "CLIPPY_DRIVER": str(bad_clippy),
                },
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("does not match", proc.stderr)

    def test_acquire_lock_recovers_after_concurrent_dir_removal(self) -> None:
        with tempfile.TemporaryDirectory() as td:
            cache_dir = Path(td) / "cache"
            lock_path = cache_dir / ".build.lock"
            first_fd = mod.acquire_lock(lock_path)
            acquired = threading.Event()
            holder: list[int] = []
            errors: list[BaseException] = []

            def waiter() -> None:
                try:
                    fd = mod.acquire_lock(lock_path)
                    holder.append(fd)
                    acquired.set()
                except BaseException as exc:  # pragma: no cover
                    errors.append(exc)

            thread = threading.Thread(target=waiter)
            thread.start()
            # Give the waiter time to block on flock, then remove the directory
            # before releasing first_fd.
            acquired.wait(0.05)
            shutil.rmtree(cache_dir)
            os.close(first_fd)
            thread.join(timeout=5)
            self.assertFalse(thread.is_alive())
            self.assertEqual(errors, [])
            self.assertEqual(len(holder), 1)
            try:
                self.assertEqual(
                    os.fstat(holder[0]).st_ino, os.stat(lock_path).st_ino
                )
            finally:
                os.close(holder[0])

    def test_shell_syntax_of_updated_scripts(self) -> None:
        posix_scripts = [
            "tools/host_rlib_env.sh",
            "tools/test_clock_store.sh",
            "tools/test_device_software.sh",
            "tools/test_dma_bridge.sh",
            "tools/test_gpu_registry.sh",
            "tools/test_native_compute.sh",
            "tools/test_pci_bridge.sh",
            "tools/test_pf_software.sh",
            "tools/test_registry_bridge.sh",
            "tools/test_rom_capture_bridge.sh",
            "tools/test_rom_fw_bridge.sh",
            "tools/test_software_manager.sh",
            "tools/test_system_memory_bridge.sh",
            "tools/test_thread_state_bridge.sh",
            "tools/test_timeout_runtime.sh",
            "tools/test_timer_init_bridge.sh",
            "tools/test_wpr_shadow_owner.sh",
        ]
        for rel in posix_scripts:
            proc = subprocess.run(
                ["sh", "-n", str(ROOT / rel)], capture_output=True, text=True
            )
            self.assertEqual(proc.returncode, 0, f"{rel}: {proc.stderr}")
        for rel in (
            "tools/test_gpu_firmware_owner.sh",
            "tools/test_lsf_image_owner.sh",
        ):
            proc = subprocess.run(
                ["bash", "-n", str(ROOT / rel)], capture_output=True, text=True
            )
            self.assertEqual(proc.returncode, 0, f"{rel}: {proc.stderr}")


if __name__ == "__main__":
    unittest.main()
