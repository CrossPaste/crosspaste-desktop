#!/usr/bin/env python3
"""Optional build-time CrossMouse official plugin fetcher, verifier, and platform stager.

Public CrossPaste Desktop source builds NEVER invoke this tool by default and produce
100% pure AGPL-3.0 packages. Official build and release pipelines may explicitly opt in
by passing a local CrossMouse release directory (`--source-dir`), a GitHub release tag
(`--release-tag`), or an HTTPS release-manifest URL (`--manifest-url`).

Every injection fails closed on:
  - Missing or mismatched `SHA256SUMS.txt` entries (for both `release-manifest.json` and
    the target platform archive)
  - Size or SHA-256 mismatch on the downloaded/local archive
  - Unsafe archive entries (path traversal, absolute/drive paths, symlinks/hardlinks,
    special files, reserved Windows device names, or decompression bomb limits)
  - Incompatible `minAppVersion`, wrong `pluginId` / `runtime`, or version mismatch between
    `release-manifest.json` and the extracted plugin `manifest.json`
  - Binary architecture mismatch (Mach-O slices on macOS, PE COFF machine on Windows,
    ELF e_machine on Linux) or missing executable permissions
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import plistlib
import re
import shutil
import stat
import struct
import subprocess
import sys
import tarfile
import tempfile
import urllib.error
import urllib.parse
import urllib.request
import zipfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any

CROSSMOUSE_PLUGIN_ID = "com.crosspaste.mouse"
CROSSMOUSE_DISPLAY_NAME = "CrossMouse"
CROSSMOUSE_LICENSE_SPDX = "LicenseRef-CrossMouse-Proprietary"
DEFAULT_CROSSMOUSE_REPO = "CrossPaste/crossmouse"
LICENSE_FILE_NAME = "LICENSE-CrossMouse.txt"
MACOS_HELPER_APP_NAME = "CrossMouse.app"
MACOS_BUNDLED_COMMAND = ["../../../Helpers/CrossMouse.app/Contents/MacOS/crossmouse"]
WINDOWS_BUNDLED_COMMAND = ["./crossmouse.exe"]
LINUX_BUNDLED_COMMAND = ["./crossmouse"]

MAX_MANIFEST_BYTES = 1 * 1024 * 1024
MAX_ARCHIVE_COMPRESSED_BYTES = 256 * 1024 * 1024
MAX_ARCHIVE_ENTRY_BYTES = 256 * 1024 * 1024
MAX_ARCHIVE_TOTAL_BYTES = 512 * 1024 * 1024
MAX_ARCHIVE_ENTRIES = 4096
MAX_ARCHIVE_PATH_DEPTH = 32

SEMVER_RE = re.compile(
    r"^(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)"
    r"(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$"
)
SHA256_LINE_RE = re.compile(r"^([0-9a-fA-F]{64})\s+\*?(.+)$")
REPO_RE = re.compile(r"^[A-Za-z0-9._-]+/[A-Za-z0-9._-]+$")
TAG_RE = re.compile(r"^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$")
WINDOWS_RESERVED_NAMES = frozenset(
    {
        "CON",
        "PRN",
        "AUX",
        "NUL",
        *(f"COM{i}" for i in range(1, 10)),
        *(f"LPT{i}" for i in range(1, 10)),
    }
)

# Mach-O constants
MACHO_FAT_MAGIC = 0xCAFEBABE
MACHO_FAT_CIGAM = 0xBEBAFECA
MACHO_FAT_MAGIC_64 = 0xCAFEBABF
MACHO_FAT_CIGAM_64 = 0xBFBAFECA
MACHO_MH_MAGIC_64 = 0xFEEDFACF
MACHO_MH_CIGAM_64 = 0xCFFAEDFE
MACHO_CPU_TYPE_X86_64 = 0x01000007
MACHO_CPU_TYPE_ARM64 = 0x0100000C

# PE COFF machine constants
PE_MACHINE_AMD64 = 0x8664
PE_MACHINE_ARM64 = 0xAA64

# ELF machine constants
ELF_MACHINE_X86_64 = 62
ELF_MACHINE_AARCH64 = 183


@dataclass(frozen=True)
class SemVer:
    major: int
    minor: int
    patch: int
    prerelease: tuple[str, ...]

    def sort_key(self) -> tuple[int, int, int, int, tuple[tuple[int, int | str], ...]]:
        # Stable release (no prerelease) sorts higher than any prerelease of the same core version.
        if not self.prerelease:
            return (self.major, self.minor, self.patch, 1, ())
        parts: list[tuple[int, int | str]] = []
        for ident in self.prerelease:
            if ident.isdigit():
                parts.append((0, int(ident)))
            else:
                parts.append((1, ident))
        return (self.major, self.minor, self.patch, 0, tuple(parts))


def parse_semver(raw: str) -> SemVer:
    value = raw.strip()
    match = SEMVER_RE.match(value)
    if not match:
        raise ValueError(f"Invalid SemVer '{raw}'.")
    prerelease_raw = match.group(4)
    prerelease = tuple(prerelease_raw.split(".")) if prerelease_raw else ()
    if any(not part for part in prerelease):
        raise ValueError(f"Invalid SemVer prerelease identifier in '{raw}'.")
    return SemVer(
        major=int(match.group(1)),
        minor=int(match.group(2)),
        patch=int(match.group(3)),
        prerelease=prerelease,
    )


def semver_gte(actual: str, minimum: str) -> bool:
    return parse_semver(actual).sort_key() >= parse_semver(minimum).sort_key()


def normalize_platform(raw: str) -> str:
    value = raw.strip().lower()
    if value in ("macos", "darwin", "osx"):
        return "macos"
    if value in ("windows", "win", "win32"):
        return "windows"
    if value == "linux":
        return "linux"
    raise ValueError(f"Unsupported platform '{raw}' (expected macos, windows, or linux).")


def normalize_target_arches(platform: str, raw_arch: str) -> list[str]:
    value = raw_arch.strip().lower()
    if value == "universal":
        if platform != "macos":
            raise ValueError(f"'universal' architecture is only valid for macOS (got platform={platform}).")
        return ["arm64", "x64"]
    if value in ("x64", "x86_64", "amd64"):
        return ["x64"]
    if value in ("arm64", "aarch64"):
        return ["arm64"]
    raise ValueError(f"Unsupported architecture '{raw_arch}' for platform '{platform}'.")


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def parse_sha256sums(text: str) -> dict[str, str]:
    entries: dict[str, str] = {}
    for line_no, raw_line in enumerate(text.splitlines(), start=1):
        stripped = raw_line.strip()
        if not stripped or stripped.startswith("#"):
            continue
        match = SHA256_LINE_RE.match(stripped)
        if not match:
            raise ValueError(f"Malformed SHA256SUMS.txt line {line_no}: {raw_line!r}")
        digest = match.group(1).lower()
        filename = match.group(2).strip()
        if (
            not filename
            or "/" in filename
            or "\\" in filename
            or filename in (".", "..")
        ):
            raise ValueError(f"Unsafe filename {filename!r} in SHA256SUMS.txt line {line_no}.")
        existing = entries.get(filename)
        if existing is not None and existing != digest:
            raise ValueError(f"Conflicting duplicate SHA256SUMS.txt entry for {filename!r}.")
        entries[filename] = digest
    if not entries:
        raise ValueError("SHA256SUMS.txt is empty.")
    return entries


def validate_http_url(url: str, *, allow_http: bool = False) -> urllib.parse.ParseResult:
    parsed = urllib.parse.urlparse(url.strip())
    if parsed.scheme == "https":
        if not parsed.netloc:
            raise ValueError(f"Invalid HTTPS URL (missing host): {url!r}")
        return parsed
    if parsed.scheme == "http" and allow_http:
        host = (parsed.hostname or "").lower()
        if host not in ("127.0.0.1", "localhost", "::1"):
            raise ValueError(
                f"Plain HTTP URL is only permitted for loopback testing (got host={host!r}): {url!r}"
            )
        return parsed
    raise ValueError(f"Refusing non-HTTPS URL: {url!r}")


class _StripAuthOnCrossHostRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        redirected = super().redirect_request(req, fp, code, msg, headers, newurl)
        if redirected is None:
            return None
        old_host = urllib.parse.urlparse(req.full_url).netloc.lower()
        new_host = urllib.parse.urlparse(redirected.full_url).netloc.lower()
        if old_host != new_host:
            for key in list(redirected.headers.keys()):
                if key.lower() == "authorization":
                    del redirected.headers[key]
            for key in list(redirected.unredirected_hdrs.keys()):
                if key.lower() == "authorization":
                    del redirected.unredirected_hdrs[key]
        return redirected


def _build_opener() -> urllib.request.OpenerDirector:
    return urllib.request.build_opener(_StripAuthOnCrossHostRedirect())


def _http_download_bytes(
    url: str,
    *,
    max_bytes: int,
    headers: dict[str, str] | None = None,
    allow_http: bool = False,
    timeout: int = 60,
) -> bytes:
    validate_http_url(url, allow_http=allow_http)
    req_headers = {"User-Agent": "CrossPaste-Release-Bundler/1.0"}
    if headers:
        req_headers.update(headers)
    req = urllib.request.Request(url, headers=req_headers)
    opener = _build_opener()
    with opener.open(req, timeout=timeout) as resp:
        final_url = resp.geturl()
        validate_http_url(final_url, allow_http=allow_http)
        chunks: list[bytes] = []
        total = 0
        while True:
            chunk = resp.read(64 * 1024)
            if not chunk:
                break
            total += len(chunk)
            if total > max_bytes:
                raise ValueError(f"Response from {url} exceeded maximum size limit ({max_bytes} bytes).")
            chunks.append(chunk)
        return b"".join(chunks)


def _http_download_file(
    url: str,
    dest: Path,
    *,
    max_bytes: int,
    headers: dict[str, str] | None = None,
    allow_http: bool = False,
    timeout: int = 300,
) -> None:
    validate_http_url(url, allow_http=allow_http)
    req_headers = {"User-Agent": "CrossPaste-Release-Bundler/1.0"}
    if headers:
        req_headers.update(headers)
    req = urllib.request.Request(url, headers=req_headers)
    opener = _build_opener()
    dest.parent.mkdir(parents=True, exist_ok=True)
    with opener.open(req, timeout=timeout) as resp:
        final_url = resp.geturl()
        validate_http_url(final_url, allow_http=allow_http)
        total = 0
        with dest.open("wb") as out_fh:
            while True:
                chunk = resp.read(256 * 1024)
                if not chunk:
                    break
                total += len(chunk)
                if total > max_bytes:
                    raise ValueError(
                        f"Download from {url} exceeded maximum archive limit ({max_bytes} bytes)."
                    )
                out_fh.write(chunk)


def _resolve_github_token(explicit_env: str | None = None) -> str | None:
    candidates = []
    if explicit_env:
        candidates.append(explicit_env)
    candidates.extend(
        [
            "CROSSMOUSE_GITHUB_TOKEN",
            "CROSSMOUSE_RELEASE_TOKEN",
            "RELEASE_TOKEN",
            "GH_TOKEN",
        ]
    )
    for var_name in candidates:
        val = (os.environ.get(var_name) or "").strip()
        if val:
            return val
    # Convenience fallback for local developers already authenticated via `gh auth login`.
    if shutil.which("gh"):
        try:
            proc = subprocess.run(
                ["gh", "auth", "token"],
                stdout=subprocess.PIPE,
                stderr=subprocess.DEVNULL,
                text=True,
                timeout=10,
                check=False,
            )
            if proc.returncode == 0 and proc.stdout.strip():
                return proc.stdout.strip()
        except Exception:
            pass
    return None


def _validate_archive_entry_path(raw_name: str) -> list[str]:
    if not raw_name or "\x00" in raw_name:
        raise ValueError(f"Archive contains empty or NUL-bearing entry path: {raw_name!r}")
    if "\\" in raw_name:
        raise ValueError(f"Archive contains Windows backslash path separator: {raw_name!r}")
    if raw_name.startswith("/"):
        raise ValueError(f"Archive contains absolute entry path: {raw_name!r}")
    if re.match(r"^[A-Za-z]:", raw_name):
        raise ValueError(f"Archive contains drive-qualified path: {raw_name!r}")
    trimmed = raw_name.rstrip("/")
    if not trimmed:
        return []
    segments: list[str] = []
    for seg in trimmed.split("/"):
        if not seg or seg == ".":
            continue
        if seg == "..":
            raise ValueError(f"Archive contains path traversal entry: {raw_name!r}")
        if any(ord(ch) < 32 for ch in seg):
            raise ValueError(f"Archive contains control character in entry path: {raw_name!r}")
        stem = seg.split(".", 1)[0].upper()
        if stem in WINDOWS_RESERVED_NAMES:
            raise ValueError(f"Archive contains Windows reserved device name in entry: {raw_name!r}")
        segments.append(seg)
    if len(segments) > MAX_ARCHIVE_PATH_DEPTH:
        raise ValueError(
            f"Archive entry nesting depth ({len(segments)}) exceeds limit ({MAX_ARCHIVE_PATH_DEPTH}): {raw_name!r}"
        )
    return segments


def extract_archive_safely(archive_path: Path, archive_format: str, dest_dir: Path) -> None:
    if dest_dir.exists():
        shutil.rmtree(dest_dir)
    dest_dir.mkdir(parents=True, exist_ok=True)
    resolved_dest = dest_dir.resolve()

    entry_count = 0
    total_bytes = 0

    def _ensure_within_dest(segments: list[str]) -> Path:
        target = resolved_dest.joinpath(*segments)
        try:
            target.relative_to(resolved_dest)
        except ValueError as exc:
            raise ValueError(f"Extracted path escapes destination directory: {target}") from exc
        # Reject any pre-existing symlink ancestor.
        cur = resolved_dest
        for seg in segments[:-1]:
            cur = cur / seg
            if cur.is_symlink():
                raise ValueError(f"Symlink ancestor detected during extraction: {cur}")
        return target

    if archive_format == "zip":
        try:
            zf = zipfile.ZipFile(archive_path, "r")
        except zipfile.BadZipFile as exc:
            raise ValueError(f"Corrupt ZIP archive '{archive_path.name}': {exc}") from exc
        with zf:
            for info in zf.infolist():
                entry_count += 1
                if entry_count > MAX_ARCHIVE_ENTRIES:
                    raise ValueError(
                        f"Archive '{archive_path.name}' exceeds maximum entry count ({MAX_ARCHIVE_ENTRIES})."
                    )
                unix_mode = info.external_attr >> 16
                file_type = stat.S_IFMT(unix_mode)
                if file_type != 0 and file_type not in (stat.S_IFREG, stat.S_IFDIR):
                    raise ValueError(
                        f"Archive '{archive_path.name}' contains forbidden non-regular entry '{info.filename}' (mode={oct(unix_mode)})."
                    )
                segments = _validate_archive_entry_path(info.filename)
                if not segments:
                    continue
                target = _ensure_within_dest(segments)
                if info.is_dir() or info.filename.endswith("/"):
                    target.mkdir(parents=True, exist_ok=True)
                    continue
                target.parent.mkdir(parents=True, exist_ok=True)
                entry_bytes = 0
                with zf.open(info, "r") as src, target.open("wb") as dst:
                    while True:
                        chunk = src.read(64 * 1024)
                        if not chunk:
                            break
                        entry_bytes += len(chunk)
                        total_bytes += len(chunk)
                        if entry_bytes > MAX_ARCHIVE_ENTRY_BYTES:
                            raise ValueError(
                                f"Archive entry '{info.filename}' exceeds single-entry byte limit."
                            )
                        if total_bytes > MAX_ARCHIVE_TOTAL_BYTES:
                            raise ValueError(
                                f"Archive '{archive_path.name}' exceeds total uncompressed byte limit."
                            )
                        dst.write(chunk)
                if os.name != "nt":
                    is_exec = bool(unix_mode & 0o111)
                    os.chmod(target, 0o755 if is_exec else 0o644)
    elif archive_format == "tar.gz":
        try:
            tf = tarfile.open(archive_path, mode="r:gz")
        except tarfile.TarError as exc:
            raise ValueError(f"Corrupt tar.gz archive '{archive_path.name}': {exc}") from exc
        with tf:
            for member in tf:
                entry_count += 1
                if entry_count > MAX_ARCHIVE_ENTRIES:
                    raise ValueError(
                        f"Archive '{archive_path.name}' exceeds maximum entry count ({MAX_ARCHIVE_ENTRIES})."
                    )
                if not (member.isreg() or member.isdir()):
                    raise ValueError(
                        f"Archive '{archive_path.name}' contains forbidden non-regular member '{member.name}' (type={member.type!r})."
                    )
                segments = _validate_archive_entry_path(member.name)
                if not segments:
                    continue
                target = _ensure_within_dest(segments)
                if member.isdir():
                    target.mkdir(parents=True, exist_ok=True)
                    continue
                target.parent.mkdir(parents=True, exist_ok=True)
                extracted = tf.extractfile(member)
                if extracted is None:
                    raise ValueError(f"Failed to read regular tar member '{member.name}'.")
                entry_bytes = 0
                with extracted, target.open("wb") as dst:
                    while True:
                        chunk = extracted.read(64 * 1024)
                        if not chunk:
                            break
                        entry_bytes += len(chunk)
                        total_bytes += len(chunk)
                        if entry_bytes > MAX_ARCHIVE_ENTRY_BYTES:
                            raise ValueError(
                                f"Archive entry '{member.name}' exceeds single-entry byte limit."
                            )
                        if total_bytes > MAX_ARCHIVE_TOTAL_BYTES:
                            raise ValueError(
                                f"Archive '{archive_path.name}' exceeds total uncompressed byte limit."
                            )
                        dst.write(chunk)
                if os.name != "nt":
                    is_exec = bool(member.mode & 0o111)
                    os.chmod(target, 0o755 if is_exec else 0o644)
    else:
        raise ValueError(f"Unsupported archive format: {archive_format!r}")


def inspect_macho_arches(path: Path) -> set[str]:
    """Parse Mach-O thin/universal headers and return normalized arch tags ('arm64', 'x64')."""
    with path.open("rb") as fh:
        header = fh.read(16)
        if len(header) < 8:
            raise ValueError(f"Mach-O binary '{path}' is truncated.")
        magic_be = struct.unpack(">I", header[:4])[0]
        arches: set[str] = set()

        def _map_cpu(cpu_type: int) -> None:
            if cpu_type == MACHO_CPU_TYPE_ARM64:
                arches.add("arm64")
            elif cpu_type == MACHO_CPU_TYPE_X86_64:
                arches.add("x64")

        if magic_be in (MACHO_FAT_MAGIC, MACHO_FAT_MAGIC_64):
            nfat = struct.unpack(">I", header[4:8])[0]
            if nfat == 0 or nfat > 16:
                raise ValueError(f"Mach-O universal binary '{path}' has invalid slice count {nfat}.")
            entry_size = 20 if magic_be == MACHO_FAT_MAGIC else 32
            fh.seek(8)
            for _ in range(nfat):
                entry = fh.read(entry_size)
                if len(entry) < 4:
                    raise ValueError(f"Mach-O universal binary '{path}' has truncated fat_arch header.")
                cpu_type = struct.unpack(">I", entry[:4])[0]
                _map_cpu(cpu_type)
        elif magic_be == MACHO_MH_CIGAM_64:
            # Little-endian 64-bit Mach-O (`0xCFFAEDFE` in big-endian byte order == `0xFEEDFACF` LE).
            cpu_type = struct.unpack("<I", header[4:8])[0]
            _map_cpu(cpu_type)
        elif magic_be == MACHO_MH_MAGIC_64:
            cpu_type = struct.unpack(">I", header[4:8])[0]
            _map_cpu(cpu_type)
        else:
            raise ValueError(f"'{path}' is not a valid 64-bit or universal Mach-O binary (magic=0x{magic_be:08x}).")

    if not arches:
        raise ValueError(f"Mach-O binary '{path}' contains no supported arm64/x64 slices.")
    return arches


def inspect_pe_arch(path: Path) -> str:
    """Parse Windows PE COFF machine header and return normalized arch ('x64' or 'arm64')."""
    with path.open("rb") as fh:
        dos = fh.read(64)
        if len(dos) < 64 or dos[:2] != b"MZ":
            raise ValueError(f"'{path}' is not a valid Windows PE binary (missing MZ header).")
        pe_offset = struct.unpack("<I", dos[60:64])[0]
        fh.seek(pe_offset)
        pe_hdr = fh.read(6)
        if len(pe_hdr) < 6 or pe_hdr[:4] != b"PE\x00\x00":
            raise ValueError(f"'{path}' is not a valid Windows PE binary (missing PE signature).")
        machine = struct.unpack("<H", pe_hdr[4:6])[0]
    if machine == PE_MACHINE_AMD64:
        return "x64"
    if machine == PE_MACHINE_ARM64:
        return "arm64"
    raise ValueError(f"Windows PE binary '{path}' has unsupported COFF machine 0x{machine:04x}.")


def inspect_elf_arch(path: Path) -> str:
    """Parse Linux 64-bit ELF header and return normalized arch ('x64' or 'arm64')."""
    with path.open("rb") as fh:
        hdr = fh.read(20)
    if len(hdr) < 20 or hdr[:4] != b"\x7fELF":
        raise ValueError(f"'{path}' is not a valid Linux ELF binary.")
    ei_class = hdr[4]
    ei_data = hdr[5]
    if ei_class != 2:
        raise ValueError(f"Linux ELF binary '{path}' is not 64-bit (EI_CLASS={ei_class}).")
    if ei_data == 1:
        e_machine = struct.unpack("<H", hdr[18:20])[0]
    elif ei_data == 2:
        e_machine = struct.unpack(">H", hdr[18:20])[0]
    else:
        raise ValueError(f"Linux ELF binary '{path}' has invalid EI_DATA={ei_data}.")
    if e_machine == ELF_MACHINE_X86_64:
        return "x64"
    if e_machine == ELF_MACHINE_AARCH64:
        return "arm64"
    raise ValueError(f"Linux ELF binary '{path}' has unsupported e_machine={e_machine}.")


def render_crossmouse_license_text(
    *,
    version: str,
    plugin_id: str = CROSSMOUSE_PLUGIN_ID,
) -> str:
    """Render AGPL-3.0 Section 5 Mere Aggregation and CrossMouse proprietary license disclosure."""
    return (
        "CrossMouse Bundled Plugin License Notice (AGPL-3.0 Section 5 Mere Aggregation)\n"
        "=============================================================================\n"
        "\n"
        "1. CrossPaste Desktop (GNU AGPL-3.0-only)\n"
        "   CrossPaste Desktop itself is free software licensed under the GNU Affero\n"
        "   General Public License v3.0 (AGPL-3.0-only). See the accompanying LICENSE\n"
        "   file for the full AGPL-3.0 text. The complete open-source repository is\n"
        "   available at:\n"
        "     https://github.com/CrossPaste/crosspaste-desktop\n"
        "\n"
        "2. CrossMouse Independent Plugin (Proprietary Commercial Software)\n"
        f"   This official prebuilt distribution package aggregates CrossMouse\n"
        f"   ({plugin_id}, version {version}), a separate and independent proprietary\n"
        "   commercial software program owned by Shenzhen Compile Future Technology Co., Ltd\n"
        f"   ({CROSSMOUSE_LICENSE_SPDX}).\n"
        "\n"
        "   CrossMouse is NOT licensed under GNU AGPL-3.0. All rights in CrossMouse are\n"
        "   reserved except as expressly granted under the CrossMouse commercial license\n"
        "   terms published at:\n"
        "     https://crosspaste.com/crossmouse\n"
        "     https://crosspaste.com/terms\n"
        "\n"
        "3. Mere Aggregation Under GNU AGPL-3.0 Section 5\n"
        "   CrossMouse is included alongside CrossPaste Desktop solely as mere aggregation\n"
        "   on a single distribution medium:\n"
        "   - CrossMouse runs strictly as a separate operating-system process and\n"
        "     communicates with CrossPaste Desktop only over CrossPaste's public,\n"
        "     general-purpose stdin/stdout NDJSON and /plugin/v1 plugin protocol.\n"
        "   - CrossMouse is never linked into CrossPaste Desktop binaries and does not\n"
        "     share internal memory or data structures with CrossPaste Desktop.\n"
        "\n"
        "4. Disabled by Default & Pure AGPL-3.0 Build Option\n"
        "   - CrossMouse is shipped DISABLED by default (no background process launch,\n"
        "     no OS accessibility/input permission prompts, and no CrossMouse network\n"
        "     requests until you explicitly enable it in Extensions -> Plugins).\n"
        "   - You may leave CrossMouse disabled or turn it off at any time in\n"
        "     Extensions -> Plugins.\n"
        "   - You may build a 100% pure AGPL-3.0 CrossPaste Desktop package with zero\n"
        "     proprietary plugins directly from the public source repository; default\n"
        "     build scripts omit CrossMouse unless explicitly requested.\n"
    )


def render_deb_copyright_appendix(*, version: str) -> str:
    """Render Debian copyright appendix documenting aggregated CrossMouse binaries."""
    return (
        "\n"
        "-------------------------------------------------------------------------------\n"
        "Aggregated Separate Component: CrossMouse (GNU AGPL-3.0 Section 5 Mere Aggregation)\n"
        "-------------------------------------------------------------------------------\n"
        "Files: usr/lib/crosspaste/plugins/com.crosspaste.mouse/*\n"
        "Copyright: Shenzhen Compile Future Technology Co., Ltd\n"
        f"Version: {version}\n"
        f"License: {CROSSMOUSE_LICENSE_SPDX}\n"
        " CrossPaste Desktop is licensed under GNU AGPL-3.0-only (see above).\n"
        " This official package also aggregates the independent proprietary commercial\n"
        " plugin program CrossMouse (com.crosspaste.mouse) under GNU AGPL-3.0 Section 5\n"
        " Mere Aggregation. CrossMouse runs as a separate process over the public\n"
        " CrossPaste plugin protocol, is disabled by default, can be disabled at any\n"
        " time, and is excluded by default when building CrossPaste Desktop from source.\n"
        " See /usr/share/doc/crosspaste/LICENSE-CrossMouse.txt for the complete notice.\n"
    )


def verify_license_text(text: str) -> None:
    required_phrases = (
        "AGPL-3.0",
        "Section 5",
        "CrossMouse",
        "com.crosspaste.mouse",
        "proprietary",
        "DISABLED by default",
    )
    lowered = text.lower()
    for phrase in required_phrases:
        if phrase.lower() not in lowered:
            raise ValueError(f"{LICENSE_FILE_NAME} is missing required disclosure phrase: {phrase!r}")


def _validate_release_manifest(
    *,
    manifest_bytes: bytes,
    sums: dict[str, str],
    app_version: str,
    platform: str,
    target_arches: list[str],
    require_signed: bool = False,
    require_notarized: bool = False,
) -> tuple[dict[str, Any], dict[str, Any]]:
    # 1. Cross-verify release-manifest.json raw bytes against SHA256SUMS.txt.
    expected_manifest_sha = sums.get("release-manifest.json")
    if not expected_manifest_sha:
        raise ValueError("SHA256SUMS.txt is missing required entry for 'release-manifest.json'.")
    actual_manifest_sha = sha256_bytes(manifest_bytes)
    if actual_manifest_sha != expected_manifest_sha:
        raise ValueError(
            f"SHA256SUMS.txt mismatch for release-manifest.json: "
            f"expected {expected_manifest_sha}, got {actual_manifest_sha}."
        )

    try:
        doc = json.loads(manifest_bytes.decode("utf-8"))
    except Exception as exc:
        raise ValueError(f"Failed to parse release-manifest.json: {exc}") from exc

    if not isinstance(doc, dict):
        raise ValueError("release-manifest.json root must be a JSON object.")
    if doc.get("schemaVersion") != 1:
        raise ValueError(f"Unsupported release-manifest.json schemaVersion: {doc.get('schemaVersion')!r}")
    if doc.get("pluginId") != CROSSMOUSE_PLUGIN_ID:
        raise ValueError(
            f"Unexpected release-manifest.json pluginId {doc.get('pluginId')!r} (expected {CROSSMOUSE_PLUGIN_ID!r})."
        )
    if doc.get("runtime") != "service":
        raise ValueError(f"Unexpected release-manifest.json runtime {doc.get('runtime')!r} (expected 'service').")
    version = str(doc.get("version") or "").strip()
    parse_semver(version)

    min_app_version = str(doc.get("minAppVersion") or "").strip()
    if min_app_version:
        if not semver_gte(app_version, min_app_version):
            raise ValueError(
                f"CrossPaste Desktop version {app_version} does not satisfy CrossMouse "
                f"release-manifest.json minAppVersion {min_app_version}."
            )

    checksums_file = str(doc.get("checksumsFile") or "").strip()
    if checksums_file and checksums_file != "SHA256SUMS.txt":
        raise ValueError(f"Unsupported checksumsFile {checksums_file!r} (expected 'SHA256SUMS.txt').")

    artifacts = doc.get("artifacts")
    if not isinstance(artifacts, list) or not artifacts:
        raise ValueError("release-manifest.json contains no artifacts.")

    required_set = set(target_arches)
    matches: list[dict[str, Any]] = []
    for art in artifacts:
        if not isinstance(art, dict):
            continue
        if str(art.get("os") or "").strip().lower() != platform:
            continue
        art_arches = art.get("arch")
        if not isinstance(art_arches, list):
            continue
        norm_art_arches = {str(a).strip().lower() for a in art_arches}
        if required_set.issubset(norm_art_arches):
            matches.append(art)

    if not matches:
        raise ValueError(
            f"No CrossMouse release artifact matches platform={platform!r}, arch={target_arches!r}."
        )
    # Prefer exact arch match if multiple candidates exist (e.g. single-arch vs universal).
    matches.sort(key=lambda a: (len(a.get("arch") or []), str(a.get("filename") or "")))
    selected = matches[0]

    filename = str(selected.get("filename") or "").strip()
    if not filename or "/" in filename or "\\" in filename or filename in (".", ".."):
        raise ValueError(f"Unsafe artifact filename in release-manifest.json: {filename!r}")
    art_sha = str(selected.get("sha256") or "").strip().lower()
    if not re.fullmatch(r"[0-9a-f]{64}", art_sha):
        raise ValueError(f"Invalid artifact sha256 in release-manifest.json for '{filename}': {art_sha!r}")
    sums_art_sha = sums.get(filename)
    if not sums_art_sha:
        raise ValueError(f"SHA256SUMS.txt is missing required entry for artifact '{filename}'.")
    if sums_art_sha != art_sha:
        raise ValueError(
            f"SHA256SUMS.txt disagrees with release-manifest.json for '{filename}': "
            f"sums={sums_art_sha}, manifest={art_sha}."
        )

    size_bytes = selected.get("sizeBytes")
    if not isinstance(size_bytes, int) or size_bytes <= 0 or size_bytes > MAX_ARCHIVE_COMPRESSED_BYTES:
        raise ValueError(f"Invalid sizeBytes for artifact '{filename}': {size_bytes!r}")

    archive_format = str(selected.get("archiveFormat") or "").strip().lower()
    if archive_format not in ("zip", "tar.gz"):
        raise ValueError(f"Unsupported archiveFormat for '{filename}': {archive_format!r}")

    if require_signed and selected.get("signed") is not True:
        raise ValueError(f"CrossMouse artifact '{filename}' is not marked signed=true in release-manifest.json.")
    if require_notarized and selected.get("notarized") is not True:
        raise ValueError(f"CrossMouse artifact '{filename}' is not marked notarized=true in release-manifest.json.")

    return doc, selected


def _validate_inner_manifest(
    *,
    manifest_data: dict[str, Any],
    release_doc: dict[str, Any],
    artifact: dict[str, Any],
    app_version: str,
    platform: str,
    target_arches: list[str],
) -> None:
    if manifest_data.get("id") != CROSSMOUSE_PLUGIN_ID:
        raise ValueError(
            f"Extracted manifest.json id {manifest_data.get('id')!r} != {CROSSMOUSE_PLUGIN_ID!r}."
        )
    if manifest_data.get("version") != release_doc.get("version"):
        raise ValueError(
            f"Extracted manifest.json version {manifest_data.get('version')!r} "
            f"!= release-manifest.json version {release_doc.get('version')!r}."
        )
    if manifest_data.get("runtime") != "service":
        raise ValueError(
            f"Extracted manifest.json runtime {manifest_data.get('runtime')!r} != 'service'."
        )

    min_app = str(manifest_data.get("minAppVersion") or "").strip()
    if min_app:
        if not semver_gte(app_version, min_app):
            raise ValueError(
                f"CrossPaste Desktop version {app_version} does not satisfy extracted "
                f"manifest.json minAppVersion {min_app}."
            )
    rel_min = str(release_doc.get("minAppVersion") or "").strip()
    if rel_min and min_app and rel_min != min_app:
        raise ValueError(
            f"Extracted manifest.json minAppVersion ({min_app}) != release-manifest.json ({rel_min})."
        )

    platforms = manifest_data.get("platforms")
    if not isinstance(platforms, dict) or not isinstance(platforms.get(platform), dict):
        raise ValueError(f"Extracted manifest.json missing platforms.{platform} entry.")
    plat_cfg = platforms[platform]

    plat_arches = plat_cfg.get("arch")
    if isinstance(plat_arches, list):
        norm_plat_arches = {str(a).strip().lower() for a in plat_arches}
        if not set(target_arches).issubset(norm_plat_arches):
            raise ValueError(
                f"Extracted manifest.json platforms.{platform}.arch {sorted(norm_plat_arches)} "
                f"does not cover target arch(es) {target_arches}."
            )

    cmd = plat_cfg.get("command")
    art_cmd = artifact.get("command")
    if not isinstance(cmd, list) or not cmd or not all(isinstance(c, str) and c for c in cmd):
        raise ValueError(f"Extracted manifest.json has invalid platforms.{platform}.command: {cmd!r}")
    if isinstance(art_cmd, list) and art_cmd and cmd != art_cmd:
        raise ValueError(
            f"Extracted manifest.json platforms.{platform}.command {cmd!r} "
            f"!= release-manifest.json artifact command {art_cmd!r}."
        )


def _fetch_from_github_release(
    *,
    repo: str,
    tag: str,
    app_version: str,
    platform: str,
    target_arches: list[str],
    require_signed: bool,
    require_notarized: bool,
    work_dir: Path,
    github_token_env: str | None = None,
) -> tuple[dict[str, Any], dict[str, Any], Path]:
    if not REPO_RE.fullmatch(repo.strip()):
        raise ValueError(f"Invalid GitHub repository '{repo}' (expected owner/name).")
    if not TAG_RE.fullmatch(tag.strip()) or ".." in tag:
        raise ValueError(f"Invalid CrossMouse release tag '{tag}'.")

    token = _resolve_github_token(github_token_env)
    api_headers = {
        "Accept": "application/vnd.github+json",
        "X-GitHub-Api-Version": "2022-11-28",
    }
    if token:
        api_headers["Authorization"] = f"Bearer {token}"

    release_url = f"https://api.github.com/repos/{repo}/releases/tags/{urllib.parse.quote(tag, safe='')}"
    try:
        release_bytes = _http_download_bytes(release_url, max_bytes=MAX_MANIFEST_BYTES, headers=api_headers)
    except urllib.error.HTTPError as exc:
        hint = ""
        if exc.code in (401, 403, 404) and not token:
            hint = (
                " (CrossPaste/crossmouse is private; set CROSSMOUSE_GITHUB_TOKEN, "
                "CROSSMOUSE_RELEASE_TOKEN, RELEASE_TOKEN, or GH_TOKEN)"
            )
        raise RuntimeError(
            f"Failed to query GitHub Release '{repo}@{tag}': HTTP {exc.code}{hint}"
        ) from exc

    release_info = json.loads(release_bytes.decode("utf-8"))
    assets_by_name: dict[str, dict[str, Any]] = {}
    for asset in release_info.get("assets") or []:
        name = str(asset.get("name") or "")
        if name:
            assets_by_name[name] = asset

    for req_name in ("release-manifest.json", "SHA256SUMS.txt"):
        if req_name not in assets_by_name:
            raise ValueError(f"GitHub Release '{repo}@{tag}' is missing required asset '{req_name}'.")

    def _download_asset_bytes(name: str, limit: int) -> bytes:
        asset = assets_by_name[name]
        if token and asset.get("url"):
            dl_headers = {
                "Accept": "application/octet-stream",
                "Authorization": f"Bearer {token}",
                "X-GitHub-Api-Version": "2022-11-28",
            }
            return _http_download_bytes(str(asset["url"]), max_bytes=limit, headers=dl_headers)
        return _http_download_bytes(str(asset["browser_download_url"]), max_bytes=limit)

    def _download_asset_file(name: str, dest: Path, limit: int) -> None:
        asset = assets_by_name[name]
        if token and asset.get("url"):
            dl_headers = {
                "Accept": "application/octet-stream",
                "Authorization": f"Bearer {token}",
                "X-GitHub-Api-Version": "2022-11-28",
            }
            _http_download_file(str(asset["url"]), dest, max_bytes=limit, headers=dl_headers)
        else:
            _http_download_file(str(asset["browser_download_url"]), dest, max_bytes=limit)

    sums_bytes = _download_asset_bytes("SHA256SUMS.txt", MAX_MANIFEST_BYTES)
    manifest_bytes = _download_asset_bytes("release-manifest.json", MAX_MANIFEST_BYTES)
    sums = parse_sha256sums(sums_bytes.decode("utf-8"))

    release_doc, artifact = _validate_release_manifest(
        manifest_bytes=manifest_bytes,
        sums=sums,
        app_version=app_version,
        platform=platform,
        target_arches=target_arches,
        require_signed=require_signed,
        require_notarized=require_notarized,
    )

    archive_name = str(artifact["filename"])
    if archive_name not in assets_by_name:
        raise ValueError(f"GitHub Release '{repo}@{tag}' is missing matched archive asset '{archive_name}'.")
    archive_dest = work_dir / archive_name
    _download_asset_file(archive_name, archive_dest, MAX_ARCHIVE_COMPRESSED_BYTES)
    return release_doc, artifact, archive_dest


def _fetch_from_manifest_url(
    *,
    manifest_url: str,
    app_version: str,
    platform: str,
    target_arches: list[str],
    require_signed: bool,
    require_notarized: bool,
    work_dir: Path,
    allow_http: bool = False,
) -> tuple[dict[str, Any], dict[str, Any], Path]:
    validate_http_url(manifest_url, allow_http=allow_http)
    manifest_bytes = _http_download_bytes(manifest_url, max_bytes=MAX_MANIFEST_BYTES, allow_http=allow_http)
    # Parse checksumsFile name before full verification so we can fetch SHA256SUMS.txt first.
    raw_doc = json.loads(manifest_bytes.decode("utf-8"))
    if not isinstance(raw_doc, dict):
        raise ValueError("Remote release-manifest.json root must be a JSON object.")
    checksums_name = str(raw_doc.get("checksumsFile") or "SHA256SUMS.txt").strip()
    if checksums_name != "SHA256SUMS.txt":
        raise ValueError(f"Unsupported checksumsFile {checksums_name!r} (expected 'SHA256SUMS.txt').")

    sums_url = urllib.parse.urljoin(manifest_url, checksums_name)
    sums_bytes = _http_download_bytes(sums_url, max_bytes=MAX_MANIFEST_BYTES, allow_http=allow_http)
    sums = parse_sha256sums(sums_bytes.decode("utf-8"))

    release_doc, artifact = _validate_release_manifest(
        manifest_bytes=manifest_bytes,
        sums=sums,
        app_version=app_version,
        platform=platform,
        target_arches=target_arches,
        require_signed=require_signed,
        require_notarized=require_notarized,
    )

    archive_name = str(artifact["filename"])
    archive_url = urllib.parse.urljoin(manifest_url, archive_name)
    archive_dest = work_dir / archive_name
    _http_download_file(
        archive_url,
        archive_dest,
        max_bytes=MAX_ARCHIVE_COMPRESSED_BYTES,
        allow_http=allow_http,
    )
    return release_doc, artifact, archive_dest


def _read_from_source_dir(
    *,
    source_dir: Path,
    app_version: str,
    platform: str,
    target_arches: list[str],
    require_signed: bool,
    require_notarized: bool,
) -> tuple[dict[str, Any], dict[str, Any], Path]:
    if not source_dir.is_dir():
        raise NotADirectoryError(f"Bundled CrossMouse source directory not found: {source_dir}")
    manifest_path = source_dir / "release-manifest.json"
    sums_path = source_dir / "SHA256SUMS.txt"
    if not manifest_path.is_file():
        raise FileNotFoundError(f"Missing release-manifest.json in {source_dir}")
    if not sums_path.is_file():
        raise FileNotFoundError(f"Missing SHA256SUMS.txt in {source_dir}")
    if manifest_path.stat().st_size > MAX_MANIFEST_BYTES or sums_path.stat().st_size > MAX_MANIFEST_BYTES:
        raise ValueError(f"Manifest or SHA256SUMS.txt exceeds maximum size in {source_dir}")

    manifest_bytes = manifest_path.read_bytes()
    sums = parse_sha256sums(sums_path.read_text(encoding="utf-8"))
    release_doc, artifact = _validate_release_manifest(
        manifest_bytes=manifest_bytes,
        sums=sums,
        app_version=app_version,
        platform=platform,
        target_arches=target_arches,
        require_signed=require_signed,
        require_notarized=require_notarized,
    )
    archive_path = source_dir / str(artifact["filename"])
    if not archive_path.is_file() or archive_path.is_symlink():
        raise FileNotFoundError(f"Matched CrossMouse archive not found in {source_dir}: {archive_path.name}")
    return release_doc, artifact, archive_path


def _stage_macos(
    *,
    extracted_dir: Path,
    manifest_data: dict[str, Any],
    target_arches: list[str],
    version: str,
    output_dir: Path,
) -> None:
    helper_src = extracted_dir / MACOS_HELPER_APP_NAME
    if not helper_src.is_dir():
        raise ValueError(f"Extracted macOS CrossMouse archive is missing {MACOS_HELPER_APP_NAME}.")
    info_plist_path = helper_src / "Contents" / "Info.plist"
    if not info_plist_path.is_file():
        raise ValueError(f"Extracted {MACOS_HELPER_APP_NAME} is missing Contents/Info.plist.")
    with info_plist_path.open("rb") as fh:
        plist = plistlib.load(fh)
    if plist.get("CFBundleIdentifier") != CROSSMOUSE_PLUGIN_ID:
        raise ValueError(
            f"{MACOS_HELPER_APP_NAME} CFBundleIdentifier {plist.get('CFBundleIdentifier')!r} != {CROSSMOUSE_PLUGIN_ID!r}."
        )
    exec_name = str(plist.get("CFBundleExecutable") or "crossmouse")
    helper_bin = helper_src / "Contents" / "MacOS" / exec_name
    if not helper_bin.is_file():
        raise ValueError(f"Extracted {MACOS_HELPER_APP_NAME} is missing Contents/MacOS/{exec_name}.")

    actual_arches = inspect_macho_arches(helper_bin)
    required_set = set(target_arches)
    if not required_set.issubset(actual_arches):
        raise ValueError(
            f"macOS CrossMouse binary '{helper_bin.name}' architectures {sorted(actual_arches)} "
            f"do not cover required target architecture(s) {sorted(required_set)}."
        )

    helpers_dst = output_dir / "Helpers" / MACOS_HELPER_APP_NAME
    plugin_dst = output_dir / "Resources" / "plugins" / CROSSMOUSE_PLUGIN_ID
    license_dst = output_dir / "Resources" / LICENSE_FILE_NAME
    helpers_dst.parent.mkdir(parents=True, exist_ok=True)
    plugin_dst.mkdir(parents=True, exist_ok=True)

    shutil.copytree(helper_src, helpers_dst, symlinks=False)
    staged_helper_bin = helpers_dst / "Contents" / "MacOS" / exec_name
    if os.name != "nt":
        os.chmod(staged_helper_bin, 0o755)

    # Apple TN2206: place CrossMouse.app under Contents/Helpers/ and rewrite the macOS plugin
    # manifest command to point from Contents/Resources/plugins/com.crosspaste.mouse/ -> Helpers.
    rewritten = json.loads(json.dumps(manifest_data))
    rewritten["platforms"]["macos"]["command"] = [
        f"../../../Helpers/{MACOS_HELPER_APP_NAME}/Contents/MacOS/{exec_name}"
    ]
    (plugin_dst / "manifest.json").write_text(
        json.dumps(rewritten, indent=2, ensure_ascii=False) + "\n",
        encoding="utf-8",
    )
    license_dst.write_text(render_crossmouse_license_text(version=version), encoding="utf-8")


def _stage_windows(
    *,
    extracted_dir: Path,
    target_arches: list[str],
    version: str,
    output_dir: Path,
) -> None:
    expected_arch = target_arches[0]
    exe_path = extracted_dir / "crossmouse.exe"
    ffi_path = extracted_dir / "crossmouse_ffi.dll"
    if not exe_path.is_file():
        raise ValueError("Extracted Windows CrossMouse archive is missing crossmouse.exe.")
    if not ffi_path.is_file():
        raise ValueError("Extracted Windows CrossMouse archive is missing crossmouse_ffi.dll.")

    for bin_path in (exe_path, ffi_path):
        actual_arch = inspect_pe_arch(bin_path)
        if actual_arch != expected_arch:
            raise ValueError(
                f"Windows CrossMouse binary '{bin_path.name}' PE architecture '{actual_arch}' "
                f"does not match target '{expected_arch}'."
            )

    pdb_files = [p for p in extracted_dir.rglob("*") if p.is_file() and p.name.lower().endswith(".pdb")]
    if pdb_files:
        raise ValueError(
            f"Extracted Windows CrossMouse archive unexpectedly contains debug symbols (.pdb): "
            f"{pdb_files[0].relative_to(extracted_dir)}"
        )

    plugin_dst = output_dir / "plugins" / CROSSMOUSE_PLUGIN_ID
    plugin_dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copytree(extracted_dir, plugin_dst, symlinks=False)
    (output_dir / LICENSE_FILE_NAME).write_text(
        render_crossmouse_license_text(version=version),
        encoding="utf-8",
    )


def _stage_linux(
    *,
    extracted_dir: Path,
    target_arches: list[str],
    version: str,
    output_dir: Path,
) -> None:
    expected_arch = target_arches[0]
    bin_path = extracted_dir / "crossmouse"
    if not bin_path.is_file():
        raise ValueError("Extracted Linux CrossMouse archive is missing crossmouse binary.")
    actual_arch = inspect_elf_arch(bin_path)
    if actual_arch != expected_arch:
        raise ValueError(
            f"Linux CrossMouse binary '{bin_path.name}' ELF architecture '{actual_arch}' "
            f"does not match target '{expected_arch}'."
        )

    plugin_dst = output_dir / "plugins" / CROSSMOUSE_PLUGIN_ID
    plugin_dst.parent.mkdir(parents=True, exist_ok=True)
    shutil.copytree(extracted_dir, plugin_dst, symlinks=False)
    if os.name != "nt":
        os.chmod(plugin_dst / "crossmouse", 0o755)
        os.chmod(plugin_dst / "manifest.json", 0o644)
    license_path = output_dir / LICENSE_FILE_NAME
    license_path.write_text(render_crossmouse_license_text(version=version), encoding="utf-8")
    if os.name != "nt":
        os.chmod(license_path, 0o644)


def _validate_clean_output_dir(output_dir: Path) -> None:
    """Ensure output_dir does not exist or is an empty real directory (never overwrite unrelated files)."""
    if output_dir.is_symlink():
        raise ValueError(f"Refusing to write into symlink output directory: {output_dir}")
    if output_dir.exists():
        if not output_dir.is_dir():
            raise ValueError(f"Output path exists and is not a directory: {output_dir}")
        if any(output_dir.iterdir()):
            raise ValueError(
                f"Refusing to overwrite non-empty output directory: {output_dir} "
                "(pass a new or empty directory)."
            )


def _populate_clean_output_dir(staged_dir: Path, output_dir: Path) -> None:
    """Move verified staged files into a clean new/empty output_dir without ever rmtree'ing caller dirs."""
    _validate_clean_output_dir(output_dir)
    output_dir.mkdir(parents=True, exist_ok=True)
    for child in sorted(staged_dir.iterdir()):
        shutil.move(str(child), str(output_dir / child.name))


