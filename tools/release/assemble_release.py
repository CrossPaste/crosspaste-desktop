#!/usr/bin/env python3
"""Assemble, verify, and resolve OSS staging/publish layouts for CrossPaste Desktop releases.

Combines platform release bundles (macOS, Windows, Linux) into a unified, verified
staging tree matching the `oss.crosspaste.com` two-pass publish contract:

  - `<output>/release/`               -> `oss://<bucket>/<release_prefix>/`
      Immutable downloadable installers/archives across all platforms + unified `checksum.txt`.
  - `<output>/site-staging/packages/` -> `oss://<bucket>/<staging_prefix>/packages/`
      Immutable version-named repository payloads (`debian/**/*.deb`, `rpm/**/*.rpm`),
      copied FIRST during publish with `Cache-Control: public, max-age=2592000`.
  - `<output>/site-staging/meta/`     -> `oss://<bucket>/<staging_prefix>/meta/`
      Mutable update metadata (`metadata.properties`, `desktop.json`, `appcast-macos.xml`,
      optional legacy `appcast-{aarch64,amd64}.rss`, `appcast-windows.xml`, APT/DNF index
      & keyring files, and `manifest.json`), copied LAST with `Cache-Control: public, max-age=300`.
  - `<output>/site-staging/staging-complete` -> written LAST after all uploads finish.

Channel isolation:
  - `native-preview` (default): isolates all objects under `native-releases/<ver>`,
    `site-staging-native/<ver>`, and `site-native/` so native 3.0.0 testing can never
    affect the live Kotlin `CrossPaste/crosspaste-desktop` production `site/` prefix.
  - `production`: targets `<ver>`, `site-staging/<ver>`, and `site/` for final cutover.
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import re
import shutil
import stat
import sys
import urllib.parse
import xml.etree.ElementTree as ET
import zipfile
from dataclasses import dataclass
from pathlib import Path

SPARKLE_NS = "http://www.andymatuschak.org/xml-namespaces/sparkle"
SEMVER_RE = re.compile(r"^\d+\.\d+\.\d+(?:[-+][A-Za-z0-9.-]+)?$")
REVISION_RE = re.compile(r"^(?:0|[1-9][0-9]*)$")
FULL_VERSION_RE = re.compile(r"^(\d+\.\d+\.\d+(?:[-+][A-Za-z0-9.-]+)?)\.(0|[1-9][0-9]*)$")
PRODUCTION_RELEASE_TAG_RE = re.compile(r"^\d+\.\d+\.\d+\.(?:0|[1-9][0-9]*)$")
RELEASE_TAG_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$")
CHANGELOG_HEADING_RE = re.compile(r"^#\s+\[([^\]]+)\](?:\s*-\s*(.+))?$")

CHANNELS = ("native-preview", "production")

DOWNLOADABLE_SUFFIXES = (
    ".dmg",
    ".zip",
    ".exe",
    ".msi",
    ".msix",
    ".msixbundle",
    ".tar.gz",
    ".deb",
    ".rpm",
    ".appimage",
)

MACOS_META_FILES = ("appcast-macos.xml", "appcast-aarch64.rss", "appcast-amd64.rss")
WINDOWS_META_FILES = ("appcast-windows.xml", "appcast-windows-portable.xml")
IGNORED_PLATFORM_FILES = (
    "checksum.txt",
    "metadata.properties",
    "desktop.json",
    "NetSparkle_Ed25519.pub",
    "bundled-plugins.json",
)


@dataclass(frozen=True)
class OssPaths:
    channel: str
    bucket: str
    full_version: str
    release_prefix: str
    staging_prefix: str
    live_prefix: str
    download_base_url: str
    cdn_refresh_url: str


@dataclass(frozen=True)
class GitHubReleasePlan:
    oss: OssPaths
    version: str
    revision: int
    tag: str
    title: str
    prerelease: bool
    draft: bool
    require_all_platforms: bool


def validate_version(version: str) -> str:
    value = version.strip()
    if not SEMVER_RE.match(value):
        raise ValueError(f"Invalid SemVer version '{version}' (expected e.g. 3.0.0).")
    return value


def validate_revision(revision: str | int) -> int:
    raw = str(revision).strip()
    if not REVISION_RE.match(raw):
        raise ValueError(
            f"Invalid revision '{revision}' (expected canonical decimal integer 0..65535 without leading zeros)."
        )
    rev = int(raw, 10)
    if rev < 0 or rev > 65535:
        raise ValueError(f"Revision out of range 0..65535: {rev}")
    return rev


def parse_full_version(full_version: str) -> tuple[str, int]:
    match = FULL_VERSION_RE.match(full_version.strip())
    if not match:
        raise ValueError(
            f"Invalid full version '{full_version}' (expected <semver>.<revision> without leading zeros, e.g. 3.0.0.1)."
        )
    version = validate_version(match.group(1))
    revision = validate_revision(match.group(2))
    return version, revision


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


def resolve_oss_paths(
    *,
    channel: str,
    full_version: str,
    bucket: str = "crosspaste-desktop",
    public_origin: str = "https://oss.crosspaste.com",
) -> OssPaths:
    if channel not in CHANNELS:
        raise ValueError(f"Unsupported channel '{channel}' (expected one of {', '.join(CHANNELS)}).")
    parse_full_version(full_version)
    clean_bucket = bucket.strip().strip("/")
    if not clean_bucket or "/" in clean_bucket:
        raise ValueError(f"Invalid OSS bucket name '{bucket}'.")
    origin = public_origin.strip().rstrip("/")
    parsed = urllib.parse.urlparse(origin)
    if parsed.scheme != "https" or not parsed.netloc:
        raise ValueError(f"Invalid public origin '{public_origin}' (must be https://...).")

    if channel == "native-preview":
        release_prefix = f"native-releases/{full_version}"
        staging_prefix = f"site-staging-native/{full_version}"
        live_prefix = "site-native"
    else:
        release_prefix = full_version
        staging_prefix = f"site-staging/{full_version}"
        live_prefix = "site"

    return OssPaths(
        channel=channel,
        bucket=clean_bucket,
        full_version=full_version,
        release_prefix=release_prefix,
        staging_prefix=staging_prefix,
        live_prefix=live_prefix,
        download_base_url=f"{origin}/{release_prefix}",
        cdn_refresh_url=f"{origin}/{live_prefix}/",
    )


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def parse_metadata_properties(text: str) -> tuple[str, str]:
    version: str | None = None
    revision: str | None = None
    for line in text.splitlines():
        stripped = line.strip()
        if not stripped or stripped.startswith("#") or stripped.startswith("!"):
            continue
        sep_idx = -1
        for sep in ("=", ":"):
            idx = stripped.find(sep)
            if idx != -1 and (sep_idx == -1 or idx < sep_idx):
                sep_idx = idx
        if sep_idx == -1:
            continue
        key = stripped[:sep_idx].strip()
        val = stripped[sep_idx + 1 :].strip()
        if key == "app.version":
            version = val
        elif key == "app.revision":
            revision = val
    if not version or not revision:
        raise ValueError("metadata.properties missing app.version or app.revision.")
    return version, revision


def verify_checksum_file(checksum_path: Path, artifacts_dir: Path) -> dict[str, str]:
    if not checksum_path.is_file():
        raise FileNotFoundError(f"Checksum file not found: {checksum_path}")
    verified: dict[str, str] = {}
    for line_no, line in enumerate(checksum_path.read_text(encoding="utf-8").splitlines(), start=1):
        stripped = line.strip()
        if not stripped:
            continue
        match = re.match(r"^([0-9a-fA-F]{64})\s+\*?(.+)$", stripped)
        if not match:
            raise ValueError(f"Malformed checksum line {line_no} in {checksum_path}: {line}")
        expected_hash = match.group(1).lower()
        filename = match.group(2).strip()
        if "/" in filename or "\\" in filename or filename in (".", ".."):
            raise ValueError(f"Invalid filename '{filename}' in {checksum_path}.")
        target = artifacts_dir / filename
        if not target.is_file():
            raise FileNotFoundError(f"Checksum target '{filename}' not found in {artifacts_dir}.")
        actual_hash = sha256_file(target)
        if actual_hash != expected_hash:
            raise ValueError(
                f"SHA-256 mismatch for '{filename}' in {checksum_path}: expected {expected_hash}, got {actual_hash}."
            )
        verified[filename] = actual_hash
    if not verified:
        raise ValueError(f"Checksum file is empty: {checksum_path}")
    return verified


def _is_downloadable_artifact(path: Path) -> bool:
    lower = path.name.lower()
    return any(lower.endswith(suffix) for suffix in DOWNLOADABLE_SUFFIXES)


def is_store_only_release_artifact(filename: str) -> bool:
    """Return True for unsigned Microsoft Store submission packages that must stay on OSS only.

    Store-submitted `.msix` / `.msixbundle` packages are re-signed by the Microsoft Store on
    delivery and cannot be installed directly by end users (Windows rejects them with 0x800B010A).
    They remain in OSS `release/` for `apps/windows/scripts/publish-msstore.sh` and are excluded
    from public GitHub Releases.
    """
    lower = filename.lower()
    return lower.endswith((".msix", ".msixbundle")) and "-store." in lower


def _link_or_copy_file_checked(src: Path, dst: Path) -> None:
    if src.is_symlink():
        raise ValueError(f"Refusing to stage symlink: {src}")
    if dst.exists():
        raise ValueError(f"Refusing to overwrite duplicate staged file: {dst}")
    dst.parent.mkdir(parents=True, exist_ok=True)
    try:
        os.link(src, dst)
    except OSError:
        shutil.copy2(src, dst)


def _copy_file_checked(src: Path, dst: Path) -> None:
    if src.is_symlink():
        raise ValueError(f"Refusing to stage symlink: {src}")
    if dst.exists():
        raise ValueError(f"Refusing to overwrite duplicate staged file: {dst}")
    dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copy2(src, dst)


def _validate_platform_metadata(platform: str, platform_dir: Path, version: str, revision: int) -> None:
    meta_file = platform_dir / "metadata.properties"
    dj_file = platform_dir / "desktop.json"
    if not meta_file.is_file() and not dj_file.is_file():
        raise FileNotFoundError(
            f"{platform} bundle {platform_dir} is missing version metadata (expected metadata.properties or desktop.json "
            f"confirming {version}.{revision})."
        )

    if meta_file.is_file():
        got_ver, got_rev = parse_metadata_properties(meta_file.read_text(encoding="utf-8"))
        if got_ver != version or got_rev != str(revision):
            raise ValueError(
                f"{platform} metadata.properties reports {got_ver}.{got_rev}, expected {version}.{revision}."
            )

    if dj_file.is_file():
        dj = json.loads(dj_file.read_text(encoding="utf-8"))
        got_ver = str(dj.get("version", ""))
        got_rev = str(dj.get("revision", ""))
        if got_ver != version or got_rev != str(revision):
            raise ValueError(
                f"{platform} desktop.json reports {got_ver}.{got_rev}, expected {version}.{revision}."
            )

    checksum_file = platform_dir / "checksum.txt"
    if checksum_file.is_file():
        verify_checksum_file(checksum_file, platform_dir)


def _split_linux_repo_tree(repo_root: Path, repo_name: str, immutable_ext: str, packages_dir: Path, meta_dir: Path) -> None:
    resolved_root = repo_root.resolve()
    for entry in sorted(repo_root.rglob("*")):
        if entry.is_symlink():
            raise ValueError(f"Refusing symlink inside Linux {repo_name} repository: {entry}")
        if not entry.is_file():
            continue
        rel = entry.resolve().relative_to(resolved_root)
        if entry.name.lower().endswith(immutable_ext):
            _copy_file_checked(entry, packages_dir / repo_name / rel)
        else:
            _copy_file_checked(entry, meta_dir / repo_name / rel)


def verify_appcast_against_release(
    *,
    appcast_path: Path,
    release_dir: Path,
    expected_version: str,
    expected_full_version: str,
    expected_download_base_url: str | None = None,
) -> list[str]:
    """Validate that an appcast XML/RSS matches version, enclosure URL prefix, and release files."""
    tree = ET.parse(appcast_path)
    root = tree.getroot()
    if root.tag != "rss":
        raise ValueError(f"{appcast_path.name}: expected <rss> root, got <{root.tag}>.")
    channel = root.find("channel")
    if channel is None:
        raise ValueError(f"{appcast_path.name}: missing <channel>.")
    items = channel.findall("item")
    if not items:
        raise ValueError(f"{appcast_path.name}: contains no <item> entries.")

    expected_prefix = expected_download_base_url.rstrip("/") + "/" if expected_download_base_url else None
    referenced: list[str] = []

    for idx, item in enumerate(items, start=1):
        enc = item.find("enclosure")
        if enc is None:
            raise ValueError(f"{appcast_path.name} item #{idx}: missing <enclosure>.")

        # macOS Sparkle 2 places version elements on <item>; Windows NetSparkle places them on <enclosure>.
        ver_el = item.find(f"{{{SPARKLE_NS}}}version")
        short_el = item.find(f"{{{SPARKLE_NS}}}shortVersionString")
        item_full_ver = (
            (ver_el.text.strip() if ver_el is not None and ver_el.text else "")
            or enc.attrib.get(f"{{{SPARKLE_NS}}}version", "").strip()
        )
        item_short_ver = (
            (short_el.text.strip() if short_el is not None and short_el.text else "")
            or enc.attrib.get(f"{{{SPARKLE_NS}}}shortVersionString", "").strip()
        )

        if item_full_ver != expected_full_version:
            raise ValueError(
                f"{appcast_path.name} item #{idx}: sparkle:version '{item_full_ver}' != expected '{expected_full_version}'."
            )
        if item_short_ver != expected_version:
            raise ValueError(
                f"{appcast_path.name} item #{idx}: sparkle:shortVersionString '{item_short_ver}' != expected '{expected_version}'."
            )

        url = enc.attrib.get("url", "").strip()
        parsed = urllib.parse.urlparse(url)
        if parsed.scheme != "https" or not parsed.netloc:
            raise ValueError(f"{appcast_path.name} item #{idx}: enclosure URL must be HTTPS (got '{url}').")
        if expected_prefix and not url.startswith(expected_prefix):
            raise ValueError(
                f"{appcast_path.name} item #{idx}: enclosure URL '{url}' does not start with expected '{expected_prefix}' "
                "(check that platform workflow download_base_url matches the target channel)."
            )

        length_raw = enc.attrib.get("length", "").strip()
        if not length_raw.isdigit():
            raise ValueError(f"{appcast_path.name} item #{idx}: invalid enclosure length '{length_raw}'.")
        declared_length = int(length_raw)

        filename = Path(urllib.parse.unquote(parsed.path)).name
        artifact = release_dir / filename
        if not artifact.is_file():
            raise FileNotFoundError(
                f"{appcast_path.name} item #{idx}: enclosure '{filename}' not found in staged release dir {release_dir}."
            )
        actual_length = artifact.stat().st_size
        if actual_length != declared_length:
            raise ValueError(
                f"{appcast_path.name} item #{idx}: length mismatch for '{filename}' "
                f"(appcast={declared_length}, disk={actual_length})."
            )
        referenced.append(filename)

    return referenced


WINDOWS_PORTABLE_ZIP_REQUIRED_FILES = (
    "bin/CrossPaste.exe",
    "bin/crosspaste_ffi.dll",
    "app/bin/crosspaste-cli.exe",
    "bin/LICENSE",
    "bin/Assets/Icons/crosspaste.ico",
    "LICENSE",
)
WINDOWS_PORTABLE_ZIP_FORBIDDEN_LOWER = frozenset(
    {
        "crosspaste.exe",
        "bin/bin/crosspaste-cli.exe",
        "netsparkle_ed25519.pub",
        "packaging-channel.txt",
        "bin/packaging-channel.txt",
    }
)
WINDOWS_PORTABLE_ZIP_BUNDLED_CROSSMOUSE_FILES = (
    "bin/plugins/com.crosspaste.mouse/manifest.json",
    "bin/plugins/com.crosspaste.mouse/crossmouse.exe",
    "bin/plugins/com.crosspaste.mouse/crossmouse_ffi.dll",
    "bin/LICENSE-CrossMouse.txt",
)


def verify_windows_portable_zip(
    zip_path: Path,
    *,
    require_sparkle_key: bool = False,
    expect_bundled_crossmouse: bool | None = None,
) -> None:
    """Validate Windows portable ZIP layout against Kotlin WindowsZipUpdater and native self-update contracts."""
    if not zip_path.is_file():
        raise FileNotFoundError(f"Windows portable ZIP not found: {zip_path}")

    files: set[str] = set()
    files_lower: set[str] = set()
    sparkle_key_bytes: bytes | None = None
    try:
        with zipfile.ZipFile(zip_path, "r") as zf:
            for info in zf.infolist():
                raw_name = info.filename
                normalized = raw_name.replace("\\", "/")
                if (
                    normalized.startswith("/")
                    or re.match(r"^[A-Za-z]:", normalized)
                    or ".." in normalized.split("/")
                ):
                    raise ValueError(
                        f"{zip_path.name}: unsafe path traversal entry '{raw_name}'."
                    )
                mode = info.external_attr >> 16
                if stat.S_ISLNK(mode):
                    raise ValueError(
                        f"{zip_path.name}: symlinks are forbidden in Windows portable ZIP ('{raw_name}')."
                    )
                if normalized.endswith("/"):
                    continue
                files.add(normalized)
                lower = normalized.lower()
                files_lower.add(lower)
                if lower.endswith(".pdb"):
                    raise ValueError(
                        f"{zip_path.name}: debug symbols (.pdb) must not be shipped ('{raw_name}')."
                    )
                if (
                    not lower.startswith("bin/")
                    and not lower.startswith("app/bin/")
                    and lower != "license"
                ):
                    raise ValueError(
                        f"{zip_path.name}: entry '{raw_name}' is outside app-owned portable paths "
                        "(only bin/, app/bin/, and root LICENSE are permitted)."
                    )
                if lower == "bin/netsparkle_ed25519.pub":
                    sparkle_key_bytes = zf.read(info)
    except zipfile.BadZipFile as exc:
        raise ValueError(f"{zip_path.name}: invalid ZIP archive ({exc}).") from exc

    for forbidden in sorted(WINDOWS_PORTABLE_ZIP_FORBIDDEN_LOWER):
        if forbidden in files_lower:
            raise ValueError(
                f"{zip_path.name}: forbidden entry '{forbidden}' found "
                "(portable ZIP must place CrossPaste.exe under bin/, CLI under app/bin/, and NetSparkle_Ed25519.pub under bin/)."
            )

    missing = [req for req in WINDOWS_PORTABLE_ZIP_REQUIRED_FILES if req not in files]
    if missing:
        raise ValueError(
            f"{zip_path.name}: missing required portable ZIP entries for Kotlin WindowsZipUpdater "
            f"compatibility: {', '.join(missing)}."
        )

    if sparkle_key_bytes is not None:
        try:
            decoded = base64.b64decode(sparkle_key_bytes.decode("utf-8").strip(), validate=True)
        except Exception as exc:
            raise ValueError(
                f"{zip_path.name}: invalid Base64 in bin/NetSparkle_Ed25519.pub ({exc})."
            ) from exc
        if len(decoded) != 32:
            raise ValueError(
                f"{zip_path.name}: bin/NetSparkle_Ed25519.pub must decode to 32 bytes, got {len(decoded)}."
            )
    elif require_sparkle_key:
        raise ValueError(
            f"{zip_path.name}: missing bin/NetSparkle_Ed25519.pub required for signed Windows portable ZIP self-update."
        )

    has_any_cm = ("bin/license-crossmouse.txt" in files_lower) or any(
        f.startswith("bin/plugins/com.crosspaste.mouse/") for f in files_lower
    )
    if expect_bundled_crossmouse is False and has_any_cm:
        raise ValueError(
            f"{zip_path.name}: pure AGPL release must not contain bundled CrossMouse entries."
        )
    if expect_bundled_crossmouse is True or has_any_cm:
        missing_cm = [
            req for req in WINDOWS_PORTABLE_ZIP_BUNDLED_CROSSMOUSE_FILES if req not in files
        ]
        if missing_cm:
            raise ValueError(
                f"{zip_path.name}: incomplete bundled CrossMouse payload (missing {', '.join(missing_cm)})."
            )


def verify_windows_portable_zips_in_release(
    release_dir: Path,
    *,
    version: str,
    revision: int,
    require_sparkle_key: bool = False,
    expect_bundled_crossmouse: bool | None = None,
) -> None:
    """Ensure release_dir contains the Kotlin-compatible x64 portable ZIP and valid Windows ZIPs."""
    expected_amd64 = f"crosspaste-{version}-{revision}-windows-amd64.zip"
    allowed_names = {
        expected_amd64,
        f"crosspaste-{version}-{revision}-windows-arm64.zip",
    }

    windows_zips = sorted(
        entry
        for entry in release_dir.iterdir()
        if entry.is_file()
        and entry.name.lower().endswith(".zip")
        and "windows" in entry.name.lower()
    )

    unexpected = [z.name for z in windows_zips if z.name not in allowed_names]
    if unexpected:
        raise ValueError(
            f"Unexpected Windows portable ZIP filename(s) in {release_dir}: {', '.join(unexpected)} "
            f"(expected {expected_amd64} per Kotlin WindowsZipUpdater.kt contract)."
        )

    amd64_path = release_dir / expected_amd64
    if not amd64_path.is_file():
        raise FileNotFoundError(
            f"Missing required Kotlin-compatible Windows x64 portable ZIP '{expected_amd64}' in {release_dir}."
        )

    for zpath in windows_zips:
        verify_windows_portable_zip(
            zpath,
            require_sparkle_key=require_sparkle_key,
            expect_bundled_crossmouse=expect_bundled_crossmouse,
        )


def _load_and_merge_platform_bundled_plugins(
    platform_dirs: dict[str, Path],
) -> list[dict[str, object]]:
    """Load optional `bundled-plugins.json` sidecars and enforce cross-platform consistency."""
    per_platform: dict[str, list[dict[str, object]] | None] = {}
    for platform, pdir in sorted(platform_dirs.items()):
        sidecar = pdir / "bundled-plugins.json"
        if not sidecar.is_file():
            per_platform[platform] = None
            continue
        doc = json.loads(sidecar.read_text(encoding="utf-8"))
        if doc.get("schema_version") != 1 or not isinstance(doc.get("plugins"), list) or not doc["plugins"]:
            raise ValueError(f"{platform} bundled-plugins.json has invalid schema or empty plugins list.")
        per_platform[platform] = doc["plugins"]

    bundled_platforms = [p for p, plugins in per_platform.items() if plugins is not None]
    pure_platforms = [p for p, plugins in per_platform.items() if plugins is None]
    if bundled_platforms and pure_platforms:
        raise ValueError(
            f"Inconsistent bundled plugin state across platforms: bundled={bundled_platforms}, "
            f"pure_agpl={pure_platforms}. All platforms in one unified release must either bundle "
            "the same CrossMouse version or all be pure AGPL-3.0."
        )
    if not bundled_platforms:
        return []

    merged: dict[str, dict[str, object]] = {}
    reference_versions: dict[str, tuple[str, str]] | None = None
    for platform in bundled_platforms:
        plugins = per_platform[platform]
        assert plugins is not None
        plat_versions: dict[str, tuple[str, str]] = {}
        for entry in plugins:
            if not isinstance(entry, dict):
                raise ValueError(f"{platform} bundled-plugins.json contains non-object plugin entry.")
            pid = str(entry.get("id") or "").strip()
            ver = str(entry.get("version") or "").strip()
            lic = str(entry.get("license") or "").strip()
            if not pid or not ver or not lic:
                raise ValueError(
                    f"{platform} bundled-plugins.json plugin entry missing id/version/license: {entry!r}"
                )
            plat_versions[pid] = (ver, lic)
            if pid not in merged:
                cloned = dict(entry)
                cloned["artifacts"] = list(entry.get("artifacts") or [])
                merged[pid] = cloned
            else:
                existing_arts = merged[pid]["artifacts"]
                assert isinstance(existing_arts, list)
                seen = {
                    (a.get("os"), tuple(a.get("arch") or ()), a.get("filename"), a.get("sha256"))
                    for a in existing_arts
                }
                for art in entry.get("artifacts") or []:
                    key = (
                        art.get("os"),
                        tuple(art.get("arch") or ()),
                        art.get("filename"),
                        art.get("sha256"),
                    )
                    if key not in seen:
                        existing_arts.append(art)
                        seen.add(key)

        if reference_versions is None:
            reference_versions = plat_versions
        elif plat_versions != reference_versions:
            raise ValueError(
                f"Inconsistent bundled plugin versions across platforms: "
                f"{platform} has {plat_versions}, expected {reference_versions}."
            )

    result: list[dict[str, object]] = []
    for pid in sorted(merged.keys()):
        item = merged[pid]
        arts = item.get("artifacts")
        if isinstance(arts, list):
            item["artifacts"] = sorted(
                arts,
                key=lambda a: (
                    str(a.get("os") or ""),
                    tuple(a.get("arch") or ()),
                    str(a.get("filename") or ""),
                ),
            )
        result.append(item)
    return result


def _collect_tree_hashes(root_dir: Path) -> dict[str, dict[str, int | str]]:
    records: dict[str, dict[str, int | str]] = {}
    if not root_dir.is_dir():
        return records
    for entry in sorted(root_dir.rglob("*")):
        if entry.is_symlink():
            raise ValueError(f"Unexpected symlink in staged tree: {entry}")
        if not entry.is_file():
            continue
        rel = entry.relative_to(root_dir).as_posix()
        records[rel] = {
            "size": entry.stat().st_size,
            "sha256": sha256_file(entry),
        }
    return records


def cmd_resolve_oss_paths(args: argparse.Namespace) -> int:
    paths = resolve_oss_paths(
        channel=args.channel,
        full_version=args.full_version,
        bucket=args.bucket,
        public_origin=args.public_origin,
    )
    payload = {
        "channel": paths.channel,
        "bucket": paths.bucket,
        "full_version": paths.full_version,
        "release_prefix": paths.release_prefix,
        "staging_prefix": paths.staging_prefix,
        "live_prefix": paths.live_prefix,
        "download_base_url": paths.download_base_url,
        "cdn_refresh_url": paths.cdn_refresh_url,
    }
    if args.format == "github-output":
        for key, value in payload.items():
            print(f"{key}={value}")
    else:
        print(json.dumps(payload, indent=2))
    return 0


def cmd_stage(args: argparse.Namespace) -> int:
    version = validate_version(args.version)
    revision = validate_revision(args.revision)
    full_version = f"{version}.{revision}"

    if args.cargo_toml:
        ws_ver = read_workspace_version(Path(args.cargo_toml))
        if ws_ver != version:
            raise ValueError(
                f"--version '{version}' does not match {args.cargo_toml} workspace version '{ws_ver}'."
            )

    paths = resolve_oss_paths(
        channel=args.channel,
        full_version=full_version,
        bucket=args.bucket,
        public_origin=args.public_origin,
    )

    platform_dirs: dict[str, Path] = {}
    for name, raw_dir in (
        ("macos", args.macos_dir),
        ("windows", args.windows_dir),
        ("linux", args.linux_dir),
    ):
        if raw_dir:
            p = Path(raw_dir)
            if not p.is_dir():
                raise NotADirectoryError(f"--{name}-dir does not exist: {p}")
            platform_dirs[name] = p

    if not platform_dirs:
        raise ValueError("Provide at least one of --macos-dir, --windows-dir, or --linux-dir.")
    if args.require_all_platforms and set(platform_dirs.keys()) != {"macos", "windows", "linux"}:
        missing = sorted({"macos", "windows", "linux"} - set(platform_dirs.keys()))
        raise ValueError(
            f"--require-all-platforms is set, but missing platform bundle(s): {', '.join(missing)}."
        )

    out_dir = Path(args.output_dir)
    if out_dir.exists():
        if not args.clean:
            raise FileExistsError(
                f"Output directory already exists: {out_dir} (pass --clean to replace it)."
            )
        shutil.rmtree(out_dir)

    release_dir = out_dir / "release"
    staging_dir = out_dir / "site-staging"
    packages_dir = staging_dir / "packages"
    meta_dir = staging_dir / "meta"
    release_dir.mkdir(parents=True)
    packages_dir.mkdir(parents=True)
    meta_dir.mkdir(parents=True)

    staged_release_files: list[Path] = []
    staged_appcasts: list[Path] = []

    for platform, pdir in platform_dirs.items():
        _validate_platform_metadata(platform, pdir, version, revision)

        # Copy flat downloadable packages into `release/`.
        platform_downloads = 0
        for entry in sorted(pdir.iterdir()):
            if entry.is_dir():
                continue
            if entry.name in IGNORED_PLATFORM_FILES:
                continue
            if _is_downloadable_artifact(entry):
                dst = release_dir / entry.name
                _copy_file_checked(entry, dst)
                staged_release_files.append(dst)
                platform_downloads += 1

        if platform_downloads == 0:
            raise ValueError(f"No downloadable release artifacts found in {platform} dir: {pdir}")

        if platform == "macos":
            for fname in MACOS_META_FILES:
                src = pdir / fname
                if src.is_file():
                    dst = meta_dir / fname
                    _copy_file_checked(src, dst)
                    staged_appcasts.append(dst)
        elif platform == "windows":
            for fname in WINDOWS_META_FILES:
                src = pdir / fname
                if src.is_file():
                    dst = meta_dir / fname
                    _copy_file_checked(src, dst)
                    staged_appcasts.append(dst)
        elif platform == "linux":
            apt_dir = pdir / "site" / "debian"
            if apt_dir.is_dir():
                _split_linux_repo_tree(apt_dir, "debian", ".deb", packages_dir, meta_dir)
            rpm_dir = pdir / "site" / "rpm"
            if rpm_dir.is_dir():
                _split_linux_repo_tree(rpm_dir, "rpm", ".rpm", packages_dir, meta_dir)

    # Production releases must include signed update feeds and Linux repos to avoid broken cutovers.
    if paths.channel == "production" and args.require_all_platforms:
        required_meta = (
            meta_dir / "appcast-macos.xml",
            meta_dir / "appcast-windows.xml",
            meta_dir / "appcast-windows-portable.xml",
        )
        for req in required_meta:
            if not req.is_file():
                raise ValueError(
                    f"Production staging requires {req.name} to be present (ensure platform Sparkle signing secrets are configured)."
                )
        if not (meta_dir / "debian").is_dir() or not (meta_dir / "rpm").is_dir():
            raise ValueError(
                "Production staging requires signed Linux APT (site/debian) and DNF (site/rpm) repositories."
            )

    bundled_plugins = _load_and_merge_platform_bundled_plugins(platform_dirs)
    expect_bundled_cm = any(p.get("id") == "com.crosspaste.mouse" for p in bundled_plugins)

    # Verify Windows portable ZIP naming, internal `bin/CrossPaste.exe` + `app/bin/crosspaste-cli.exe`
    # layout, bundled CrossMouse consistency, and embedded Ed25519 key when signed portable self-update is enabled.
    if "windows" in platform_dirs:
        require_portable_key = (
            paths.channel == "production"
            or (meta_dir / "appcast-windows-portable.xml").is_file()
        )
        verify_windows_portable_zips_in_release(
            release_dir,
            version=version,
            revision=revision,
            require_sparkle_key=require_portable_key,
            expect_bundled_crossmouse=expect_bundled_cm,
        )

    # Verify every staged appcast references valid files in `release/` and matches the target channel prefix.
    expected_base = None if args.skip_url_prefix_check else paths.download_base_url
    for appcast in staged_appcasts:
        verify_appcast_against_release(
            appcast_path=appcast,
            release_dir=release_dir,
            expected_version=version,
            expected_full_version=full_version,
            expected_download_base_url=expected_base,
        )

    # Emit unified `checksum.txt` inside `release/`.
    checksum_lines = [
        f"{sha256_file(p)}  {p.name}\n"
        for p in sorted(staged_release_files, key=lambda item: item.name)
    ]
    (release_dir / "checksum.txt").write_text("".join(checksum_lines), encoding="utf-8")

    # Emit canonical update metadata inside `site-staging/meta/`.
    (meta_dir / "metadata.properties").write_text(
        f"app.version = {version}\napp.revision = {revision}\n",
        encoding="utf-8",
    )
    (meta_dir / "desktop.json").write_text(
        json.dumps({"version": version, "revision": str(revision)}, indent=2) + "\n",
        encoding="utf-8",
    )

    manifest = {
        "schema_version": 1,
        "channel": paths.channel,
        "version": version,
        "revision": str(revision),
        "full_version": full_version,
        "platforms": sorted(platform_dirs.keys()),
        "oss": {
            "bucket": paths.bucket,
            "release_prefix": paths.release_prefix,
            "staging_prefix": paths.staging_prefix,
            "live_prefix": paths.live_prefix,
            "download_base_url": paths.download_base_url,
            "cdn_refresh_url": paths.cdn_refresh_url,
        },
        "packages": _collect_tree_hashes(packages_dir),
        "meta": _collect_tree_hashes(meta_dir),
        "release": _collect_tree_hashes(release_dir),
    }
    if bundled_plugins:
        manifest["bundled_plugins"] = bundled_plugins
    (meta_dir / "manifest.json").write_text(
        json.dumps(manifest, indent=2, sort_keys=True) + "\n",
        encoding="utf-8",
    )

    # Written last: publish-release.yml refuses any staging prefix without this marker.
    (staging_dir / "staging-complete").write_text(f"{full_version}\n", encoding="utf-8")

    print(
        f"Assembled unified staging bundle for {full_version} "
        f"(channel={paths.channel}, platforms={','.join(sorted(platform_dirs.keys()))}): {out_dir}"
    )
    print(
        f"  release files: {len(staged_release_files)}, "
        f"packages/ files: {len(manifest['packages'])}, "
        f"meta/ files: {len(manifest['meta']) + 1}"
    )
    return 0


def cmd_verify_staging(args: argparse.Namespace) -> int:
    staging_dir = Path(args.staging_dir)
    if not staging_dir.is_dir():
        raise NotADirectoryError(f"Staging directory not found: {staging_dir}")

    marker_path = staging_dir / "staging-complete"
    if not marker_path.is_file():
        raise FileNotFoundError(f"Missing staging-complete marker in {staging_dir}.")
    marker_val = marker_path.read_text(encoding="utf-8").strip()
    version, revision = parse_full_version(marker_val)

    if args.version and version != args.version:
        raise ValueError(f"staging-complete version '{version}' != expected '{args.version}'.")
    if args.revision is not None and revision != validate_revision(args.revision):
        raise ValueError(f"staging-complete revision '{revision}' != expected '{args.revision}'.")

    packages_dir = staging_dir / "packages"
    meta_dir = staging_dir / "meta"
    if not packages_dir.is_dir() or not meta_dir.is_dir():
        raise ValueError(f"Staging directory {staging_dir} must contain both packages/ and meta/.")

    # Verify strict immutable vs mutable separation.
    for pkg_file in packages_dir.rglob("*"):
        if pkg_file.is_file():
            lower = pkg_file.name.lower()
            if not (lower.endswith(".deb") or lower.endswith(".rpm")):
                raise ValueError(
                    f"Non-package file found under packages/: {pkg_file.relative_to(packages_dir)}"
                )
    for meta_file in meta_dir.rglob("*"):
        if meta_file.is_file():
            lower = meta_file.name.lower()
            if lower.endswith(".deb") or lower.endswith(".rpm"):
                raise ValueError(
                    f"Immutable package binary leaked into meta/: {meta_file.relative_to(meta_dir)}"
                )

    got_ver, got_rev = parse_metadata_properties(
        (meta_dir / "metadata.properties").read_text(encoding="utf-8")
    )
    if got_ver != version or got_rev != str(revision):
        raise ValueError(
            f"meta/metadata.properties reports {got_ver}.{got_rev}, expected {marker_val}."
        )

    dj = json.loads((meta_dir / "desktop.json").read_text(encoding="utf-8"))
    if str(dj.get("version")) != version or str(dj.get("revision")) != str(revision):
        raise ValueError(f"meta/desktop.json does not match {marker_val}.")

    manifest_path = meta_dir / "manifest.json"
    if not manifest_path.is_file():
        raise FileNotFoundError(f"Missing meta/manifest.json in {staging_dir}.")
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))

    if manifest.get("full_version") != marker_val:
        raise ValueError(
            f"manifest.json full_version '{manifest.get('full_version')}' != '{marker_val}'."
        )
    if args.channel and manifest.get("channel") != args.channel:
        raise ValueError(
            f"manifest.json channel '{manifest.get('channel')}' != expected '{args.channel}'."
        )
    if args.require_all_platforms and set(manifest.get("platforms", [])) != {
        "macos",
        "windows",
        "linux",
    }:
        raise ValueError(
            f"manifest.json platforms {manifest.get('platforms')} do not cover all 3 platforms."
        )

    # Verify every file hash in packages/ and meta/ (excluding manifest.json itself).
    actual_packages = _collect_tree_hashes(packages_dir)
    if actual_packages != manifest.get("packages"):
        raise ValueError("packages/ tree does not match manifest.json inventory/hashes.")

    actual_meta = _collect_tree_hashes(meta_dir)
    actual_meta.pop("manifest.json", None)
    if actual_meta != manifest.get("meta"):
        raise ValueError("meta/ tree does not match manifest.json inventory/hashes.")

    if args.release_dir:
        release_dir = Path(args.release_dir)
        verify_checksum_file(release_dir / "checksum.txt", release_dir)
        actual_release = _collect_tree_hashes(release_dir)
        if actual_release != manifest.get("release"):
            raise ValueError("release/ tree does not match manifest.json inventory/hashes.")

        if "windows" in manifest.get("platforms", []):
            require_portable_key = (
                manifest.get("channel") == "production"
                or (meta_dir / "appcast-windows-portable.xml").is_file()
            )
            manifest_bundled = manifest.get("bundled_plugins") or []
            expect_cm = any(
                isinstance(p, dict) and p.get("id") == "com.crosspaste.mouse"
                for p in manifest_bundled
            )
            verify_windows_portable_zips_in_release(
                release_dir,
                version=version,
                revision=revision,
                require_sparkle_key=require_portable_key,
                expect_bundled_crossmouse=expect_cm,
            )

        expected_base = (
            None
            if args.skip_url_prefix_check
            else manifest.get("oss", {}).get("download_base_url")
        )
        for fname in (*MACOS_META_FILES, *WINDOWS_META_FILES):
            appcast = meta_dir / fname
            if appcast.is_file():
                verify_appcast_against_release(
                    appcast_path=appcast,
                    release_dir=release_dir,
                    expected_version=version,
                    expected_full_version=marker_val,
                    expected_download_base_url=expected_base,
                )

    print(
        f"Verified staging directory {staging_dir}: OK "
        f"({marker_val}, channel={manifest.get('channel')}, "
        f"platforms={','.join(manifest.get('platforms', []))})"
    )
    return 0


def plan_package_sync(manifest: dict[str, object]) -> tuple[list[tuple[str, str]], list[str]]:
    """Partition staged `packages/` files into OSS server-side copies from `release/` vs local uploads.

    A package file is eligible for server-side copy only when a flat file with the exact same
    basename exists in `manifest["release"]` with an identical SHA-256 digest and byte size.
    """
    packages_map = manifest.get("packages") or {}
    release_map = manifest.get("release") or {}
    if not isinstance(packages_map, dict) or not isinstance(release_map, dict):
        raise ValueError("manifest.json must contain object maps for 'packages' and 'release'.")

    server_copies: list[tuple[str, str]] = []
    local_uploads: list[str] = []
    for pkg_rel in sorted(packages_map.keys()):
        if "\t" in pkg_rel or "\n" in pkg_rel or "\r" in pkg_rel:
            raise ValueError(f"Unsupported control character in staged package path: {pkg_rel!r}")
        pkg_info = packages_map[pkg_rel]
        if not isinstance(pkg_info, dict):
            raise ValueError(f"Invalid manifest entry for package '{pkg_rel}'.")
        basename = Path(pkg_rel).name
        rel_info = release_map.get(basename)
        if (
            isinstance(rel_info, dict)
            and rel_info.get("sha256")
            and rel_info.get("sha256") == pkg_info.get("sha256")
            and rel_info.get("size") == pkg_info.get("size")
        ):
            server_copies.append((basename, pkg_rel))
        else:
            local_uploads.append(pkg_rel)
    return server_copies, local_uploads


def cmd_plan_package_sync(args: argparse.Namespace) -> int:
    manifest_path = Path(args.manifest)
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    server_copies, local_uploads = plan_package_sync(manifest)

    server_copy_lines = [f"{src_name}\t{pkg_rel}\n" for src_name, pkg_rel in server_copies]
    upload_lines = [f"{pkg_rel}\n" for pkg_rel in local_uploads]
    Path(args.server_copy_out).write_text("".join(server_copy_lines), encoding="utf-8")
    Path(args.upload_out).write_text("".join(upload_lines), encoding="utf-8")
    print(
        f"Planned packages/ sync: {len(server_copies)} server-side copy(ies) from release/, "
        f"{len(local_uploads)} local upload(s)"
    )
    return 0


def validate_release_tag(tag: str, *, channel: str, full_version: str) -> str:
    clean = tag.strip()
    if not clean:
        raise ValueError("GitHub Release tag must not be empty.")
    if (
        not RELEASE_TAG_RE.match(clean)
        or ".." in clean
        or clean.endswith(".")
        or clean.endswith(".lock")
    ):
        raise ValueError(
            f"Invalid GitHub Release tag '{tag}' (expected 1..64 safe git tag characters without '..', trailing '.', or '.lock')."
        )
    if channel == "production" and clean != full_version:
        raise ValueError(
            f"Production GitHub Release tag must match full_version '{full_version}' "
            f"(got '{clean}') so website and mirror download URLs resolve consistently."
        )
    if channel == "native-preview" and (
        clean == full_version or PRODUCTION_RELEASE_TAG_RE.fullmatch(clean)
    ):
        raise ValueError(
            f"Preview GitHub Release tag '{clean}' must not use a bare production version tag "
            f"(use e.g. '{full_version}-preview' or 'v{full_version.rsplit('.', 1)[0]}-beta.1')."
        )
    return clean


def plan_github_release(
    *,
    full_version: str,
    channel: str,
    tag: str = "",
    title: str = "",
    draft: bool = True,
    confirm_production: str = "",
    bucket: str = "crosspaste-desktop",
    public_origin: str = "https://oss.crosspaste.com",
) -> GitHubReleasePlan:
    version, revision = parse_full_version(full_version)
    oss = resolve_oss_paths(
        channel=channel,
        full_version=full_version,
        bucket=bucket,
        public_origin=public_origin,
    )

    if channel == "production":
        if confirm_production != "PUBLISH-GITHUB-RELEASE":
            raise ValueError(
                "Creating a production GitHub Release requires confirm_production='PUBLISH-GITHUB-RELEASE'."
            )
        prerelease = False
        resolved_tag = validate_release_tag(
            tag or full_version, channel=channel, full_version=full_version
        )
        require_all_platforms = True
    else:
        prerelease = True
        resolved_tag = validate_release_tag(
            tag or f"{full_version}-preview", channel=channel, full_version=full_version
        )
        require_all_platforms = False

    resolved_title = title.strip() or resolved_tag
    if "\n" in resolved_title or "\r" in resolved_title:
        raise ValueError("GitHub Release title must be a single line.")

    return GitHubReleasePlan(
        oss=oss,
        version=version,
        revision=revision,
        tag=resolved_tag,
        title=resolved_title,
        prerelease=prerelease,
        draft=draft,
        require_all_platforms=require_all_platforms,
    )


def _paths_overlap(a: Path, b: Path) -> bool:
    return a == b or a in b.parents or b in a.parents


def verify_release_downloads(
    *,
    release_dir: Path,
    manifest_path: Path,
    expected_full_version: str,
    expected_channel: str,
    expected_bucket: str | None = None,
    require_all_platforms: bool = False,
    exclude_store_packages: bool = False,
    github_assets_dir: Path | None = None,
    clean: bool = False,
) -> list[str]:
    """Verify OSS-downloaded flat release artifacts against staged manifest.json and checksum.txt.

    When `exclude_store_packages` is set, all OSS artifacts (including Microsoft Store `.msix` /
    `.msixbundle` submission packages) are still verified against `manifest.json` and OSS
    `checksum.txt`, while `github_assets_dir` is populated with only user-installable public
    artifacts plus a matching `checksum.txt` for GitHub Releases.
    """
    if not release_dir.is_dir():
        raise NotADirectoryError(f"Release downloads directory not found: {release_dir}")
    if not manifest_path.is_file():
        raise FileNotFoundError(f"Staged manifest.json not found: {manifest_path}")
    if exclude_store_packages and github_assets_dir is None:
        raise ValueError(
            "--exclude-store-packages requires --github-assets-dir so a matching checksum.txt "
            "is emitted without mutating OSS downloads."
        )

    parse_full_version(expected_full_version)
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    if manifest.get("full_version") != expected_full_version:
        raise ValueError(
            f"manifest.json full_version '{manifest.get('full_version')}' != expected '{expected_full_version}'."
        )
    if manifest.get("channel") != expected_channel:
        raise ValueError(
            f"manifest.json channel '{manifest.get('channel')}' != expected '{expected_channel}'."
        )
    if expected_bucket is not None and manifest.get("oss", {}).get("bucket") != expected_bucket:
        raise ValueError(
            f"manifest.json bucket '{manifest.get('oss', {}).get('bucket')}' != expected '{expected_bucket}'."
        )

    platforms = set(manifest.get("platforms") or [])
    if (require_all_platforms or expected_channel == "production") and platforms != {
        "macos",
        "windows",
        "linux",
    }:
        raise ValueError(
            f"Release requires all 3 platforms (macos, windows, linux), got {sorted(platforms)}."
        )

    manifest_release = manifest.get("release")
    if not isinstance(manifest_release, dict) or not manifest_release:
        raise ValueError("manifest.json is missing a non-empty 'release' file inventory.")
    if "checksum.txt" not in manifest_release:
        raise ValueError("manifest.json 'release' inventory is missing checksum.txt.")

    verified_checksums = verify_checksum_file(release_dir / "checksum.txt", release_dir)
    actual_release = _collect_tree_hashes(release_dir)

    for rel_name in actual_release:
        if "/" in rel_name or "\\" in rel_name or "#" in rel_name:
            raise ValueError(
                f"Unsupported release artifact path '{rel_name}' (must be a flat filename without '#')."
            )

    if actual_release != manifest_release:
        expected_names = set(manifest_release.keys())
        actual_names = set(actual_release.keys())
        missing = sorted(expected_names - actual_names)
        extra = sorted(actual_names - expected_names)
        mismatched = sorted(
            name
            for name in (expected_names & actual_names)
            if actual_release[name] != manifest_release[name]
        )
        details: list[str] = []
        if missing:
            details.append(f"missing={missing}")
        if extra:
            details.append(f"unexpected={extra}")
        if mismatched:
            details.append(f"digest/size mismatch={mismatched}")
        raise ValueError(
            f"Downloaded release directory does not match manifest.json ({'; '.join(details)})."
        )

    non_checksum_files = set(actual_release.keys()) - {"checksum.txt"}
    if not non_checksum_files:
        raise ValueError("Release contains only checksum.txt and no downloadable artifacts.")
    if set(verified_checksums.keys()) != non_checksum_files:
        raise ValueError(
            "checksum.txt entries do not match the downloaded release artifact set."
        )

    selected_non_checksum = sorted(
        name
        for name in non_checksum_files
        if not (exclude_store_packages and is_store_only_release_artifact(name))
    )
    if not selected_non_checksum:
        raise ValueError("Release contains no public downloadable artifacts after filtering.")

    if github_assets_dir is not None:
        if github_assets_dir.is_symlink():
            raise ValueError(
                f"Refusing to overwrite symlink --github-assets-dir: {github_assets_dir}"
            )
        resolved_release = release_dir.resolve()
        resolved_manifest = manifest_path.resolve()
        resolved_cwd = Path.cwd().resolve()
        resolved_github = github_assets_dir.resolve()
        if _paths_overlap(resolved_github, resolved_release):
            raise ValueError(
                f"--github-assets-dir ({github_assets_dir}) must not overlap --release-dir ({release_dir})."
            )
        if _paths_overlap(resolved_github, resolved_manifest):
            raise ValueError(
                f"--github-assets-dir ({github_assets_dir}) must not overlap --manifest ({manifest_path})."
            )
        # If manifest lives inside an assembled `site-staging/meta/manifest.json` tree, protect the
        # entire `site-staging/` tree (including sibling `packages/`) without blocking sibling dirs
        # in a flat runner workspace where `staged-manifest.json` sits directly in cwd.
        staging_root = resolved_manifest.parent.parent
        if (
            resolved_manifest.parent.name == "meta"
            and (staging_root / "staging-complete").is_file()
            and _paths_overlap(resolved_github, staging_root)
        ):
            raise ValueError(
                f"--github-assets-dir ({github_assets_dir}) must not overlap staging tree ({staging_root})."
            )
        if resolved_github == resolved_cwd or resolved_github in resolved_cwd.parents:
            raise ValueError(
                f"--github-assets-dir ({github_assets_dir}) must not target the current working directory or its ancestors."
            )
        if github_assets_dir.exists():
            if not github_assets_dir.is_dir():
                raise NotADirectoryError(
                    f"--github-assets-dir exists and is not a directory: {github_assets_dir}"
                )
            if not clean:
                raise FileExistsError(
                    f"--github-assets-dir already exists: {github_assets_dir} (pass --clean to replace it)."
                )
            shutil.rmtree(github_assets_dir)
        github_assets_dir.mkdir(parents=True)
        for name in selected_non_checksum:
            _link_or_copy_file_checked(release_dir / name, github_assets_dir / name)
        checksum_lines = [
            f"{verified_checksums[name]}  {name}\n" for name in selected_non_checksum
        ]
        (github_assets_dir / "checksum.txt").write_text("".join(checksum_lines), encoding="utf-8")
        verify_checksum_file(github_assets_dir / "checksum.txt", github_assets_dir)
        return sorted([*selected_non_checksum, "checksum.txt"])

    return sorted(actual_release.keys())


def extract_changelog_section(changelog_text: str, version: str) -> tuple[str, str]:
    """Extract the `# [<version>]` section body and optional date from CHANGELOG.md."""
    clean_version = validate_version(version)
    lines = changelog_text.splitlines()
    found_date: str | None = None
    body_lines: list[str] = []
    capturing = False

    for line in lines:
        match = CHANGELOG_HEADING_RE.match(line.strip())
        if match:
            heading_ver = match.group(1).strip()
            if capturing:
                break
            if heading_ver == clean_version:
                capturing = True
                found_date = (match.group(2) or "").strip()
            continue
        if capturing:
            body_lines.append(line)

    if not capturing:
        raise ValueError(f"No '# [{clean_version}]' section found in CHANGELOG.md.")

    body = "\n".join(body_lines).strip()
    if not body:
        raise ValueError(f"CHANGELOG.md section '# [{clean_version}]' is empty.")
    return found_date or "", body


def render_github_release_notes(
    *,
    changelog_path: Path,
    version: str,
    full_version: str,
    channel: str,
    prerelease: bool,
    manifest_path: Path | None = None,
    bundled_crossmouse_version: str | None = None,
    exclude_store_packages: bool = False,
) -> str:
    """Render GitHub Release notes from CHANGELOG.md plus preview, licensing, and verification metadata."""
    if not changelog_path.is_file():
        raise FileNotFoundError(f"Changelog file not found: {changelog_path}")
    clean_version = validate_version(version)
    parse_full_version(full_version)
    _date, body = extract_changelog_section(
        changelog_path.read_text(encoding="utf-8"), clean_version
    )

    sections: list[str] = []
    if prerelease or channel == "native-preview":
        sections.append(
            "\n".join(
                [
                    "> [!NOTE]",
                    f"> **Pre-release preview (`{full_version}`)** — published from the isolated `native-preview` channel (`https://oss.crosspaste.com/site-native/`).",
                    "> Existing Kotlin 2.x production users on `site/` are unaffected.",
                ]
            )
        )

    sections.append(body)

    manifest_data: dict[str, object] | None = None
    if manifest_path is not None:
        if not manifest_path.is_file():
            raise FileNotFoundError(f"Staged manifest.json not found: {manifest_path}")
        manifest_data = json.loads(manifest_path.read_text(encoding="utf-8"))

    bundled_plugins: list[dict[str, object]] = []
    if isinstance(manifest_data, dict) and isinstance(manifest_data.get("bundled_plugins"), list):
        bundled_plugins = [p for p in manifest_data["bundled_plugins"] if isinstance(p, dict)]

    cm_entry = next((p for p in bundled_plugins if p.get("id") == "com.crosspaste.mouse"), None)
    cm_version = (
        str(cm_entry.get("version") or "").strip()
        if cm_entry is not None
        else (bundled_crossmouse_version or "").strip()
    )
    if cm_version:
        license_lines = [
            "## Licensing & Bundled Plugins (AGPL-3.0 Section 5 Mere Aggregation)",
            "",
            "- **CrossPaste Desktop**: Free software licensed under **GNU AGPL-3.0-only** (`LICENSE`), built from the public `CrossPaste/crosspaste-desktop` source repository.",
            f"- **Bundled CrossMouse (`com.crosspaste.mouse` v`{cm_version}`)**: These official prebuilt packages (identical verified binaries mirrored from OSS to GitHub Releases) aggregate the independent proprietary commercial plugin **CrossMouse** (`LicenseRef-CrossMouse-Proprietary`, see `LICENSE-CrossMouse.txt` inside each package) strictly as **Mere Aggregation** under **GNU AGPL-3.0 Section 5**.",
            "- **Process isolation & defaults**: CrossMouse runs exclusively as a separate OS process communicating over CrossPaste's public `/plugin/v1` and stdin/stdout NDJSON plugin protocol. It ships **disabled by default** (zero background startup, zero OS permission prompts, and zero CrossMouse network requests until explicitly enabled in **Extensions → Plugins**), and you may turn it off at any time.",
            "- **Pure AGPL-3.0 builds**: Building CrossPaste Desktop from source omits CrossMouse by default and produces 100% pure AGPL-3.0 packages.",
        ]
        sections.append("\n".join(license_lines))

    verification_lines = [
        "## Verification",
        "",
        f"- Build version: `{full_version}` (`{channel}`)",
        "- Integrity: verify downloaded packages against `checksum.txt` (SHA-256); GitHub Release assets mirror the exact same verified artifacts published on OSS.",
    ]
    if isinstance(manifest_data, dict):
        platform_list = manifest_data.get("platforms") or []
        platforms = ", ".join(platform_list)
        release_files = manifest_data.get("release") or {}
        public_files = sorted(
            name
            for name in release_files
            if name != "checksum.txt"
            and not (exclude_store_packages and is_store_only_release_artifact(name))
        )
        artifact_count = len(public_files)
        if platforms:
            verification_lines.append(
                f"- Platforms included: `{platforms}` ({artifact_count} downloadable artifact(s) + `checksum.txt`)."
            )
        if exclude_store_packages and "windows" in platform_list:
            win_installers = [
                name
                for name in public_files
                if "windows" in name.lower() and name.lower().endswith((".exe", ".msi"))
            ]
            win_portables = [
                name
                for name in public_files
                if "windows" in name.lower() and name.lower().endswith(".zip")
            ]
            win_parts: list[str] = []
            if win_installers:
                listed_installers = ", ".join(f"`{name}`" for name in win_installers)
                win_parts.append(f"an installer ({listed_installers})")
            if win_portables:
                listed_portables = ", ".join(f"`{name}`" for name in win_portables)
                win_parts.append(f"a portable archive ({listed_portables})")
            if win_parts:
                verification_lines.append(
                    f"- Windows installation: use {' or '.join(win_parts)} from this release, "
                    "or install from the Microsoft Store."
                )
            else:
                verification_lines.append(
                    "- Windows installation: install from the Microsoft Store."
                )
    sections.append("\n".join(verification_lines))

    return "\n\n".join(sections).rstrip() + "\n"


def _parse_bool_arg(raw: str) -> bool:
    lowered = raw.strip().lower()
    if lowered in ("true", "1", "yes"):
        return True
    if lowered in ("false", "0", "no"):
        return False
    raise ValueError(f"Invalid boolean value '{raw}' (expected true or false).")


def cmd_plan_github_release(args: argparse.Namespace) -> int:
    plan = plan_github_release(
        full_version=args.full_version,
        channel=args.channel,
        tag=args.tag or "",
        title=args.title or "",
        draft=_parse_bool_arg(args.draft),
        confirm_production=args.confirm_production or "",
        bucket=args.bucket,
        public_origin=args.public_origin,
    )
    payload = {
        "channel": plan.oss.channel,
        "bucket": plan.oss.bucket,
        "full_version": plan.oss.full_version,
        "version": plan.version,
        "revision": str(plan.revision),
        "release_prefix": plan.oss.release_prefix,
        "staging_prefix": plan.oss.staging_prefix,
        "live_prefix": plan.oss.live_prefix,
        "download_base_url": plan.oss.download_base_url,
        "cdn_refresh_url": plan.oss.cdn_refresh_url,
        "tag": plan.tag,
        "title": plan.title,
        "prerelease": "true" if plan.prerelease else "false",
        "draft": "true" if plan.draft else "false",
        "require_all_platforms": "true" if plan.require_all_platforms else "false",
    }
    if args.format == "github-output":
        for key, value in payload.items():
            print(f"{key}={value}")
    else:
        print(json.dumps(payload, indent=2))
    return 0


def cmd_verify_release_downloads(args: argparse.Namespace) -> int:
    files = verify_release_downloads(
        release_dir=Path(args.release_dir),
        manifest_path=Path(args.manifest),
        expected_full_version=args.full_version,
        expected_channel=args.channel,
        expected_bucket=args.bucket,
        require_all_platforms=args.require_all_platforms,
        exclude_store_packages=args.exclude_store_packages,
        github_assets_dir=Path(args.github_assets_dir) if args.github_assets_dir else None,
        clean=args.clean,
    )
    if args.files_out:
        Path(args.files_out).write_text("".join(f"{name}\n" for name in files), encoding="utf-8")
    print(
        f"Verified {len(files)} downloaded release file(s) for {args.full_version} "
        f"(channel={args.channel})."
    )
    return 0


def cmd_render_release_notes(args: argparse.Namespace) -> int:
    rendered = render_github_release_notes(
        changelog_path=Path(args.changelog),
        version=args.version,
        full_version=args.full_version,
        channel=args.channel,
        prerelease=args.prerelease,
        manifest_path=Path(args.manifest) if args.manifest else None,
        bundled_crossmouse_version=args.bundled_crossmouse_version or None,
        exclude_store_packages=args.exclude_store_packages,
    )
    if args.output:
        Path(args.output).write_text(rendered, encoding="utf-8")
    else:
        sys.stdout.write(rendered)
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Assemble, verify, and resolve OSS staging/publish layouts for CrossPaste Desktop."
    )
    sub = parser.add_subparsers(dest="command", required=True)

    p_paths = sub.add_parser(
        "resolve-oss-paths", help="Resolve OSS release, staging, and live prefixes for a channel."
    )
    p_paths.add_argument("--channel", required=True, choices=CHANNELS)
    p_paths.add_argument("--full-version", required=True, help="Full version x.y.z.<revision>.")
    p_paths.add_argument("--bucket", default="crosspaste-desktop")
    p_paths.add_argument("--public-origin", default="https://oss.crosspaste.com")
    p_paths.add_argument("--format", choices=("json", "github-output"), default="json")
    p_paths.set_defaults(func=cmd_resolve_oss_paths)

    p_stage = sub.add_parser(
        "stage", help="Combine platform release bundles into release/ and site-staging/{packages,meta}."
    )
    p_stage.add_argument("--version", required=True, help="SemVer version (e.g. 3.0.0).")
    p_stage.add_argument("--revision", required=True, help="Canonical decimal revision 0..65535.")
    p_stage.add_argument("--cargo-toml", help="Optional Cargo.toml to enforce workspace version match.")
    p_stage.add_argument("--channel", default="native-preview", choices=CHANNELS)
    p_stage.add_argument("--bucket", default="crosspaste-desktop")
    p_stage.add_argument("--public-origin", default="https://oss.crosspaste.com")
    p_stage.add_argument("--macos-dir", help="Downloaded macOS release bundle directory.")
    p_stage.add_argument("--windows-dir", help="Downloaded Windows release bundle directory.")
    p_stage.add_argument("--linux-dir", help="Downloaded Linux release bundle directory.")
    p_stage.add_argument("--output-dir", required=True, help="Output directory for release/ and site-staging/.")
    p_stage.add_argument("--clean", action="store_true", help="Remove existing --output-dir before staging.")
    p_stage.add_argument(
        "--require-all-platforms",
        action="store_true",
        help="Fail unless macOS, Windows, and Linux bundles are all provided.",
    )
    p_stage.add_argument(
        "--skip-url-prefix-check",
        action="store_true",
        help="Skip verifying that appcast enclosure URLs start with the channel download_base_url.",
    )
    p_stage.set_defaults(func=cmd_stage)

    p_ver = sub.add_parser("verify-staging", help="Verify an assembled site-staging/ (and optional release/) tree.")
    p_ver.add_argument("--staging-dir", required=True, help="Path to site-staging directory.")
    p_ver.add_argument("--release-dir", help="Optional path to sibling release directory.")
    p_ver.add_argument("--version", help="Expected SemVer version.")
    p_ver.add_argument("--revision", help="Expected canonical decimal revision.")
    p_ver.add_argument("--channel", choices=CHANNELS, help="Expected release channel.")
    p_ver.add_argument("--require-all-platforms", action="store_true")
    p_ver.add_argument("--skip-url-prefix-check", action="store_true")
    p_ver.set_defaults(func=cmd_verify_staging)

    p_plan = sub.add_parser(
        "plan-package-sync",
        help="Split manifest packages/ entries into OSS server-side copies from release/ vs local uploads.",
    )
    p_plan.add_argument("--manifest", required=True, help="Path to staged site-staging/meta/manifest.json.")
    p_plan.add_argument(
        "--server-copy-out",
        required=True,
        help="Output TSV file (<release_basename>\\t<packages_relpath>) for OSS server-side copies.",
    )
    p_plan.add_argument(
        "--upload-out",
        required=True,
        help="Output newline-delimited file (<packages_relpath>) for local fallback uploads.",
    )
    p_plan.set_defaults(func=cmd_plan_package_sync)

    p_gh_plan = sub.add_parser(
        "plan-github-release",
        help="Validate inputs and resolve OSS paths, tag, and safety flags for GitHub Release publishing.",
    )
    p_gh_plan.add_argument("--full-version", required=True, help="Full version x.y.z.<revision>.")
    p_gh_plan.add_argument("--channel", required=True, choices=CHANNELS)
    p_gh_plan.add_argument("--tag", default="", help="Optional GitHub tag override (preview only).")
    p_gh_plan.add_argument("--title", default="", help="Optional release title override.")
    p_gh_plan.add_argument("--draft", default="true", help="Create as draft (true/false).")
    p_gh_plan.add_argument(
        "--confirm-production",
        default="",
        help="Must equal PUBLISH-GITHUB-RELEASE when --channel=production.",
    )
    p_gh_plan.add_argument("--bucket", default="crosspaste-desktop")
    p_gh_plan.add_argument("--public-origin", default="https://oss.crosspaste.com")
    p_gh_plan.add_argument("--format", choices=("json", "github-output"), default="json")
    p_gh_plan.set_defaults(func=cmd_plan_github_release)

    p_ver_dl = sub.add_parser(
        "verify-release-downloads",
        help="Verify OSS-downloaded release binaries against staged manifest.json and checksum.txt.",
    )
    p_ver_dl.add_argument("--release-dir", required=True, help="Directory of downloaded release files.")
    p_ver_dl.add_argument("--manifest", required=True, help="Path to staged meta/manifest.json.")
    p_ver_dl.add_argument("--full-version", required=True, help="Expected full version x.y.z.<revision>.")
    p_ver_dl.add_argument("--channel", required=True, choices=CHANNELS)
    p_ver_dl.add_argument("--bucket", help="Expected OSS bucket recorded in manifest.json.")
    p_ver_dl.add_argument("--require-all-platforms", action="store_true")
    p_ver_dl.add_argument(
        "--exclude-store-packages",
        action="store_true",
        help="Exclude unsigned Microsoft Store submission packages (*-store*.msix / *-store.msixbundle) from public GitHub Release assets.",
    )
    p_ver_dl.add_argument(
        "--github-assets-dir",
        help="Optional clean output directory populated with filtered GitHub Release assets and a matching checksum.txt.",
    )
    p_ver_dl.add_argument(
        "--clean",
        action="store_true",
        help="Remove an existing --github-assets-dir before staging filtered GitHub Release assets.",
    )
    p_ver_dl.add_argument("--files-out", help="Optional output file listing verified filenames (one per line).")
    p_ver_dl.set_defaults(func=cmd_verify_release_downloads)

    p_notes = sub.add_parser(
        "render-release-notes",
        help="Render GitHub Release markdown notes from CHANGELOG.md and optional manifest.json.",
    )
    p_notes.add_argument("--changelog", required=True, help="Path to CHANGELOG.md.")
    p_notes.add_argument("--version", required=True, help="SemVer version matching a '# [<ver>]' heading.")
    p_notes.add_argument("--full-version", required=True, help="Full version x.y.z.<revision>.")
    p_notes.add_argument("--channel", required=True, choices=CHANNELS)
    p_notes.add_argument("--prerelease", action="store_true")
    p_notes.add_argument("--manifest", help="Optional staged meta/manifest.json for platform/artifact summary.")
    p_notes.add_argument(
        "--bundled-crossmouse-version",
        help="Optional explicit CrossMouse version for AGPL Section 5 disclosure when --manifest is omitted.",
    )
    p_notes.add_argument(
        "--exclude-store-packages",
        action="store_true",
        help="Match GitHub Release asset filtering by excluding Store-only MSIX packages from the artifact count.",
    )
    p_notes.add_argument("--output", help="Optional output markdown path (prints to stdout if omitted).")
    p_notes.set_defaults(func=cmd_render_release_notes)

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        return args.func(args)
    except Exception as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
