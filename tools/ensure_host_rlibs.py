#!/usr/bin/env python3
"""Build or reuse shared host rlibs (nv_rs_abi, nv_rs_core) for host fixtures."""

from __future__ import annotations

import argparse
from collections.abc import Iterator
import fcntl
import hashlib
import json
import os
from pathlib import Path
import shutil
import stat
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parent.parent
RECEIPT_VERSION = 4
COMMON_FLAGS = (
    "--edition=2024",
    "-D",
    "warnings",
    "-C",
    "opt-level=1",
    "-C",
    "debug-assertions=yes",
    "-C",
    "overflow-checks=yes",
)
SOURCE_TREES = (Path("src/common/abi/src"), Path("src/nvidia/src"))
ABI_SRC = Path("src/common/abi/src/lib.rs")
CORE_SRC = Path("src/nvidia/src/lib.rs")
OUTPUT_NAMES = ("libnv_rs_abi.rlib", "libnv_rs_core.rlib")


def resolve_rustc(requested: str | None) -> Path:
    candidates: list[str] = []
    if requested:
        candidates.append(requested)
    else:
        env_rustc = os.environ.get("RUSTC")
        if env_rustc:
            candidates.append(env_rustc)
        else:
            found = shutil.which("rustc")
            if found:
                candidates.append(found)
            cargo_home = os.environ.get("CARGO_HOME")
            if cargo_home:
                candidates.append(str(Path(cargo_home) / "bin/rustc"))
            try:
                home = Path.home()
            except RuntimeError:
                home = None
            if home is not None:
                candidates.append(str(home / ".cargo/bin/rustc"))

    for cand in candidates:
        resolved = shutil.which(cand)
        if resolved:
            path = Path(resolved)
            if path.is_file() and os.access(path, os.X_OK):
                return path.absolute()
        path = Path(cand)
        if path.is_file() and os.access(path, os.X_OK):
            return path.absolute()

    raise SystemExit(
        "error: rustc not found (set RUSTC or CARGO_HOME, or add rustc to PATH)"
    )


def _file_snapshot(path: Path) -> tuple[str, int, int, int, int, int]:
    """Read and stat a regular file atomically via a single open file descriptor."""
    fd = os.open(str(path), os.O_RDONLY | os.O_NONBLOCK)
    try:
        st = os.fstat(fd)
        if not stat.S_ISREG(st.st_mode):
            raise OSError(f"non-regular file: {path}")
        digest = hashlib.sha256()
        with os.fdopen(fd, "rb") as handle:
            fd = -1
            while True:
                chunk = handle.read(1 << 16)
                if not chunk:
                    break
                digest.update(chunk)
        return (
            digest.hexdigest(),
            st.st_dev,
            st.st_ino,
            st.st_mtime_ns,
            st.st_ctime_ns,
            st.st_size,
        )
    finally:
        if fd >= 0:
            os.close(fd)


def sha256_file(path: Path) -> str:
    return _file_snapshot(path)[0]


def parse_dep_info(dep_file: Path) -> tuple[set[Path], dict[str, str | None]]:
    """Parse Makefile-style rustc .d dep-info into (file_deps, env_deps)."""
    raw = dep_file.read_text(encoding="utf-8")
    # Join backslash-escaped line continuations.
    text = raw.replace("\\\r\n", " ").replace("\\\n", " ")
    deps: set[Path] = set()
    env_deps: dict[str, str | None] = {}
    for line in text.splitlines():
        stripped_left = line.lstrip(" \t")
        if stripped_left.startswith("#"):
            if stripped_left.startswith("# env-dep:"):
                spec = stripped_left[len("# env-dep:") :]
                if "=" in spec:
                    key, val = spec.split("=", 1)
                    env_deps[key] = val
                elif spec:
                    env_deps[spec] = None
            continue
        # Find the unescaped colon separating target from prerequisites:
        # must be followed by whitespace or end-of-line so ':' inside paths
        # (e.g. /tmp/job:1/foo.rlib: ...) is not misread as the separator.
        colon = -1
        escaped = False
        for idx, ch in enumerate(line):
            if escaped:
                escaped = False
                continue
            if ch == "\\":
                escaped = True
                continue
            if ch == ":" and (idx + 1 == len(line) or line[idx + 1] in (" ", "\t")):
                colon = idx
                break
        if colon < 0:
            continue
        rhs = line[colon + 1 :].lstrip(" \t")
        if not rhs:
            continue
        tokens: list[str] = []
        buf: list[str] = []
        i = 0
        while i < len(rhs):
            ch = rhs[i]
            # rustc dep-info only escapes spaces as "\ "; literal "$$", "\#",
            # and backslashes not preceding a space are emitted verbatim.
            if ch == "\\" and i + 1 < len(rhs) and rhs[i + 1] == " ":
                buf.append(" ")
                i += 2
                continue
            if ch in (" ", "\t"):
                if buf:
                    tokens.append("".join(buf))
                    buf = []
                i += 1
                continue
            buf.append(ch)
            i += 1
        if buf:
            tokens.append("".join(buf))
        for tok in tokens:
            path = Path(tok)
            if not path.is_absolute():
                path = ROOT / path
            deps.add(path)
    return deps, env_deps