def prepare_bundled_crossmouse(
    *,
    platform: str,
    arch: str,
    app_version: str,
    output_dir: Path,
    source_dir: Path | None = None,
    release_tag: str | None = None,
    manifest_url: str | None = None,
    repo: str = DEFAULT_CROSSMOUSE_REPO,
    metadata_out: Path | None = None,
    require_signed: bool = False,
    require_notarized: bool = False,
    allow_http: bool = False,
    github_token_env: str | None = None,
) -> dict[str, Any]:
    norm_platform = normalize_platform(platform)
    target_arches = normalize_target_arches(norm_platform, arch)
    parse_semver(app_version)

    configured_sources = sum(
        1 for item in (source_dir is not None, bool(release_tag), bool(manifest_url)) if item
    )
    if configured_sources != 1:
        raise ValueError(
            "Specify exactly one CrossMouse source: --source-dir, --release-tag, or --manifest-url."
        )
    _validate_clean_output_dir(output_dir)

    with tempfile.TemporaryDirectory(prefix="cp-crossmouse-stage-") as tmp_str:
        work_dir = Path(tmp_str)
        if source_dir is not None:
            release_doc, artifact, archive_path = _read_from_source_dir(
                source_dir=source_dir,
                app_version=app_version,
                platform=norm_platform,
                target_arches=target_arches,
                require_signed=require_signed,
                require_notarized=require_notarized,
            )
            source_kind = "local_dir"
            source_ref = str(source_dir.resolve())
        elif release_tag:
            release_doc, artifact, archive_path = _fetch_from_github_release(
                repo=repo,
                tag=release_tag,
                app_version=app_version,
                platform=norm_platform,
                target_arches=target_arches,
                require_signed=require_signed,
                require_notarized=require_notarized,
                work_dir=work_dir,
                github_token_env=github_token_env,
            )
            source_kind = "github_release"
            source_ref = f"{repo}@{release_tag}"
        else:
            assert manifest_url is not None
            release_doc, artifact, archive_path = _fetch_from_manifest_url(
                manifest_url=manifest_url,
                app_version=app_version,
                platform=norm_platform,
                target_arches=target_arches,
                require_signed=require_signed,
                require_notarized=require_notarized,
                work_dir=work_dir,
                allow_http=allow_http,
            )
            source_kind = "manifest_url"
            source_ref = manifest_url

        # Verify actual archive file size and SHA-256 strictly before extracting.
        actual_size = archive_path.stat().st_size
        expected_size = int(artifact["sizeBytes"])
        if actual_size != expected_size:
            raise ValueError(
                f"Archive '{archive_path.name}' size mismatch: expected {expected_size} bytes, got {actual_size}."
            )
        actual_sha = sha256_file(archive_path)
        expected_sha = str(artifact["sha256"]).lower()
        if actual_sha != expected_sha:
            raise ValueError(
                f"Archive '{archive_path.name}' SHA-256 mismatch: expected {expected_sha}, got {actual_sha}."
            )

        extracted_dir = work_dir / "extracted"
        extract_archive_safely(archive_path, str(artifact["archiveFormat"]).lower(), extracted_dir)

        inner_manifest_path = extracted_dir / "manifest.json"
        if not inner_manifest_path.is_file():
            raise ValueError(f"Extracted CrossMouse archive '{archive_path.name}' is missing manifest.json.")
        inner_manifest = json.loads(inner_manifest_path.read_text(encoding="utf-8"))
        _validate_inner_manifest(
            manifest_data=inner_manifest,
            release_doc=release_doc,
            artifact=artifact,
            app_version=app_version,
            platform=norm_platform,
            target_arches=target_arches,
        )

        # Stage into an isolated temp directory first so partial failures never dirty output_dir,
        # then move verified outputs into the clean (non-existent or empty) output_dir.
        staged_dir = work_dir / "staged"
        staged_dir.mkdir(parents=True, exist_ok=True)

        cm_version = str(release_doc["version"])
        if norm_platform == "macos":
            _stage_macos(
                extracted_dir=extracted_dir,
                manifest_data=inner_manifest,
                target_arches=target_arches,
                version=cm_version,
                output_dir=staged_dir,
            )
        elif norm_platform == "windows":
            _stage_windows(
                extracted_dir=extracted_dir,
                target_arches=target_arches,
                version=cm_version,
                output_dir=staged_dir,
            )
        else:
            _stage_linux(
                extracted_dir=extracted_dir,
                target_arches=target_arches,
                version=cm_version,
                output_dir=staged_dir,
            )

        _populate_clean_output_dir(staged_dir, output_dir)

        metadata: dict[str, Any] = {
            "schema_version": 1,
            "plugins": [
                {
                    "id": CROSSMOUSE_PLUGIN_ID,
                    "name": CROSSMOUSE_DISPLAY_NAME,
                    "version": cm_version,
                    "min_app_version": str(release_doc.get("minAppVersion") or ""),
                    "license": CROSSMOUSE_LICENSE_SPDX,
                    "license_file": LICENSE_FILE_NAME,
                    "source_kind": source_kind,
                    "source_ref": source_ref,
                    "artifacts": [
                        {
                            "os": norm_platform,
                            "arch": target_arches,
                            "filename": str(artifact["filename"]),
                            "size_bytes": actual_size,
                            "sha256": actual_sha,
                        }
                    ],
                }
            ],
        }
        if metadata_out is not None:
            metadata_out.parent.mkdir(parents=True, exist_ok=True)
            metadata_out.write_text(json.dumps(metadata, indent=2, sort_keys=True) + "\n", encoding="utf-8")

        return metadata


