#!/usr/bin/env python3
"""Run default workspace qualification in a revision- and checkout-specific Cargo cache.

This is offline source/test evidence, not a driver build or physical attestation.
The caller must keep the checkout stable and the cache root under their control.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys


def require(ok, message):
    if not ok:
        raise ValueError(message)


def git(repo, *args):
    return subprocess.check_output(["git", "-C", str(repo), *args],
                                   text=True, timeout=15).strip()


def source(repo):
    require(git(repo, "rev-parse", "--show-toplevel") == str(repo),
            "repository root required")
    require(not git(repo, "status", "--porcelain", "--untracked-files=normal"),
            "qualification requires clean checkout")
    return git(repo, "rev-parse", "HEAD"), git(repo, "rev-parse", "HEAD^{tree}")


def prepare(repo, cache_root, commit, env=None):
    repo = repo.resolve(strict=True)
    cache_root = cache_root.resolve()
    require(not cache_root.is_relative_to(repo), "cache root must be outside checkout")
    head, tree = source(repo)
    require(head == commit, "candidate revision mismatch")
    env = dict(os.environ if env is None else env)
    # Qualification should not depend on a shared compiler wrapper's cache.
    # Preserve normal Cargo caching inside the exact target namespace.
    env["RUSTC_WRAPPER"] = ""
    env["RUSTC_WORKSPACE_WRAPPER"] = ""
    versions = {tool: subprocess.check_output([tool, "-Vv"], cwd=repo, env=env,
                 text=True, timeout=15).strip() for tool in ("cargo", "rustc")}
    identity = {"schema": 1, "checkout": str(repo), "commit": head, "tree": tree,
                "toolchain": versions}
    key = hashlib.sha256(json.dumps(identity, sort_keys=True,
                    separators=(",", ":")).encode()).hexdigest()
    target = cache_root / key
    require(target.resolve() == target, "qualification target must not be a symlink")
    target.mkdir(parents=True, exist_ok=True)
    env["CARGO_TARGET_DIR"] = str(target)
    # Modern Cargo supports a separate build directory. Keep it isolated too;
    # older Cargo versions retain the default target-local build output.
    env["CARGO_BUILD_BUILD_DIR"] = str(target / "build")
    require((target / "build").resolve() == target / "build",
            "qualification build directory must not be a symlink")
    return repo, env, identity, target


def run(repo, cache_root, commit):
    repo, env, identity, target = prepare(repo, cache_root, commit)
    print(json.dumps({**identity, "target": str(target),
                      "scope": "default workspace tests only",
                      "compiler_wrappers_disabled_for_run": True},
                     sort_keys=True), file=sys.stderr, flush=True)
    result = subprocess.run(["cargo", "test", "--workspace", "--locked"],
                            cwd=repo, env=env)
    require(source(repo) == (identity["commit"], identity["tree"]),
            "checkout changed during qualification")
    return result.returncode


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--repo", type=Path, required=True)
    parser.add_argument("--cache-root", type=Path, required=True)
    parser.add_argument("--candidate-commit", required=True)
    a = parser.parse_args()
    try:
        return run(a.repo, a.cache_root, a.candidate_commit)
    except (OSError, ValueError, subprocess.SubprocessError) as exc:
        parser.error(str(exc))


if __name__ == "__main__":
    raise SystemExit(main())