def input_key(path: Path) -> str:
    for base in (ROOT, ROOT.resolve()):
        try:
            return path.relative_to(base).as_posix()
        except ValueError:
            continue
    return str(path)


def output_info(path: Path) -> dict[str, int | str]:
    digest, _, _, mtime_ns, _, size = _file_snapshot(path)
    return {
        "size": size,
        "mtime_ns": mtime_ns,
        "sha256": digest,
    }


def acquire_lock(lock_path: Path) -> int:
    while True:
        lock_path.parent.mkdir(parents=True, exist_ok=True)
        fd = os.open(str(lock_path), os.O_CREAT | os.O_RDWR, 0o644)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX)
        except BaseException:
            os.close(fd)
            raise
        try:
            fd_st = os.fstat(fd)
            path_st = os.stat(lock_path)
        except FileNotFoundError:
            os.close(fd)
            continue
        except BaseException:
            os.close(fd)
            raise
        if fd_st.st_ino == path_st.st_ino and fd_st.st_dev == path_st.st_dev:
            return fd
        os.close(fd)


def _iter_tree_files(tree: Path, *, rs_only: bool) -> Iterator[Path]:
    """Yield regular files under tree, following directory symlinks with ancestor cycle checks."""
    if not tree.is_dir():
        raise OSError(f"missing source tree: {tree}")
    resolved_tree = tree.resolve()
    seed_ancestors: set[tuple[int, int]] = set()
    for anc in (resolved_tree, *resolved_tree.parents):
        anc_st = anc.stat()
        seed_ancestors.add((anc_st.st_dev, anc_st.st_ino))
    stack: list[tuple[Path, frozenset[tuple[int, int]]]] = [
        (tree, frozenset(seed_ancestors))
    ]
    while stack:
        cur_dir, ancestors = stack.pop()
        with os.scandir(cur_dir) as entries:
            ordered = sorted(entries, key=lambda item: item.name)
        for entry in ordered:
            entry_path = Path(entry.path)
            if entry.name.endswith(".rs"):
                if not entry.is_file(follow_symlinks=True):
                    raise OSError(f"non-file .rs entry: {entry_path}")
                yield entry_path
                continue
            if entry.is_dir(follow_symlinks=True):
                st = entry.stat(follow_symlinks=True)
                dir_id = (st.st_dev, st.st_ino)
                if dir_id in ancestors:
                    raise OSError(f"symlink cycle at {entry_path}")
                stack.append((entry_path, ancestors | {dir_id}))
            elif not rs_only and entry.is_file(follow_symlinks=True):
                yield entry_path


def collect_rs_manifest(
    file_hashes: dict[Path, str] | None = None,
) -> dict[str, str]:
    """Return sorted {relative_posix_path: sha256} for all *.rs files in SOURCE_TREES."""
    manifest: dict[str, str] = {}
    for rel_tree in SOURCE_TREES:
        for path in _iter_tree_files(ROOT / rel_tree, rs_only=True):
            resolved = path.resolve()
            if file_hashes is not None and resolved in file_hashes:
                digest = file_hashes[resolved]
            else:
                digest = sha256_file(resolved)
                if file_hashes is not None:
                    file_hashes[resolved] = digest
            manifest[path.relative_to(ROOT).as_posix()] = digest
    return dict(sorted(manifest.items()))