def verify_staged_crossmouse(
    *,
    platform: str,
    arch: str,
    plugin_dir: Path,
    license_file: Path,
    app_version: str | None = None,
    helper_app: Path | None = None,
    expected_version: str | None = None,
) -> dict[str, Any]:
    """Verify staged/packaged bundled CrossMouse files, manifest, binary architecture, and license."""
    norm_platform = normalize_platform(platform)
    target_arches = normalize_target_arches(norm_platform, arch)

    if not plugin_dir.is_dir():
        raise ValueError(f"Bundled CrossMouse plugin directory not found: {plugin_dir}")
    manifest_path = plugin_dir / "manifest.json"
    if not manifest_path.is_file():
        raise ValueError(f"Bundled CrossMouse manifest.json not found: {manifest_path}")
    if not license_file.is_file():
        raise ValueError(f"Bundled CrossMouse license file not found: {license_file}")

    verify_license_text(license_file.read_text(encoding="utf-8"))

    manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
    if manifest.get("id") != CROSSMOUSE_PLUGIN_ID:
        raise ValueError(f"manifest.json id {manifest.get('id')!r} != {CROSSMOUSE_PLUGIN_ID!r}")
    if manifest.get("runtime") != "service":
        raise ValueError(f"manifest.json runtime {manifest.get('runtime')!r} != 'service'")
    cm_version = str(manifest.get("version") or "").strip()
    parse_semver(cm_version)
    if expected_version and cm_version != expected_version:
        raise ValueError(f"manifest.json version {cm_version!r} != expected {expected_version!r}")

    min_app = str(manifest.get("minAppVersion") or "").strip()
    if app_version and min_app and not semver_gte(app_version, min_app):
        raise ValueError(
            f"App version {app_version} does not satisfy bundled CrossMouse minAppVersion {min_app}."
        )

    plat_cfg = (manifest.get("platforms") or {}).get(norm_platform)
    if not isinstance(plat_cfg, dict):
        raise ValueError(f"Bundled manifest.json missing platforms.{norm_platform}.")
    plat_arches = plat_cfg.get("arch")
    if isinstance(plat_arches, list):
        norm_plat_arches = {str(a).strip().lower() for a in plat_arches}
        if not set(target_arches).issubset(norm_plat_arches):
            raise ValueError(
                f"Bundled manifest.json platforms.{norm_platform}.arch {sorted(norm_plat_arches)} "
                f"does not cover {target_arches}."
            )

    cmd = plat_cfg.get("command")
    if norm_platform == "macos":
        if cmd != MACOS_BUNDLED_COMMAND:
            raise ValueError(
                f"macOS bundled manifest.json command {cmd!r} != TN2206 expected {MACOS_BUNDLED_COMMAND!r}."
            )
        # Apple TN2206 strictly forbids nesting CrossMouse.app inside Contents/Resources/.
        for child in plugin_dir.rglob("*.app"):
            raise ValueError(f"Apple TN2206 violation: found .app bundle inside Resources/plugins: {child}")
        if helper_app is None:
            raise ValueError("--helper-app is required when verifying macOS bundled CrossMouse.")
        if not helper_app.is_dir():
            raise ValueError(f"macOS nested helper bundle missing: {helper_app}")
        helper_plist = helper_app / "Contents" / "Info.plist"
        if not helper_plist.is_file():
            raise ValueError(f"macOS nested helper Info.plist missing: {helper_plist}")
        with helper_plist.open("rb") as fh:
            plist_data = plistlib.load(fh)
        if plist_data.get("CFBundleIdentifier") != CROSSMOUSE_PLUGIN_ID:
            raise ValueError(
                f"Helper Info.plist CFBundleIdentifier {plist_data.get('CFBundleIdentifier')!r} != {CROSSMOUSE_PLUGIN_ID!r}"
            )
        helper_bin = helper_app / "Contents" / "MacOS" / str(plist_data.get("CFBundleExecutable") or "crossmouse")
        if not helper_bin.is_file():
            raise ValueError(f"macOS nested helper executable missing: {helper_bin}")
        if os.name != "nt" and not os.access(helper_bin, os.X_OK):
            raise ValueError(f"macOS nested helper executable lacks +x permission: {helper_bin}")
        actual_arches = inspect_macho_arches(helper_bin)
        if not set(target_arches).issubset(actual_arches):
            raise ValueError(
                f"macOS helper Mach-O arches {sorted(actual_arches)} do not cover {target_arches}."
            )
    elif norm_platform == "windows":
        if cmd != WINDOWS_BUNDLED_COMMAND:
            raise ValueError(
                f"Windows bundled manifest.json command {cmd!r} != expected {WINDOWS_BUNDLED_COMMAND!r}."
            )
        expected_arch = target_arches[0]
        for fname in ("crossmouse.exe", "crossmouse_ffi.dll"):
            target_bin = plugin_dir / fname
            if not target_bin.is_file():
                raise ValueError(f"Windows bundled CrossMouse missing {fname} in {plugin_dir}.")
            actual_arch = inspect_pe_arch(target_bin)
            if actual_arch != expected_arch:
                raise ValueError(
                    f"Windows bundled {fname} PE arch '{actual_arch}' != expected '{expected_arch}'."
                )
        for pdb in plugin_dir.rglob("*.pdb"):
            raise ValueError(f"Windows bundled CrossMouse must not ship .pdb symbols: {pdb}")
    else:
        if cmd != LINUX_BUNDLED_COMMAND:
            raise ValueError(
                f"Linux bundled manifest.json command {cmd!r} != expected {LINUX_BUNDLED_COMMAND!r}."
            )
        expected_arch = target_arches[0]
        target_bin = plugin_dir / "crossmouse"
        if not target_bin.is_file():
            raise ValueError(f"Linux bundled CrossMouse missing crossmouse executable in {plugin_dir}.")
        if os.name != "nt" and not os.access(target_bin, os.X_OK):
            raise ValueError(f"Linux bundled CrossMouse executable lacks +x permission: {target_bin}")
        actual_arch = inspect_elf_arch(target_bin)
        if actual_arch != expected_arch:
            raise ValueError(
                f"Linux bundled crossmouse ELF arch '{actual_arch}' != expected '{expected_arch}'."
            )

    return {
        "plugin_id": CROSSMOUSE_PLUGIN_ID,
        "version": cm_version,
        "platform": norm_platform,
        "arch": target_arches,
    }


