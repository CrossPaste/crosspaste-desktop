#!/usr/bin/env python3
"""Generate and verify Linux release update metadata (`metadata.properties`, `desktop.json`)
and SHA-256 `checksum.txt` for CrossPaste Linux release bundles.

The emitted metadata matches the exact parser contract in:
  - `crates/crosspaste-ui-core/src/update_check.rs` (`parse_metadata_properties`,
    `parse_desktop_version_json`)
  - `apps/linux/src/stores/update_check_store.rs`
"""

from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from pathlib import Path

SEMVER_RE = re.compile(r"^[0-9]+\.[0-9]+\.[0-9]+([-.][0-9A-Za-z.]+)?$")


def validate_version(version: str) -> str:
    value = version.strip()
    if not SEMVER_RE.match(value):
        raise ValueError(f"Invalid release version '{version}' (expected SemVer e.g. 3.0.0)")
    return value


def validate_revision(revision: str | int) -> int:
    raw = str(revision).strip()
    if not raw.isdigit():
        raise ValueError(f"Invalid release revision '{revision}' (expected integer 0..65535)")
    rev = int(raw)
    if rev < 0 or rev > 65535:
        raise ValueError(f"Revision out of range 0..65535: {rev}")
    return rev


def read_workspace_version(cargo_toml: Path) -> str:
    text = cargo_toml.read_text(encoding="utf-8")
    in_ws_pkg = False
    for line in text.splitlines():
        stripped = line.strip()
        if stripped.startswith("["):
            in_ws_pkg = stripped == "[workspace.package]"
            continue
        if in_ws_pkg and stripped.startswith("version"):
            match = re.search(r'"([^"]+)"', stripped)
            if match:
                return match.group(1)
    raise ValueError(f"Could not find [workspace.package] version in {cargo_toml}")


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def format_metadata_properties(version: str, revision: int) -> str:
    return f"app.version = {version}\napp.revision = {revision}\n"


def format_desktop_json(version: str, revision: int) -> str:
    payload = {"version": version, "revision": str(revision)}
    return json.dumps(payload, indent=2) + "\n"


def parse_metadata_properties(text: str) -> tuple[str, str]:
    version: str | None = None
    revision: str | None = None
    for line in text.splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        if "=" not in stripped:
            continue
        key, val = stripped.split("=", 1)
        key = key.strip()
        val = val.strip()
        if key == "app.version":
            version = val
        elif key == "app.revision":
            revision = val
    if not version or not revision:
        raise ValueError("metadata.properties missing app.version or app.revision")
    return version, revision


def collect_artifacts(artifacts_dir: Path | None, explicit: list[Path], exclude_names: set[str]) -> list[Path]:
    found: dict[str, Path] = {}
    if artifacts_dir is not None:
        if not artifacts_dir.is_dir():
            raise ValueError(f"Artifacts directory does not exist: {artifacts_dir}")
        for entry in sorted(artifacts_dir.iterdir()):
            if entry.is_file() and entry.name not in exclude_names:
                found[entry.name] = entry
    for item in explicit:
        if not item.is_file():
            raise ValueError(f"Artifact file does not exist: {item}")
        if item.name not in exclude_names:
            found[item.name] = item
    return [found[name] for name in sorted(found.keys())]


def cmd_generate(args: argparse.Namespace) -> int:
    version = validate_version(args.version)
    revision = validate_revision(args.revision)

    if args.cargo_toml is not None:
        ws_version = read_workspace_version(args.cargo_toml)
        if ws_version != version:
            raise ValueError(
                f"Requested version '{version}' does not match {args.cargo_toml} workspace version '{ws_version}'"
            )

    if args.metadata_out is not None:
        args.metadata_out.parent.mkdir(parents=True, exist_ok=True)
        args.metadata_out.write_text(
            format_metadata_properties(version, revision), encoding="utf-8"
        )

    if args.desktop_json_out is not None:
        args.desktop_json_out.parent.mkdir(parents=True, exist_ok=True)
        args.desktop_json_out.write_text(
            format_desktop_json(version, revision), encoding="utf-8"
        )

    if args.checksum_out is not None:
        exclude = {args.checksum_out.name}
        artifacts = collect_artifacts(args.artifacts_dir, args.artifact, exclude)
        if not artifacts:
            raise ValueError("No release artifacts found to hash for checksum.txt")
        lines = [f"{sha256_file(path)}  {path.name}" for path in artifacts]
        args.checksum_out.parent.mkdir(parents=True, exist_ok=True)
        args.checksum_out.write_text("\n".join(lines) + "\n", encoding="utf-8")

    return 0