def snapshot_source_trees() -> tuple[
    dict[Path, tuple[str, int, int, int, int, int]],
    dict[Path, tuple[str, int, int, int, int, int]],
    dict[str, tuple[str, int, int, int, int, int]],
]:
    """Snapshot all files and the *.rs manifest under SOURCE_TREES in one pass."""
    by_logical: dict[Path, tuple[str, int, int, int, int, int]] = {}
    by_resolved: dict[Path, tuple[str, int, int, int, int, int]] = {}
    rs_snap: dict[str, tuple[str, int, int, int, int, int]] = {}
    for rel_tree in SOURCE_TREES:
        for path in _iter_tree_files(ROOT / rel_tree, rs_only=False):
            is_rs = path.name.endswith(".rs")
            try:
                resolved = path.resolve(strict=True)
                snap = by_resolved.get(resolved)
                if snap is None:
                    snap = _file_snapshot(resolved)
                    by_resolved[resolved] = snap
            except OSError:
                if is_rs:
                    raise
                continue
            by_logical[path] = snap
            if is_rs:
                rs_snap[path.relative_to(ROOT).as_posix()] = snap
    return by_logical, by_resolved, dict(sorted(rs_snap.items()))


def verify_receipt_dir(
    artifact_dir: Path,
    rustc_version: str,
    flags: list[str],
    file_hashes: dict[Path, str] | None = None,
    rs_manifest: dict[str, str] | None = None,
) -> bool:
    receipt_path = artifact_dir / "receipt.json"
    if not receipt_path.is_file():
        return False
    try:
        receipt = json.loads(receipt_path.read_text(encoding="utf-8"))
    except (OSError, UnicodeDecodeError, json.JSONDecodeError):
        return False
    if not isinstance(receipt, dict):
        return False
    if receipt.get("version") != RECEIPT_VERSION:
        return False
    if receipt.get("rustc_version") != rustc_version:
        return False
    if receipt.get("flags") != flags:
        return False
    env_deps = receipt.get("env_deps")
    if not isinstance(env_deps, dict):
        return False
    for key, expected_val in env_deps.items():
        if not isinstance(key, str) or (
            expected_val is not None and not isinstance(expected_val, str)
        ):
            return False
        if os.environ.get(key) != expected_val:
            return False
    receipt_manifest = receipt.get("rs_manifest")
    if not isinstance(receipt_manifest, dict) or not receipt_manifest:
        return False
    if ABI_SRC.as_posix() not in receipt_manifest or CORE_SRC.as_posix() not in receipt_manifest:
        return False
    if any(
        not isinstance(k, str) or not isinstance(v, str)
        for k, v in receipt_manifest.items()
    ):
        return False
    if file_hashes is None:
        file_hashes = {}
    if rs_manifest is None:
        try:
            rs_manifest = collect_rs_manifest(file_hashes)
        except OSError:
            return False
    if receipt_manifest != rs_manifest:
        return False
    inputs = receipt.get("inputs")
    if not isinstance(inputs, dict) or not inputs:
        return False
    if ABI_SRC.as_posix() not in inputs or CORE_SRC.as_posix() not in inputs:
        return False
    for key, expected_hash in inputs.items():
        if not isinstance(key, str) or not isinstance(expected_hash, str):
            return False
        path = Path(key)
        if not path.is_absolute():
            path = ROOT / path
        try:
            if not path.is_file():
                return False
            resolved = path.resolve(strict=True)
            if resolved in file_hashes:
                actual_hash = file_hashes[resolved]
            else:
                actual_hash = sha256_file(resolved)
                file_hashes[resolved] = actual_hash
        except OSError:
            return False
        if actual_hash != expected_hash:
            return False
    outputs = receipt.get("outputs")
    if not isinstance(outputs, dict):
        return False
    for name in OUTPUT_NAMES:
        expected = outputs.get(name)
        target = artifact_dir / name
        if not isinstance(expected, dict) or not target.is_file():
            return False
        try:
            if output_info(target) != expected:
                return False
        except OSError:
            return False
    return True


def find_fresh_artifact_dir(
    cache_root: Path, rustc_version: str, flags: list[str]
) -> Path | None:
    file_hashes: dict[Path, str] = {}
    try:
        rs_manifest = collect_rs_manifest(file_hashes)
    except OSError:
        return None
    latest_path = cache_root / "latest.json"
    if latest_path.is_file():
        try:
            latest = json.loads(latest_path.read_text(encoding="utf-8"))
        except (OSError, UnicodeDecodeError, json.JSONDecodeError):
            latest = None
        if isinstance(latest, dict) and isinstance(latest.get("dir"), str):
            candidate = cache_root / latest["dir"]
            if candidate.is_dir() and verify_receipt_dir(
                candidate, rustc_version, flags, file_hashes, rs_manifest
            ):
                return candidate
    # Also scan existing immutable generation dirs (e.g. when two toolchains
    # coexist in the same cache root without overwriting each other).
    for entry in sorted(cache_root.glob(f"v{RECEIPT_VERSION}-*"), reverse=True):
        if entry.is_dir() and verify_receipt_dir(
            entry, rustc_version, flags, file_hashes, rs_manifest
        ):
            publish_latest_pointer(cache_root, entry.name)
            return entry
    return None