def merge_bundled_metadata(input_paths: list[Path], output_path: Path) -> dict[str, Any]:
    if not input_paths:
        raise ValueError("Provide at least one metadata JSON input to merge.")
    merged_by_id: dict[str, dict[str, Any]] = {}
    for path in input_paths:
        doc = json.loads(path.read_text(encoding="utf-8"))
        if doc.get("schema_version") != 1 or not isinstance(doc.get("plugins"), list):
            raise ValueError(f"Invalid bundled-plugins metadata schema in {path}")
        for plugin in doc["plugins"]:
            pid = str(plugin.get("id") or "")
            ver = str(plugin.get("version") or "")
            lic = str(plugin.get("license") or "")
            if not pid or not ver:
                raise ValueError(f"Malformed plugin entry in {path}: {plugin!r}")
            existing = merged_by_id.get(pid)
            if existing is None:
                entry = dict(plugin)
                entry["artifacts"] = list(plugin.get("artifacts") or [])
                merged_by_id[pid] = entry
            else:
                if existing["version"] != ver or existing.get("license") != lic:
                    raise ValueError(
                        f"Inconsistent bundled plugin '{pid}' metadata across architectures: "
                        f"{existing['version']} ({existing.get('license')}) vs {ver} ({lic})."
                    )
                seen = {
                    (a.get("os"), tuple(a.get("arch") or ()), a.get("filename"), a.get("sha256"))
                    for a in existing["artifacts"]
                }
                for art in plugin.get("artifacts") or []:
                    key = (art.get("os"), tuple(art.get("arch") or ()), art.get("filename"), art.get("sha256"))
                    if key not in seen:
                        existing["artifacts"].append(art)
                        seen.add(key)

    plugins_sorted = []
    for pid in sorted(merged_by_id.keys()):
        item = merged_by_id[pid]
        item["artifacts"] = sorted(
            item["artifacts"],
            key=lambda a: (str(a.get("os") or ""), tuple(a.get("arch") or ()), str(a.get("filename") or "")),
        )
        plugins_sorted.append(item)

    merged = {"schema_version": 1, "plugins": plugins_sorted}
    output_path.parent.mkdir(parents=True, exist_ok=True)
    output_path.write_text(json.dumps(merged, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    return merged


def fetch_crossmouse_source_dir(
    *,
    platform: str,
    arch: str,
    app_version: str,
    output_dir: Path,
    release_tag: str | None = None,
    manifest_url: str | None = None,
    repo: str = DEFAULT_CROSSMOUSE_REPO,
    require_signed: bool = False,
    require_notarized: bool = False,
    allow_http: bool = False,
    github_token_env: str | None = None,
) -> Path:
    """Download and verify release-manifest.json, SHA256SUMS.txt, and the matched archive into output_dir."""
    norm_platform = normalize_platform(platform)
    target_arches = normalize_target_arches(norm_platform, arch)
    parse_semver(app_version)
    if bool(release_tag) == bool(manifest_url):
        raise ValueError("Specify exactly one of --release-tag or --manifest-url for fetch.")
    if release_tag:
        if not REPO_RE.fullmatch(repo.strip()):
            raise ValueError(f"Invalid GitHub repository '{repo}' (expected owner/name).")
        if not TAG_RE.fullmatch(release_tag.strip()) or ".." in release_tag:
            raise ValueError(f"Invalid CrossMouse release tag '{release_tag}'.")
    else:
        assert manifest_url is not None
        validate_http_url(manifest_url, allow_http=allow_http)
    _validate_clean_output_dir(output_dir)

    with tempfile.TemporaryDirectory(prefix="cp-crossmouse-fetch-") as tmp_str:
        stage_dir = Path(tmp_str) / "fetched"
        stage_dir.mkdir(parents=True, exist_ok=True)

        if release_tag:
            token = _resolve_github_token(github_token_env)
            api_headers = {
                "Accept": "application/vnd.github+json",
                "X-GitHub-Api-Version": "2022-11-28",
            }
            if token:
                api_headers["Authorization"] = f"Bearer {token}"
            release_url = f"https://api.github.com/repos/{repo}/releases/tags/{urllib.parse.quote(release_tag, safe='')}"
            release_info = json.loads(
                _http_download_bytes(release_url, max_bytes=MAX_MANIFEST_BYTES, headers=api_headers).decode("utf-8")
            )
            assets_by_name = {
                str(a.get("name") or ""): a for a in (release_info.get("assets") or []) if a.get("name")
            }
            for req_name in ("release-manifest.json", "SHA256SUMS.txt"):
                if req_name not in assets_by_name:
                    raise ValueError(f"GitHub Release '{repo}@{release_tag}' is missing '{req_name}'.")

            def _dl_asset(name: str, dest: Path, limit: int) -> None:
                asset = assets_by_name[name]
                if token and asset.get("url"):
                    _http_download_file(
                        str(asset["url"]),
                        dest,
                        max_bytes=limit,
                        headers={
                            "Accept": "application/octet-stream",
                            "Authorization": f"Bearer {token}",
                            "X-GitHub-Api-Version": "2022-11-28",
                        },
                    )
                else:
                    _http_download_file(str(asset["browser_download_url"]), dest, max_bytes=limit)

            _dl_asset("SHA256SUMS.txt", stage_dir / "SHA256SUMS.txt", MAX_MANIFEST_BYTES)
            _dl_asset("release-manifest.json", stage_dir / "release-manifest.json", MAX_MANIFEST_BYTES)
            sums = parse_sha256sums((stage_dir / "SHA256SUMS.txt").read_text(encoding="utf-8"))
            _, artifact = _validate_release_manifest(
                manifest_bytes=(stage_dir / "release-manifest.json").read_bytes(),
                sums=sums,
                app_version=app_version,
                platform=norm_platform,
                target_arches=target_arches,
                require_signed=require_signed,
                require_notarized=require_notarized,
            )
            archive_name = str(artifact["filename"])
            if archive_name not in assets_by_name:
                raise ValueError(f"GitHub Release '{repo}@{release_tag}' is missing archive '{archive_name}'.")
            archive_path = stage_dir / archive_name
            _dl_asset(archive_name, archive_path, MAX_ARCHIVE_COMPRESSED_BYTES)
        else:
            assert manifest_url is not None
            manifest_bytes = _http_download_bytes(manifest_url, max_bytes=MAX_MANIFEST_BYTES, allow_http=allow_http)
            (stage_dir / "release-manifest.json").write_bytes(manifest_bytes)
            raw_doc = json.loads(manifest_bytes.decode("utf-8"))
            checksums_name = str(raw_doc.get("checksumsFile") or "SHA256SUMS.txt").strip()
            if checksums_name != "SHA256SUMS.txt":
                raise ValueError(f"Unsupported checksumsFile {checksums_name!r}")
            sums_bytes = _http_download_bytes(
                urllib.parse.urljoin(manifest_url, checksums_name),
                max_bytes=MAX_MANIFEST_BYTES,
                allow_http=allow_http,
            )
            (stage_dir / "SHA256SUMS.txt").write_bytes(sums_bytes)
            sums = parse_sha256sums(sums_bytes.decode("utf-8"))
            _, artifact = _validate_release_manifest(
                manifest_bytes=manifest_bytes,
                sums=sums,
                app_version=app_version,
                platform=norm_platform,
                target_arches=target_arches,
                require_signed=require_signed,
                require_notarized=require_notarized,
            )
            archive_name = str(artifact["filename"])
            archive_path = stage_dir / archive_name
            _http_download_file(
                urllib.parse.urljoin(manifest_url, archive_name),
                archive_path,
                max_bytes=MAX_ARCHIVE_COMPRESSED_BYTES,
                allow_http=allow_http,
            )

        actual_size = archive_path.stat().st_size
        if actual_size != int(artifact["sizeBytes"]):
            raise ValueError(
                f"Downloaded '{archive_path.name}' size mismatch: expected {artifact['sizeBytes']}, got {actual_size}."
            )
        actual_sha = sha256_file(archive_path)
        if actual_sha != str(artifact["sha256"]).lower():
            raise ValueError(
                f"Downloaded '{archive_path.name}' SHA-256 mismatch: expected {artifact['sha256']}, got {actual_sha}."
            )

        _populate_clean_output_dir(stage_dir, output_dir)
    return output_dir


def _cmd_fetch(args: argparse.Namespace) -> int:
    dest = fetch_crossmouse_source_dir(
        platform=args.platform,
        arch=args.arch,
        app_version=args.app_version,
        output_dir=Path(args.output_dir),
        release_tag=args.release_tag or None,
        manifest_url=args.manifest_url or None,
        repo=args.repo,
        require_signed=args.require_signed,
        require_notarized=args.require_notarized,
        allow_http=args.allow_http,
        github_token_env=args.github_token_env or None,
    )
    print(f"Fetched verified CrossMouse release source dir -> {dest}")
    return 0


def _cmd_prepare(args: argparse.Namespace) -> int:
    meta = prepare_bundled_crossmouse(
        platform=args.platform,
        arch=args.arch,
        app_version=args.app_version,
        output_dir=Path(args.output_dir),
        source_dir=Path(args.source_dir) if args.source_dir else None,
        release_tag=args.release_tag or None,
        manifest_url=args.manifest_url or None,
        repo=args.repo,
        metadata_out=Path(args.metadata_out) if args.metadata_out else None,
        require_signed=args.require_signed,
        require_notarized=args.require_notarized,
        allow_http=args.allow_http,
        github_token_env=args.github_token_env or None,
    )
    plugin = meta["plugins"][0]
    art = plugin["artifacts"][0]
    print(
        f"Prepared bundled {plugin['name']} {plugin['version']} "
        f"({art['os']}/{'+'.join(art['arch'])}, {art['filename']}, sha256={art['sha256'][:12]}...) "
        f"-> {args.output_dir}"
    )
    return 0


def _cmd_verify_staged(args: argparse.Namespace) -> int:
    info = verify_staged_crossmouse(
        platform=args.platform,
        arch=args.arch,
        plugin_dir=Path(args.plugin_dir),
        license_file=Path(args.license_file),
        app_version=args.app_version or None,
        helper_app=Path(args.helper_app) if args.helper_app else None,
        expected_version=args.expected_version or None,
    )
    print(
        f"Verified bundled CrossMouse {info['version']} "
        f"({info['platform']}/{'+'.join(info['arch'])}): OK"
    )
    return 0


def _cmd_merge_metadata(args: argparse.Namespace) -> int:
    merged = merge_bundled_metadata([Path(p) for p in args.input], Path(args.output))
    print(f"Merged bundled-plugins metadata ({len(merged['plugins'])} plugin(s)) -> {args.output}")
    return 0


def _cmd_render_deb_copyright(args: argparse.Namespace) -> int:
    appendix = render_deb_copyright_appendix(version=args.version)
    if args.append_to:
        target = Path(args.append_to)
        existing = target.read_text(encoding="utf-8")
        target.write_text(existing.rstrip("\n") + "\n" + appendix, encoding="utf-8")
    else:
        sys.stdout.write(appendix)
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Optional build-time CrossMouse bundler, verifier, and license generator."
    )
    sub = parser.add_subparsers(dest="command", required=True)

    p_fetch = sub.add_parser(
        "fetch",
        help="Download and verify release-manifest.json, SHA256SUMS.txt, and matched archive into a reusable source dir.",
    )
    p_fetch.add_argument("--platform", required=True, choices=("macos", "windows", "linux"))
    p_fetch.add_argument("--arch", required=True)
    p_fetch.add_argument("--app-version", required=True)
    p_fetch.add_argument("--output-dir", required=True)
    p_fetch.add_argument("--release-tag")
    p_fetch.add_argument("--manifest-url")
    p_fetch.add_argument("--repo", default=DEFAULT_CROSSMOUSE_REPO)
    p_fetch.add_argument("--github-token-env")
    p_fetch.add_argument("--require-signed", action="store_true")
    p_fetch.add_argument("--require-notarized", action="store_true")
    p_fetch.add_argument("--allow-http", action="store_true")
    p_fetch.set_defaults(func=_cmd_fetch)

    p_prep = sub.add_parser("prepare", help="Fetch/read, verify, extract, and stage CrossMouse for packaging.")
    p_prep.add_argument("--platform", required=True, choices=("macos", "windows", "linux"))
    p_prep.add_argument("--arch", required=True, help="Target arch: universal, arm64, x86_64, x64, aarch64.")
    p_prep.add_argument("--app-version", required=True, help="CrossPaste Desktop SemVer version (e.g. 3.0.1).")
    p_prep.add_argument("--output-dir", required=True, help="Staging output directory.")
    p_prep.add_argument("--source-dir", help="Local directory with release-manifest.json, SHA256SUMS.txt, and archives.")
    p_prep.add_argument("--release-tag", help="CrossMouse GitHub Release tag (e.g. v0.1.0).")
    p_prep.add_argument("--manifest-url", help="HTTPS URL to CrossMouse release-manifest.json.")
    p_prep.add_argument("--repo", default=DEFAULT_CROSSMOUSE_REPO, help="GitHub repo for --release-tag.")
    p_prep.add_argument("--github-token-env", help="Optional explicit env var name holding a GitHub token.")
    p_prep.add_argument("--metadata-out", help="Optional output path for bundled-plugins metadata JSON.")
    p_prep.add_argument("--require-signed", action="store_true", help="Require release-manifest signed=true.")
    p_prep.add_argument("--require-notarized", action="store_true", help="Require release-manifest notarized=true.")
    p_prep.add_argument("--allow-http", action="store_true", help="Allow loopback http:// URLs (testing only).")
    p_prep.set_defaults(func=_cmd_prepare)

    p_ver = sub.add_parser("verify-staged", help="Verify staged/packaged bundled CrossMouse artifacts.")
    p_ver.add_argument("--platform", required=True, choices=("macos", "windows", "linux"))
    p_ver.add_argument("--arch", required=True)
    p_ver.add_argument("--plugin-dir", required=True, help="Path to plugins/com.crosspaste.mouse directory.")
    p_ver.add_argument("--license-file", required=True, help="Path to LICENSE-CrossMouse.txt.")
    p_ver.add_argument("--helper-app", help="Path to CrossPaste.app/Contents/Helpers/CrossMouse.app (macOS).")
    p_ver.add_argument("--app-version", help="CrossPaste Desktop version to validate against minAppVersion.")
    p_ver.add_argument("--expected-version", help="Expected bundled CrossMouse SemVer version.")
    p_ver.set_defaults(func=_cmd_verify_staged)

    p_merge = sub.add_parser("merge-metadata", help="Merge per-arch bundled-plugins metadata JSON files.")
    p_merge.add_argument("--input", action="append", required=True, help="Input metadata JSON path.")
    p_merge.add_argument("--output", required=True, help="Merged output JSON path.")
    p_merge.set_defaults(func=_cmd_merge_metadata)

    p_deb = sub.add_parser("render-deb-copyright", help="Render or append Debian copyright CrossMouse disclosure.")
    p_deb.add_argument("--version", required=True)
    p_deb.add_argument("--append-to", help="Append disclosure to an existing Debian copyright file.")
    p_deb.set_defaults(func=_cmd_render_deb_copyright)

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