def cmd_verify(args: argparse.Namespace) -> int:
    expected_version = validate_version(args.expected_version) if args.expected_version else None
    expected_revision = (
        validate_revision(args.expected_revision) if args.expected_revision is not None else None
    )

    meta_ver: str | None = None
    meta_rev: str | None = None

    if args.metadata is not None:
        meta_ver, meta_rev = parse_metadata_properties(
            args.metadata.read_text(encoding="utf-8")
        )
        validate_version(meta_ver)
        validate_revision(meta_rev)
        if expected_version is not None and meta_ver != expected_version:
            raise ValueError(
                f"{args.metadata}: version '{meta_ver}' != expected '{expected_version}'"
            )
        if expected_revision is not None and int(meta_rev) != expected_revision:
            raise ValueError(
                f"{args.metadata}: revision '{meta_rev}' != expected '{expected_revision}'"
            )

    if args.desktop_json is not None:
        doc = json.loads(args.desktop_json.read_text(encoding="utf-8"))
        json_ver = validate_version(str(doc.get("version", "")))
        json_rev = str(validate_revision(doc.get("revision", "")))
        if expected_version is not None and json_ver != expected_version:
            raise ValueError(
                f"{args.desktop_json}: version '{json_ver}' != expected '{expected_version}'"
            )
        if expected_revision is not None and int(json_rev) != expected_revision:
            raise ValueError(
                f"{args.desktop_json}: revision '{json_rev}' != expected '{expected_revision}'"
            )
        if meta_ver is not None and (json_ver != meta_ver or json_rev != meta_rev):
            raise ValueError(
                f"Mismatch between metadata.properties ({meta_ver}.{meta_rev}) and desktop.json ({json_ver}.{json_rev})"
            )

    if args.checksum is not None:
        if args.artifacts_dir is None:
            raise ValueError("--artifacts-dir is required when verifying --checksum")
        lines = [
            line.strip()
            for line in args.checksum.read_text(encoding="utf-8").splitlines()
            if line.strip()
        ]
        if not lines:
            raise ValueError(f"{args.checksum} is empty")
        for line in lines:
            parts = line.split(None, 1)
            if len(parts) != 2:
                raise ValueError(f"Malformed checksum line: {line}")
            expected_hash, name = parts[0].lower(), parts[1].lstrip("*")
            target = args.artifacts_dir / name
            if not target.is_file():
                raise ValueError(f"Checksum references missing artifact: {target}")
            actual_hash = sha256_file(target)
            if actual_hash != expected_hash:
                raise ValueError(
                    f"SHA-256 mismatch for {name}: expected {expected_hash}, got {actual_hash}"
                )

    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Generate and verify CrossPaste Linux release metadata and checksums."
    )
    sub = parser.add_subparsers(dest="command", required=True)

    gen = sub.add_parser("generate")
    gen.add_argument("--version", required=True)
    gen.add_argument("--revision", required=True)
    gen.add_argument("--cargo-toml", type=Path)
    gen.add_argument("--artifacts-dir", type=Path)
    gen.add_argument("--artifact", type=Path, action="append", default=[])
    gen.add_argument("--metadata-out", type=Path)
    gen.add_argument("--desktop-json-out", type=Path)
    gen.add_argument("--checksum-out", type=Path)

    ver = sub.add_parser("verify")
    ver.add_argument("--metadata", type=Path)
    ver.add_argument("--desktop-json", type=Path)
    ver.add_argument("--checksum", type=Path)
    ver.add_argument("--artifacts-dir", type=Path)
    ver.add_argument("--expected-version")
    ver.add_argument("--expected-revision")

    args = parser.parse_args(argv)
    try:
        if args.command == "generate":
            return cmd_generate(args)
        return cmd_verify(args)
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