def publish_latest_pointer(cache_root: Path, dir_name: str) -> None:
    fd, tmp_name = tempfile.mkstemp(dir=cache_root, prefix=".latest.")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as handle:
            handle.write(json.dumps({"dir": dir_name}) + "\n")
        os.replace(tmp_name, cache_root / "latest.json")
    except BaseException:
        try:
            os.unlink(tmp_name)
        except OSError:
            pass
        raise


def build_rlibs(cache_root: Path, rustc: Path, rustc_version: str) -> Path:
    flags = list(COMMON_FLAGS)
    for attempt in range(2):
        pre_logical: dict[Path, tuple[str, int, int, int, int, int]] = {}
        pre_hashes: dict[Path, tuple[str, int, int, int, int, int]] = {}
        pre_rs_snap: dict[str, tuple[str, int, int, int, int, int]] | None = None
        try:
            pre_logical, pre_hashes, pre_rs_snap = snapshot_source_trees()
        except OSError:
            pass
        build_start_ns = time.time_ns()
        tmp_dir = Path(tempfile.mkdtemp(dir=cache_root, prefix=".build."))
        keep_dir = False
        try:
            abi_rlib = tmp_dir / "libnv_rs_abi.rlib"
            core_rlib = tmp_dir / "libnv_rs_core.rlib"
            abi_dep = tmp_dir / "libnv_rs_abi.d"
            core_dep = tmp_dir / "libnv_rs_core.d"

            subprocess.run(
                [
                    str(rustc),
                    *flags,
                    "--crate-name",
                    "nv_rs_abi",
                    "--crate-type=rlib",
                    f"--emit=dep-info={abi_dep},link",
                    str(ROOT / ABI_SRC),
                    "-o",
                    str(abi_rlib),
                ],
                cwd=ROOT,
                stdout=sys.stderr,
                check=True,
            )
            subprocess.run(
                [
                    str(rustc),
                    *flags,
                    "--crate-name",
                    "nv_rs_core",
                    "--crate-type=rlib",
                    f"--emit=dep-info={core_dep},link",
                    str(ROOT / CORE_SRC),
                    "--extern",
                    f"nv_rs_abi={abi_rlib}",
                    "-o",
                    str(core_rlib),
                ],
                cwd=ROOT,
                stdout=sys.stderr,
                check=True,
            )

            abi_deps, abi_env = parse_dep_info(abi_dep)
            core_deps, core_env = parse_dep_info(core_dep)
            deps = abi_deps | core_deps
            env_deps = {**abi_env, **core_env}
            for key, val in env_deps.items():
                if os.environ.get(key) != val:
                    raise SystemExit(
                        f"error: env-dep {key} changed during host rlib build"
                    )

            try:
                post_logical, post_hashes, post_rs_snap = snapshot_source_trees()
            except OSError as exc:
                if pre_rs_snap is not None and attempt == 0:
                    continue
                raise SystemExit(
                    f"error: cannot snapshot source manifest for host rlib cache: {exc}"
                ) from exc

            inputs: dict[str, str] = {}
            mutated = pre_rs_snap is None or post_rs_snap != pre_rs_snap
            if not mutated:
                for dep in sorted(deps):
                    try:
                        dep_resolved = dep.resolve(strict=True)
                    except OSError:
                        mutated = True
                        break
                    if dep in post_logical:
                        post_snap = post_logical[dep]
                        pre_snap = pre_logical.get(dep)
                        if pre_snap is None or post_snap != pre_snap:
                            mutated = True
                            break
                    else:
                        post_snap = post_hashes.get(dep_resolved)
                        if post_snap is None:
                            try:
                                post_snap = _file_snapshot(dep_resolved)
                            except OSError:
                                mutated = True
                                break
                        pre_snap = pre_hashes.get(dep_resolved)
                        if pre_snap is not None:
                            if post_snap != pre_snap:
                                mutated = True
                                break
                        elif max(post_snap[3], post_snap[4]) >= build_start_ns - 50_000_000:
                            mutated = True
                            break
                    inputs[input_key(dep)] = post_snap[0]

            if mutated:
                if attempt == 0:
                    continue
                raise SystemExit(
                    "error: source inputs changed during host rlib build; refusing to cache"
                )

            rs_manifest = {
                rel_path: snap[0] for rel_path, snap in sorted(post_rs_snap.items())
            }
            if ABI_SRC.as_posix() not in inputs or CORE_SRC.as_posix() not in inputs:
                raise SystemExit(
                    "error: rustc dep-info missing expected crate root sources"
                )
            if (
                ABI_SRC.as_posix() not in rs_manifest
                or CORE_SRC.as_posix() not in rs_manifest
            ):
                raise SystemExit(
                    "error: source manifest missing expected crate root sources"
                )

            abi_dep.unlink()
            core_dep.unlink()

            outputs = {
                "libnv_rs_abi.rlib": output_info(abi_rlib),
                "libnv_rs_core.rlib": output_info(core_rlib),
            }
            receipt = {
                "version": RECEIPT_VERSION,
                "rustc_version": rustc_version,
                "flags": flags,
                "env_deps": env_deps,
                "outputs": outputs,
                "inputs": inputs,
                "rs_manifest": rs_manifest,
            }
            (tmp_dir / "receipt.json").write_text(
                json.dumps(receipt, sort_keys=True, indent=2) + "\n",
                encoding="utf-8",
            )

            key_material = json.dumps(
                {
                    "version": RECEIPT_VERSION,
                    "rustc_version": rustc_version,
                    "flags": flags,
                    "env_deps": env_deps,
                    "inputs": inputs,
                    "rs_manifest": rs_manifest,
                },
                sort_keys=True,
            ).encode("utf-8")
            dir_name = f"v{RECEIPT_VERSION}-{hashlib.sha256(key_material).hexdigest()[:16]}"
            final_dir = cache_root / dir_name
            if final_dir.exists() or final_dir.is_symlink():
                if (
                    not final_dir.is_symlink()
                    and final_dir.is_dir()
                    and verify_receipt_dir(
                        final_dir, rustc_version, flags, rs_manifest=rs_manifest
                    )
                ):
                    publish_latest_pointer(cache_root, dir_name)
                    return final_dir
                if final_dir.is_symlink() or not final_dir.is_dir():
                    final_dir.unlink()
                else:
                    # Stale/corrupted collision dir: move aside before publishing immutable dir.
                    stale_dir = Path(
                        tempfile.mkdtemp(dir=cache_root, prefix=".stale.")
                    )
                    os.rmdir(stale_dir)
                    os.replace(final_dir, stale_dir)
                    shutil.rmtree(stale_dir, ignore_errors=True)

            os.replace(tmp_dir, final_dir)
            keep_dir = True
            publish_latest_pointer(cache_root, dir_name)
            return final_dir
        finally:
            if not keep_dir:
                shutil.rmtree(tmp_dir, ignore_errors=True)

    raise SystemExit("error: failed to build host rlibs")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--out-dir",
        type=Path,
        default=ROOT / "target/host-rlib",
        help="Cache root (or immutable artifact dir with --verify-only)",
    )
    parser.add_argument("--rustc", help="Explicit rustc executable path")
    parser.add_argument(
        "--verify-only",
        action="store_true",
        help="Verify that --out-dir contains a fresh, matching receipt without building",
    )
    args = parser.parse_args(argv)

    rustc = resolve_rustc(args.rustc)
    rustc_version = subprocess.check_output(
        [str(rustc), "-vV"], cwd=ROOT, text=True
    ).strip()
    flags = list(COMMON_FLAGS)
    out_dir = args.out_dir.resolve()

    if args.verify_only:
        if verify_receipt_dir(out_dir, rustc_version, flags):
            print(str(out_dir))
            return 0
        raise SystemExit(
            f"error: host rlib directory {out_dir} is missing, stale, or mismatched for {rustc}"
        )

    out_dir.mkdir(parents=True, exist_ok=True)
    lock_fd = acquire_lock(out_dir / ".build.lock")
    try:
        artifact_dir = find_fresh_artifact_dir(out_dir, rustc_version, flags)
        if artifact_dir is None:
            artifact_dir = build_rlibs(out_dir, rustc, rustc_version)
    finally:
        os.close(lock_fd)

    print(str(artifact_dir))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
