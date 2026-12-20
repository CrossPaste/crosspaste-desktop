#!/usr/bin/env python3
"""Verify that apps/linux (crosspaste-linux) only directly depends on crosspaste-ui-core
among CrossPaste workspace crates.

Per docs/rewrite/ui-architecture.md:
  "Check the Linux shell's declared dependencies with Cargo metadata in CI. Its only
   direct CrossPaste crate dependency is `crosspaste-ui-core`, whose public API exposes
   presentation types."
"""

import json
import subprocess
import sys


def main() -> int:
    raw = subprocess.check_output(
        ["cargo", "metadata", "--no-deps", "--format-version", "1"],
        text=True,
    )
    metadata = json.loads(raw)

    linux_pkg = next(
        (pkg for pkg in metadata["packages"] if pkg["name"] == "crosspaste-linux"),
        None,
    )
    if linux_pkg is None:
        print("ERROR: package 'crosspaste-linux' not found in cargo metadata", file=sys.stderr)
        return 1

    crosspaste_deps = sorted(
        {
            dep["name"]
            for dep in linux_pkg["dependencies"]
            if dep["name"].startswith("crosspaste-")
        }
    )

    expected = ["crosspaste-ui-core"]
    if crosspaste_deps != expected:
        print(
            f"ERROR: crosspaste-linux direct CrossPaste dependencies must be {expected}, "
            f"found {crosspaste_deps}",
            file=sys.stderr,
        )
        return 1

    print(f"OK: crosspaste-linux direct CrossPaste dependencies = {crosspaste_deps}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
