#!/usr/bin/env python3
"""Cross-platform unit tests for unified CrossPaste OSS release staging and publish workflows."""

from __future__ import annotations

import base64
import hashlib
import io
import json
import re
import shutil
import sys
import tempfile
import unittest
from unittest import mock
import zipfile
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
REPO_ROOT = SCRIPT_DIR.parent.parent

sys.path.insert(0, str(SCRIPT_DIR))
import assemble_release as ar  # noqa: E402


def _write_sha256(path: Path, data: bytes) -> str:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(data)
    return hashlib.sha256(data).hexdigest()


def _make_macos_bundle(
    root: Path, *, version: str, revision: int, base_url: str, include_legacy_rss: bool = True
) -> Path:
    full_ver = f"{version}.{revision}"
    zip_data = b"PK\x03\x04macos-universal-zip-payload"
    dmg_data = b"koly-macos-universal-dmg-payload"
    zip_name = f"CrossPaste-{version}-macos-universal.zip"
    dmg_name = f"CrossPaste-{version}-macos-universal.dmg"
    zip_hash = _write_sha256(root / zip_name, zip_data)
    dmg_hash = _write_sha256(root / dmg_name, dmg_data)

    appcast_xml = f"""<?xml version="1.0" encoding="utf-8"?>
<rss xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle" version="2.0">
  <channel>
    <title>CrossPaste macOS Updates</title>
    <item>
      <title>CrossPaste {version}</title>
      <sparkle:version>{full_ver}</sparkle:version>
      <sparkle:shortVersionString>{version}</sparkle:shortVersionString>
      <sparkle:minimumSystemVersion>14.0</sparkle:minimumSystemVersion>
      <enclosure url="{base_url}/{zip_name}" length="{len(zip_data)}" type="application/octet-stream" sparkle:edSignature="AAAA" sparkle:os="macos" />
    </item>
  </channel>
</rss>
"""
    (root / "appcast-macos.xml").write_text(appcast_xml, encoding="utf-8")
    if include_legacy_rss:
        (root / "appcast-aarch64.rss").write_text(appcast_xml, encoding="utf-8")
        (root / "appcast-amd64.rss").write_text(appcast_xml, encoding="utf-8")
    (root / "metadata.properties").write_text(
        f"app.version = {version}\napp.revision = {revision}\n", encoding="utf-8"
    )
    (root / "desktop.json").write_text(
        json.dumps({"version": version, "revision": str(revision)}) + "\n", encoding="utf-8"
    )
    (root / "checksum.txt").write_text(
        f"{dmg_hash}  {dmg_name}\n{zip_hash}  {zip_name}\n", encoding="utf-8"
    )
    return root


DUMMY_ED25519_PUB_B64 = base64.b64encode(bytes(range(32))).decode("ascii")


def _make_portable_zip_bytes(
    entries: dict[str, bytes] | None = None,
    *,
    include_sparkle_key: bool = True,
) -> bytes:
    if entries is None:
        entries = {
            "bin/CrossPaste.exe": b"MZ-gui",
            "bin/crosspaste_ffi.dll": b"MZ-ffi",
            "app/bin/crosspaste-cli.exe": b"MZ-cli",
            "bin/LICENSE": b"AGPL-3.0",
            "bin/Assets/Icons/crosspaste.ico": b"ICO",
            "LICENSE": b"AGPL-3.0",
        }
        if include_sparkle_key:
            entries["bin/NetSparkle_Ed25519.pub"] = (DUMMY_ED25519_PUB_B64 + "\n").encode("utf-8")
    buf = io.BytesIO()
    with zipfile.ZipFile(buf, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        for name, content in entries.items():
            zf.writestr(name, content)
    return buf.getvalue()


def _make_windows_bundle(
    root: Path,
    *,
    version: str,
    revision: int,
    base_url: str,
    zip_name: str | None = None,
    zip_entries: dict[str, bytes] | None = None,
    include_arm64_zip: bool = False,
    include_msixbundle: bool = False,
    include_portable_appcast: bool = True,
    include_sparkle_key: bool = True,
) -> Path:
    full_ver = f"{version}.{revision}"
    exe_data = b"MZ-windows-setup-installer"
    zip_data = _make_portable_zip_bytes(zip_entries, include_sparkle_key=include_sparkle_key)
    msix_data = b"PK\x03\x04windows-store-msix"
    exe_name = f"CrossPaste-{version}-windows-x64-setup.exe"
    effective_zip_name = zip_name or f"crosspaste-{version}-{revision}-windows-amd64.zip"
    msix_name = f"crosspaste-{version}-store.x64.msix"
    hashes = {
        exe_name: _write_sha256(root / exe_name, exe_data),
        effective_zip_name: _write_sha256(root / effective_zip_name, zip_data),
        msix_name: _write_sha256(root / msix_name, msix_data),
    }
    if include_msixbundle:
        arm64_msix_name = f"crosspaste-{version}-store.arm64.msix"
        bundle_name = f"crosspaste-{version}-store.msixbundle"
        hashes[arm64_msix_name] = _write_sha256(
            root / arm64_msix_name, b"PK\x03\x04windows-store-msix-arm64"
        )
        hashes[bundle_name] = _write_sha256(
            root / bundle_name, b"PK\x03\x04windows-store-msixbundle"
        )
    arm64_zip_name = f"crosspaste-{version}-{revision}-windows-arm64.zip"
    arm64_zip_data: bytes | None = None
    if include_arm64_zip:
        arm64_zip_data = _make_portable_zip_bytes(include_sparkle_key=include_sparkle_key)
        hashes[arm64_zip_name] = _write_sha256(root / arm64_zip_name, arm64_zip_data)

    # Windows NetSparkle puts sparkle:version / sparkle:shortVersionString on <enclosure>.
    appcast_xml = f"""<?xml version="1.0" encoding="utf-8"?>
<rss xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle" version="2.0">
  <channel>
    <title>CrossPaste Windows Updates</title>
    <item>
      <title>Version {version} (x64)</title>
      <enclosure url="{base_url}/{exe_name}" sparkle:version="{full_ver}" sparkle:shortVersionString="{version}" length="{len(exe_data)}" type="application/octet-stream" sparkle:edSignature="BBBB" sparkle:os="windows-x64" />
    </item>
  </channel>
</rss>
"""
    (root / "appcast-windows.xml").write_text(appcast_xml, encoding="utf-8")
    if include_portable_appcast:
        arm64_item = ""
        if arm64_zip_data is not None:
            arm64_item = f"""
    <item>
      <title>Version {version} (arm64)</title>
      <enclosure url="{base_url}/{arm64_zip_name}" sparkle:version="{full_ver}" sparkle:shortVersionString="{version}" length="{len(arm64_zip_data)}" type="application/octet-stream" sparkle:edSignature="CCCC" sparkle:os="windows-arm64" />
    </item>"""
        portable_appcast_xml = f"""<?xml version="1.0" encoding="utf-8"?>
<rss xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle" version="2.0">
  <channel>
    <title>CrossPaste Windows Portable Updates</title>
    <item>
      <title>Version {version} (x64)</title>
      <enclosure url="{base_url}/{effective_zip_name}" sparkle:version="{full_ver}" sparkle:shortVersionString="{version}" length="{len(zip_data)}" type="application/octet-stream" sparkle:edSignature="DDDD" sparkle:os="windows-x64" />
    </item>{arm64_item}
  </channel>
</rss>
"""
        (root / "appcast-windows-portable.xml").write_text(portable_appcast_xml, encoding="utf-8")
    (root / "NetSparkle_Ed25519.pub").write_text(DUMMY_ED25519_PUB_B64 + "\n", encoding="utf-8")
    (root / "metadata.properties").write_text(
        f"app.version = {version}\napp.revision = {revision}\n", encoding="utf-8"
    )
    (root / "desktop.json").write_text(
        json.dumps({"version": version, "revision": str(revision)}) + "\n", encoding="utf-8"
    )
    (root / "checksum.txt").write_text(
        "".join(f"{hashes[name]}  {name}\n" for name in sorted(hashes)),
        encoding="utf-8",
    )
    return root


def _make_linux_bundle(root: Path, *, version: str, revision: int) -> Path:
    deb_name = f"crosspaste_{version}-{revision}_amd64.deb"
    rpm_name = f"crosspaste-{version}-{revision}.x86_64.rpm"
    tar_name = f"crosspaste-{version}-linux-x86_64.tar.gz"
    appimage_name = f"crosspaste-{version}-linux-x86_64.AppImage"
    deb_data = b"!<arch>\ndebian-binary"
    rpm_data = b"\xed\xab\xee\xdbrpm-binary"
    tar_data = b"\x1f\x8b\x08tarball"
    appimage_data = b"\x7fELFappimage"

    hashes = {
        appimage_name: _write_sha256(root / appimage_name, appimage_data),
        deb_name: _write_sha256(root / deb_name, deb_data),
        rpm_name: _write_sha256(root / rpm_name, rpm_data),
        tar_name: _write_sha256(root / tar_name, tar_data),
    }

    # Signed APT & DNF repository trees under site/{debian,rpm}
    _write_sha256(root / "site" / "debian" / "pool" / "main" / "c" / "crosspaste" / deb_name, deb_data)
    (root / "site" / "debian" / "dists" / "stable" / "InRelease").parent.mkdir(
        parents=True, exist_ok=True
    )
    (root / "site" / "debian" / "dists" / "stable" / "InRelease").write_text("inrelease", encoding="utf-8")
    (root / "site" / "debian" / "crosspaste-archive-keyring.gpg").write_bytes(b"gpg-keyring")

    _write_sha256(root / "site" / "rpm" / rpm_name, rpm_data)
    (root / "site" / "rpm" / "repodata" / "repomd.xml").parent.mkdir(parents=True, exist_ok=True)
    (root / "site" / "rpm" / "repodata" / "repomd.xml").write_text("<repomd/>", encoding="utf-8")
    (root / "site" / "rpm" / "repodata" / "repomd.xml.asc").write_text("sig", encoding="utf-8")
    (root / "site" / "rpm" / "RPM-GPG-KEY-CrossPaste").write_text("pubkey", encoding="utf-8")

    (root / "metadata.properties").write_text(
        f"app.version = {version}\napp.revision = {revision}\n", encoding="utf-8"
    )
    (root / "desktop.json").write_text(
        json.dumps({"version": version, "revision": str(revision)}) + "\n", encoding="utf-8"
    )
    (root / "checksum.txt").write_text(
        "".join(f"{hashes[name]}  {name}\n" for name in sorted(hashes)), encoding="utf-8"
    )
    return root


class TestOssPathIsolation(unittest.TestCase):
    def test_native_preview_is_strictly_isolated_from_kotlin_production(self) -> None:
        preview = ar.resolve_oss_paths(channel="native-preview", full_version="3.0.0.1")
        prod = ar.resolve_oss_paths(channel="production", full_version="3.0.0.1")

        self.assertEqual(preview.release_prefix, "native-releases/3.0.0.1")
        self.assertEqual(preview.staging_prefix, "site-staging-native/3.0.0.1")
        self.assertEqual(preview.live_prefix, "site-native")
        self.assertEqual(preview.download_base_url, "https://oss.crosspaste.com/native-releases/3.0.0.1")
        self.assertEqual(preview.cdn_refresh_url, "https://oss.crosspaste.com/site-native/")

        self.assertEqual(prod.release_prefix, "3.0.0.1")
        self.assertEqual(prod.staging_prefix, "site-staging/3.0.0.1")
        self.assertEqual(prod.live_prefix, "site")
        self.assertEqual(prod.download_base_url, "https://oss.crosspaste.com/3.0.0.1")
        self.assertEqual(prod.cdn_refresh_url, "https://oss.crosspaste.com/site/")

        # Zero overlap between preview and production prefixes.
        self.assertNotEqual(preview.release_prefix, prod.release_prefix)
        self.assertNotEqual(preview.staging_prefix, prod.staging_prefix)
        self.assertNotEqual(preview.live_prefix, prod.live_prefix)

    def test_rejects_leading_zero_revisions(self) -> None:
        for bad in ("3.0.0.010", "3.0.0.00", "3.0.0.08", "3.0.0"):
            with self.assertRaises(ValueError):
                ar.parse_full_version(bad)


class TestUnifiedReleaseAssembly(unittest.TestCase):
    def test_full_three_platform_stage_and_verify_roundtrip(self) -> None:
        ws_version = ar.read_workspace_version(REPO_ROOT / "Cargo.toml")
        full_version = f"{ws_version}.1"
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            base_url = f"https://oss.crosspaste.com/native-releases/{full_version}"
            mac = _make_macos_bundle(tmp / "mac", version=ws_version, revision=1, base_url=base_url)
            win = _make_windows_bundle(tmp / "win", version=ws_version, revision=1, base_url=base_url)
            lin = _make_linux_bundle(tmp / "lin", version=ws_version, revision=1)
            out = tmp / "staged"

            rc = ar.main(
                [
                    "stage",
                    "--version",
                    ws_version,
                    "--revision",
                    "1",
                    "--cargo-toml",
                    str(REPO_ROOT / "Cargo.toml"),
                    "--channel",
                    "native-preview",
                    "--macos-dir",
                    str(mac),
                    "--windows-dir",
                    str(win),
                    "--linux-dir",
                    str(lin),
                    "--require-all-platforms",
                    "--output-dir",
                    str(out),
                ]
            )
            self.assertEqual(rc, 0)

            # Verify exact immutable vs mutable separation.
            pkg_dir = out / "site-staging" / "packages"
            meta_dir = out / "site-staging" / "meta"
            rel_dir = out / "release"

            self.assertTrue((pkg_dir / "debian" / "pool" / "main" / "c" / "crosspaste" / f"crosspaste_{ws_version}-1_amd64.deb").is_file())
            self.assertTrue((pkg_dir / "rpm" / f"crosspaste-{ws_version}-1.x86_64.rpm").is_file())
            self.assertTrue((meta_dir / "debian" / "dists" / "stable" / "InRelease").is_file())
            self.assertTrue((meta_dir / "debian" / "crosspaste-archive-keyring.gpg").is_file())
            self.assertTrue((meta_dir / "rpm" / "repodata" / "repomd.xml.asc").is_file())
            self.assertTrue((meta_dir / "rpm" / "RPM-GPG-KEY-CrossPaste").is_file())
            self.assertTrue((meta_dir / "appcast-macos.xml").is_file())
            self.assertTrue((meta_dir / "appcast-aarch64.rss").is_file())
            self.assertTrue((meta_dir / "appcast-amd64.rss").is_file())
            self.assertTrue((meta_dir / "appcast-windows.xml").is_file())
            self.assertTrue((meta_dir / "appcast-windows-portable.xml").is_file())
            self.assertTrue((meta_dir / "metadata.properties").is_file())
            self.assertTrue((meta_dir / "desktop.json").is_file())
            self.assertTrue((meta_dir / "manifest.json").is_file())
            self.assertEqual((out / "site-staging" / "staging-complete").read_text(encoding="utf-8").strip(), full_version)

            # NetSparkle_Ed25519.pub must NOT leak into flat downloadable release/ dir.
            self.assertFalse((rel_dir / "NetSparkle_Ed25519.pub").exists())
            self.assertTrue((rel_dir / "checksum.txt").is_file())
            checksum_text = (rel_dir / "checksum.txt").read_text(encoding="utf-8")
            self.assertRegex(
                checksum_text,
                rf"(?m)^[0-9a-f]{{64}}  crosspaste-{re.escape(ws_version)}-1-windows-amd64\.zip$",
            )

            # Full verification passes.
            self.assertEqual(
                ar.main(
                    [
                        "verify-staging",
                        "--staging-dir",
                        str(out / "site-staging"),
                        "--release-dir",
                        str(rel_dir),
                        "--version",
                        ws_version,
                        "--revision",
                        "1",
                        "--channel",
                        "native-preview",
                        "--require-all-platforms",
                    ]
                ),
                0,
            )

            # Tampering with a staged metadata file must be caught by manifest.json digest check.
            (meta_dir / "rpm" / "repodata" / "repomd.xml").write_text("<tampered/>", encoding="utf-8")
            self.assertNotEqual(
                ar.main(
                    [
                        "verify-staging",
                        "--staging-dir",
                        str(out / "site-staging"),
                        "--release-dir",
                        str(rel_dir),
                    ]
                ),
                0,
            )

    def test_rejects_cross_channel_url_mixup_and_version_mismatch(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            # macOS appcast points at native-releases/ while trying to stage for production!
            mac = _make_macos_bundle(
                tmp / "mac",
                version="3.0.0",
                revision=1,
                base_url="https://oss.crosspaste.com/native-releases/3.0.0.1",
            )
            rc_channel_mixup = ar.main(
                [
                    "stage",
                    "--version",
                    "3.0.0",
                    "--revision",
                    "1",
                    "--channel",
                    "production",
                    "--macos-dir",
                    str(mac),
                    "--output-dir",
                    str(tmp / "out-prod"),
                ]
            )
            self.assertNotEqual(rc_channel_mixup, 0)

            # Windows bundle built for revision 2 mixed with revision 1 must fail.
            win_wrong_rev = _make_windows_bundle(
                tmp / "win",
                version="3.0.0",
                revision=2,
                base_url="https://oss.crosspaste.com/native-releases/3.0.0.2",
            )
            rc_rev_mismatch = ar.main(
                [
                    "stage",
                    "--version",
                    "3.0.0",
                    "--revision",
                    "1",
                    "--channel",
                    "native-preview",
                    "--macos-dir",
                    str(mac),
                    "--windows-dir",
                    str(win_wrong_rev),
                    "--output-dir",
                    str(tmp / "out-rev"),
                ]
            )
            self.assertNotEqual(rc_rev_mismatch, 0)

    def test_production_staging_requires_signed_feeds_and_linux_repos(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            base_url = "https://oss.crosspaste.com/3.0.0.1"
            mac = _make_macos_bundle(tmp / "mac", version="3.0.0", revision=1, base_url=base_url)
            win = _make_windows_bundle(tmp / "win", version="3.0.0", revision=1, base_url=base_url)
            lin = _make_linux_bundle(tmp / "lin", version="3.0.0", revision=1)

            # Remove Windows appcast to simulate missing WINDOWS_SPARKLE_PRIVATE_ED_KEY.
            (win / "appcast-windows.xml").unlink()
            rc_missing_appcast = ar.main(
                [
                    "stage",
                    "--version",
                    "3.0.0",
                    "--revision",
                    "1",
                    "--channel",
                    "production",
                    "--macos-dir",
                    str(mac),
                    "--windows-dir",
                    str(win),
                    "--linux-dir",
                    str(lin),
                    "--require-all-platforms",
                    "--output-dir",
                    str(tmp / "out-missing-win-appcast"),
                ]
            )
            self.assertNotEqual(rc_missing_appcast, 0)

            # Restore Windows appcast -> full production staging succeeds and verifies cleanly.
            _make_windows_bundle(tmp / "win2", version="3.0.0", revision=1, base_url=base_url)
            out_prod = tmp / "out-prod-ok"
            self.assertEqual(
                ar.main(
                    [
                        "stage",
                        "--version",
                        "3.0.0",
                        "--revision",
                        "1",
                        "--channel",
                        "production",
                        "--macos-dir",
                        str(mac),
                        "--windows-dir",
                        str(tmp / "win2"),
                        "--linux-dir",
                        str(lin),
                        "--require-all-platforms",
                        "--output-dir",
                        str(out_prod),
                    ]
                ),
                0,
            )
            self.assertEqual(
                ar.main(
                    [
                        "verify-staging",
                        "--staging-dir",
                        str(out_prod / "site-staging"),
                        "--release-dir",
                        str(out_prod / "release"),
                        "--version",
                        "3.0.0",
                        "--revision",
                        "1",
                        "--channel",
                        "production",
                        "--require-all-platforms",
                    ]
                ),
                0,
            )

    def test_rejects_unsigned_windows_bundle_missing_version_metadata(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            win = _make_windows_bundle(
                tmp / "win",
                version="3.0.0",
                revision=2,
                base_url="https://oss.crosspaste.com/native-releases/3.0.0.2",
            )
            # Simulate an unsigned Windows bundle lacking metadata.properties & desktop.json.
            (win / "appcast-windows.xml").unlink()
            (win / "metadata.properties").unlink()
            (win / "desktop.json").unlink()

            rc = ar.main(
                [
                    "stage",
                    "--version",
                    "3.0.0",
                    "--revision",
                    "1",
                    "--channel",
                    "native-preview",
                    "--windows-dir",
                    str(win),
                    "--output-dir",
                    str(tmp / "out-no-meta"),
                ]
            )
            self.assertNotEqual(rc, 0)

    def test_windows_portable_zip_kotlin_upgrade_contract(self) -> None:
        base_url = "https://oss.crosspaste.com/native-releases/3.0.0.1"
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)

            # Valid x64 + ARM64 portable ZIPs with Kotlin-compatible naming and `bin/` layout pass.
            win_ok = _make_windows_bundle(
                tmp / "win-ok",
                version="3.0.0",
                revision=1,
                base_url=base_url,
                include_arm64_zip=True,
            )
            self.assertEqual(
                ar.main(
                    [
                        "stage",
                        "--version",
                        "3.0.0",
                        "--revision",
                        "1",
                        "--channel",
                        "native-preview",
                        "--windows-dir",
                        str(win_ok),
                        "--output-dir",
                        str(tmp / "out-ok"),
                    ]
                ),
                0,
            )

            # Reject legacy-incompatible `crosspaste-3.0.0-windows-x64.zip` filename.
            win_bad_name = _make_windows_bundle(
                tmp / "win-bad-name",
                version="3.0.0",
                revision=1,
                base_url=base_url,
                zip_name="crosspaste-3.0.0-windows-x64.zip",
            )
            self.assertNotEqual(
                ar.main(
                    [
                        "stage",
                        "--version",
                        "3.0.0",
                        "--revision",
                        "1",
                        "--channel",
                        "native-preview",
                        "--windows-dir",
                        str(win_bad_name),
                        "--output-dir",
                        str(tmp / "out-bad-name"),
                    ]
                ),
                0,
            )

            # Reject flat root `CrossPaste.exe` layout, wrong CLI path (`bin/bin/` instead of `app/bin/`),
            # root Sparkle key, invalid/missing `bin/NetSparkle_Ed25519.pub` when portable appcast is staged,
            # PDB symbols, and zip-slip.
            invalid_cases = {
                "flat-layout": {
                    "CrossPaste.exe": b"MZ-gui",
                    "crosspaste_ffi.dll": b"MZ-ffi",
                    "bin/crosspaste-cli.exe": b"MZ-cli",
                    "LICENSE": b"AGPL-3.0",
                },
                "wrong-cli-path": {
                    "bin/CrossPaste.exe": b"MZ-gui",
                    "bin/crosspaste_ffi.dll": b"MZ-ffi",
                    "bin/bin/crosspaste-cli.exe": b"MZ-cli",
                    "bin/LICENSE": b"AGPL-3.0",
                    "bin/Assets/Icons/crosspaste.ico": b"ICO",
                    "bin/NetSparkle_Ed25519.pub": (DUMMY_ED25519_PUB_B64 + "\n").encode("utf-8"),
                    "LICENSE": b"AGPL-3.0",
                },
                "root-sparkle-key": {
                    "bin/CrossPaste.exe": b"MZ-gui",
                    "bin/crosspaste_ffi.dll": b"MZ-ffi",
                    "app/bin/crosspaste-cli.exe": b"MZ-cli",
                    "bin/LICENSE": b"AGPL-3.0",
                    "bin/Assets/Icons/crosspaste.ico": b"ICO",
                    "bin/NetSparkle_Ed25519.pub": (DUMMY_ED25519_PUB_B64 + "\n").encode("utf-8"),
                    "NetSparkle_Ed25519.pub": (DUMMY_ED25519_PUB_B64 + "\n").encode("utf-8"),
                    "LICENSE": b"AGPL-3.0",
                },
                "missing-sparkle-key-with-portable-appcast": {
                    "bin/CrossPaste.exe": b"MZ-gui",
                    "bin/crosspaste_ffi.dll": b"MZ-ffi",
                    "app/bin/crosspaste-cli.exe": b"MZ-cli",
                    "bin/LICENSE": b"AGPL-3.0",
                    "bin/Assets/Icons/crosspaste.ico": b"ICO",
                    "LICENSE": b"AGPL-3.0",
                },
                "malformed-sparkle-key": {
                    "bin/CrossPaste.exe": b"MZ-gui",
                    "bin/crosspaste_ffi.dll": b"MZ-ffi",
                    "app/bin/crosspaste-cli.exe": b"MZ-cli",
                    "bin/LICENSE": b"AGPL-3.0",
                    "bin/Assets/Icons/crosspaste.ico": b"ICO",
                    "bin/NetSparkle_Ed25519.pub": b"not-valid-base64!!!",
                    "LICENSE": b"AGPL-3.0",
                },
                "leaked-pdb": {
                    "bin/CrossPaste.exe": b"MZ-gui",
                    "bin/crosspaste_ffi.dll": b"MZ-ffi",
                    "app/bin/crosspaste-cli.exe": b"MZ-cli",
                    "bin/LICENSE": b"AGPL-3.0",
                    "bin/Assets/Icons/crosspaste.ico": b"ICO",
                    "bin/NetSparkle_Ed25519.pub": (DUMMY_ED25519_PUB_B64 + "\n").encode("utf-8"),
                    "bin/CrossPaste.pdb": b"pdb",
                    "LICENSE": b"AGPL-3.0",
                },
                "zip-slip": {
                    "bin/CrossPaste.exe": b"MZ-gui",
                    "bin/crosspaste_ffi.dll": b"MZ-ffi",
                    "app/bin/crosspaste-cli.exe": b"MZ-cli",
                    "bin/LICENSE": b"AGPL-3.0",
                    "bin/Assets/Icons/crosspaste.ico": b"ICO",
                    "bin/NetSparkle_Ed25519.pub": (DUMMY_ED25519_PUB_B64 + "\n").encode("utf-8"),
                    "../escape.txt": b"bad",
                    "LICENSE": b"AGPL-3.0",
                },
                "outside-app-owned-paths": {
                    "bin/CrossPaste.exe": b"MZ-gui",
                    "bin/crosspaste_ffi.dll": b"MZ-ffi",
                    "app/bin/crosspaste-cli.exe": b"MZ-cli",
                    "bin/LICENSE": b"AGPL-3.0",
                    "bin/Assets/Icons/crosspaste.ico": b"ICO",
                    "bin/NetSparkle_Ed25519.pub": (DUMMY_ED25519_PUB_B64 + "\n").encode("utf-8"),
                    "unexpected-root.txt": b"bad",
                    "LICENSE": b"AGPL-3.0",
                },
            }
            for case_name, entries in invalid_cases.items():
                win_bad = _make_windows_bundle(
                    tmp / f"win-{case_name}",
                    version="3.0.0",
                    revision=1,
                    base_url=base_url,
                    zip_entries=entries,
                )
                rc = ar.main(
                    [
                        "stage",
                        "--version",
                        "3.0.0",
                        "--revision",
                        "1",
                        "--channel",
                        "native-preview",
                        "--windows-dir",
                        str(win_bad),
                        "--output-dir",
                        str(tmp / f"out-{case_name}"),
                    ]
                )
                self.assertNotEqual(rc, 0, f"Expected staging to reject invalid portable ZIP case: {case_name}")

    def test_plan_package_sync_splits_matching_server_copies_and_fallbacks(self) -> None:
        manifest = {
            "release": {
                "crosspaste_3.0.0-4_amd64.deb": {"size": 1024, "sha256": "a" * 64},
                "crosspaste-3.0.0-4.x86_64.rpm": {"size": 2048, "sha256": "b" * 64},
                "mismatch.deb": {"size": 512, "sha256": "c" * 64},
            },
            "packages": {
                "debian/pool/main/c/crosspaste/crosspaste_3.0.0-4_amd64.deb": {
                    "size": 1024,
                    "sha256": "a" * 64,
                },
                "rpm/crosspaste-3.0.0-4.x86_64.rpm": {
                    "size": 2048,
                    "sha256": "b" * 64,
                },
                "debian/pool/main/c/crosspaste/mismatch.deb": {
                    "size": 512,
                    "sha256": "d" * 64,
                },
                "rpm/repo-only.rpm": {
                    "size": 999,
                    "sha256": "e" * 64,
                },
            },
        }
        with tempfile.TemporaryDirectory() as td:
            tmp = Path(td)
            manifest_path = tmp / "manifest.json"
            manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
            copy_out = tmp / "server-copy.tsv"
            upload_out = tmp / "upload.txt"

            rc = ar.main(
                [
                    "plan-package-sync",
                    "--manifest",
                    str(manifest_path),
                    "--server-copy-out",
                    str(copy_out),
                    "--upload-out",
                    str(upload_out),
                ]
            )
            self.assertEqual(rc, 0)
            self.assertEqual(
                copy_out.read_text(encoding="utf-8").splitlines(),
                [
                    "crosspaste_3.0.0-4_amd64.deb\tdebian/pool/main/c/crosspaste/crosspaste_3.0.0-4_amd64.deb",
                    "crosspaste-3.0.0-4.x86_64.rpm\trpm/crosspaste-3.0.0-4.x86_64.rpm",
                ],
            )
            self.assertEqual(
                upload_out.read_text(encoding="utf-8").splitlines(),
                [
                    "debian/pool/main/c/crosspaste/mismatch.deb",
                    "rpm/repo-only.rpm",
                ],
            )


class TestReleaseWorkflowSafetyPolicies(unittest.TestCase):
    def test_stage_and_publish_workflows_are_manual_and_isolated(self) -> None:
        for name, confirm_token in (
            ("stage-release.yml", "STAGE-PRODUCTION"),
            ("publish-release.yml", "PUBLISH-PRODUCTION-SITE"),
        ):
            wf_path = REPO_ROOT / ".github" / "workflows" / name
            self.assertTrue(wf_path.is_file(), f"Missing workflow {wf_path}")
            text = wf_path.read_text(encoding="utf-8")
            on_section = text.split("\njobs:", 1)[0]
            self.assertIn("workflow_dispatch:", on_section)
            self.assertNotRegex(on_section, r"(?m)^\s*(push|pull_request|release):")
            self.assertIn("default: native-preview", text)
            self.assertIn(confirm_token, text)
            self.assertIn("concurrency:", text)

        stage_text = (REPO_ROOT / ".github" / "workflows" / "stage-release.yml").read_text(
            encoding="utf-8"
        )
        # Refuse overwriting already-staged snapshots or versioned downloads via fail-closed `ossutil ls`
        # (never `ossutil stat`, which fails with 403 without GetObjectACL).
        self.assertIn('STAGING_MARKER_URI="oss://${BUCKET}/${STAGING_PREFIX}/staging-complete"', stage_text)
        self.assertIn('RELEASE_CHECKSUM_URI="oss://${BUCKET}/${RELEASE_PREFIX}/checksum.txt"', stage_text)
        self.assertIn("cmp -s remote-checksum.txt staged/release/checksum.txt", stage_text)
        self.assertIn('--exclude "checksum.txt"', stage_text)
        self.assertIn("--bigfile-threshold=4194304", stage_text)
        self.assertIn("--part-size=4194304", stage_text)
        self.assertIn("plan-package-sync", stage_text)
        self.assertLess(
            stage_text.index('--exclude "checksum.txt"'),
            stage_text.index("Writing release checksum.txt"),
        )
        self.assertNotIn("ossutil stat", stage_text)

        publish_text = (REPO_ROOT / ".github" / "workflows" / "publish-release.yml").read_text(
            encoding="utf-8"
        )
        # Packages MUST be copied before metadata; root pointers MUST be copied after non-pointer meta;
        # legacy Kotlin rollback, fail-closed `ossutil ls`, and stale feed/repo pruning must stay wired.
        self.assertLess(
            publish_text.index("Pass 1 - Publish immutable packages"),
            publish_text.index("Pass 2 - Publish mutable update metadata"),
        )
        self.assertLess(
            publish_text.index("Pass 2a: Copying non-pointer meta/ files"),
            publish_text.index("Pass 2b: Copying root index/signature pointers last"),
        )
        self.assertIn("allow_legacy_rollback:", publish_text)
        self.assertIn("appcast-windows-portable.xml", publish_text)
        self.assertIn("prune-feeds.txt", publish_text)
        self.assertIn("prune-repos.txt", publish_text)
        self.assertIn('"debian/InRelease"', publish_text)
        self.assertIn('elif exp_chan != "production":', publish_text)
        self.assertIn('managed_repos = ("debian/dists", "rpm/repodata")', publish_text)
        self.assertNotIn("ossutil stat", publish_text)
        self.assertNotIn("ossutil ls \"oss://${BUCKET}/${STAGING_PREFIX}/packages/\" || true", publish_text)

        macos_text = (REPO_ROOT / ".github" / "workflows" / "macos-release.yml").read_text(
            encoding="utf-8"
        )
        self.assertIn("LEGACY_CONVEYOR_SPARKLE_PUBLIC_ED_KEY", macos_text)
        self.assertIn('LEGACY_PUB="${PUB_KEY}"', macos_text)

        win_text = (REPO_ROOT / ".github" / "workflows" / "windows-release.yml").read_text(
            encoding="utf-8"
        )
        self.assertIn("dist-windows/metadata.properties", win_text)
        self.assertIn("dist-windows/desktop.json", win_text)
        self.assertIn('EXPECTED_AMD64_ZIP="crosspaste-${VER}-${REV}-windows-amd64.zip"', win_text)
        self.assertIn('EXPECTED_STORE_BUNDLE="crosspaste-${VER}-store.msixbundle"', win_text)
        self.assertIn("dist-windows/appcast-windows-portable.xml", win_text)
        self.assertIn('^(0|[1-9][0-9]*)$', win_text)

        gh_rel_path = REPO_ROOT / ".github" / "workflows" / "github-release.yml"
        self.assertTrue(gh_rel_path.is_file(), f"Missing workflow {gh_rel_path}")
        gh_rel_text = gh_rel_path.read_text(encoding="utf-8")
        gh_rel_on = gh_rel_text.split("\njobs:", 1)[0]
        self.assertIn("workflow_dispatch:", gh_rel_on)
        self.assertNotRegex(gh_rel_on, r"(?m)^\s*(push|pull_request|release):")
        self.assertIn("default: native-preview", gh_rel_text)
        self.assertIn("default: true", gh_rel_text)
        self.assertIn("PUBLISH-GITHUB-RELEASE", gh_rel_text)
        self.assertIn("concurrency:", gh_rel_text)
        self.assertIn("plan-github-release", gh_rel_text)
        self.assertIn("verify-release-downloads", gh_rel_text)
        self.assertIn("--exclude-store-packages", gh_rel_text)
        self.assertIn("--github-assets-dir github-release-assets", gh_rel_text)
        self.assertIn("--clean", gh_rel_text)
        self.assertIn('ASSET_PATHS+=("github-release-assets/${fname}")', gh_rel_text)
        self.assertIn("render-release-notes", gh_rel_text)
        self.assertIn("staging-complete", gh_rel_text)
        self.assertIn("git ls-remote --tags origin", gh_rel_text)
        self.assertIn('gh api --paginate "repos/${REPO}/releases"', gh_rel_text)
        self.assertNotIn("ossutil stat", gh_rel_text)

        ossutil_action_path = REPO_ROOT / ".github" / "actions" / "setup-ossutil" / "action.yml"
        self.assertTrue(ossutil_action_path.is_file(), f"Missing action {ossutil_action_path}")
        ossutil_action_text = ossutil_action_path.read_text(encoding="utf-8")
        self.assertIn('using: "composite"', ossutil_action_text)
        self.assertIn(
            "https://gosspublic.alicdn.com/ossutil/1.7.19/ossutil-v1.7.19-linux-amd64.zip",
            ossutil_action_text,
        )
        self.assertIn(
            "dcc512e4a893e16bbee63bc769339d8e56b21744fd83c8212a9d8baf28767343",
            ossutil_action_text,
        )
        self.assertIn("sha256sum -c", ossutil_action_text)
        for wf_name, wf_text in (
            ("stage-release.yml", stage_text),
            ("publish-release.yml", publish_text),
            ("github-release.yml", gh_rel_text),
        ):
            self.assertIn("uses: ./.github/actions/setup-ossutil", wf_text, wf_name)
            self.assertNotIn("manyuanrong/setup-ossutil", wf_text, wf_name)

    def test_stage_includes_windows_store_msixbundle_and_checksum(self) -> None:
        with tempfile.TemporaryDirectory(prefix="cp-stage-bundle-") as tmp:
            tmp_dir = Path(tmp)
            win_dir = _make_windows_bundle(
                tmp_dir / "windows",
                version="3.0.0",
                revision=1,
                base_url="https://oss.crosspaste.com/native-releases/3.0.0.1",
                include_arm64_zip=True,
                include_msixbundle=True,
            )
            out_dir = tmp_dir / "staged"
            rc = ar.main(
                [
                    "stage",
                    "--version",
                    "3.0.0",
                    "--revision",
                    "1",
                    "--channel",
                    "native-preview",
                    "--windows-dir",
                    str(win_dir),
                    "--output-dir",
                    str(out_dir),
                    "--clean",
                ]
            )
            self.assertEqual(rc, 0)
            self.assertTrue((out_dir / "release" / "crosspaste-3.0.0-store.msixbundle").is_file())
            self.assertTrue((out_dir / "release" / "crosspaste-3.0.0-store.arm64.msix").is_file())
            checksum_text = (out_dir / "release" / "checksum.txt").read_text(encoding="utf-8")
            self.assertIn("  crosspaste-3.0.0-store.msixbundle\n", checksum_text)
            self.assertIn("  crosspaste-3.0.0-store.arm64.msix\n", checksum_text)
            rc = ar.main(
                [
                    "verify-staging",
                    "--staging-dir",
                    str(out_dir / "site-staging"),
                    "--release-dir",
                    str(out_dir / "release"),
                    "--version",
                    "3.0.0",
                    "--revision",
                    "1",
                    "--channel",
                    "native-preview",
                ]
            )
            self.assertEqual(rc, 0)


class TestGitHubReleaseHelpers(unittest.TestCase):
    def test_plan_github_release_enforces_channel_tags_and_guards(self) -> None:
        preview_default = ar.plan_github_release(full_version="3.0.0.1", channel="native-preview")
        self.assertEqual(preview_default.tag, "3.0.0.1-preview")
        self.assertEqual(preview_default.title, "3.0.0.1-preview")
        self.assertTrue(preview_default.prerelease)
        self.assertTrue(preview_default.draft)
        self.assertFalse(preview_default.require_all_platforms)
        self.assertEqual(preview_default.oss.release_prefix, "native-releases/3.0.0.1")

        beta = ar.plan_github_release(
            full_version="3.0.0.1",
            channel="native-preview",
            tag="v3.0.0-beta.1",
            title="CrossPaste 3.0.0 Beta 1",
            draft=False,
        )
        self.assertEqual(beta.tag, "v3.0.0-beta.1")
        self.assertEqual(beta.title, "CrossPaste 3.0.0 Beta 1")
        self.assertTrue(beta.prerelease)
        self.assertFalse(beta.draft)

        beta_no_v = ar.plan_github_release(
            full_version="3.0.0.1",
            channel="native-preview",
            tag="3.0.0-beta.1",
        )
        self.assertEqual(beta_no_v.tag, "3.0.0-beta.1")
        self.assertTrue(beta_no_v.prerelease)

        # Preview must not squat any bare production version tag (same or different revision/version).
        for prod_tag in ("3.0.0.1", "3.0.0.2", "3.0.1.0"):
            with self.assertRaises(ValueError):
                ar.plan_github_release(
                    full_version="3.0.0.1",
                    channel="native-preview",
                    tag=prod_tag,
                )

        # Invalid git tags and multiline titles must be rejected.
        for bad_tag in ("../evil", "v3..0", "v3.0.", "v3.0.lock", "-leading-dash", "has space"):
            with self.assertRaises(ValueError):
                ar.plan_github_release(
                    full_version="3.0.0.1",
                    channel="native-preview",
                    tag=bad_tag,
                )
        with self.assertRaises(ValueError):
            ar.plan_github_release(
                full_version="3.0.0.1",
                channel="native-preview",
                title="line1\nline2",
            )

        # Production requires explicit confirmation and exact full_version tag.
        with self.assertRaises(ValueError):
            ar.plan_github_release(full_version="3.0.0.1", channel="production")
        with self.assertRaises(ValueError):
            ar.plan_github_release(
                full_version="3.0.0.1",
                channel="production",
                tag="v3.0.0.1",
                confirm_production="PUBLISH-GITHUB-RELEASE",
            )

        prod = ar.plan_github_release(
            full_version="3.0.0.1",
            channel="production",
            draft=False,
            confirm_production="PUBLISH-GITHUB-RELEASE",
        )
        self.assertEqual(prod.tag, "3.0.0.1")
        self.assertFalse(prod.prerelease)
        self.assertFalse(prod.draft)
        self.assertTrue(prod.require_all_platforms)
        self.assertEqual(prod.oss.release_prefix, "3.0.0.1")

    def test_verify_release_downloads_checks_manifest_checksum_and_tampering(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            base_url = "https://oss.crosspaste.com/3.0.0.1"
            mac = _make_macos_bundle(tmp / "mac", version="3.0.0", revision=1, base_url=base_url)
            win = _make_windows_bundle(tmp / "win", version="3.0.0", revision=1, base_url=base_url)
            lin = _make_linux_bundle(tmp / "lin", version="3.0.0", revision=1)
            out = tmp / "staged"

            self.assertEqual(
                ar.main(
                    [
                        "stage",
                        "--version",
                        "3.0.0",
                        "--revision",
                        "1",
                        "--channel",
                        "production",
                        "--macos-dir",
                        str(mac),
                        "--windows-dir",
                        str(win),
                        "--linux-dir",
                        str(lin),
                        "--require-all-platforms",
                        "--output-dir",
                        str(out),
                    ]
                ),
                0,
            )

            files_out = tmp / "verified-files.txt"
            manifest_path = out / "site-staging" / "meta" / "manifest.json"
            release_dir = out / "release"
            self.assertEqual(
                ar.main(
                    [
                        "verify-release-downloads",
                        "--release-dir",
                        str(release_dir),
                        "--manifest",
                        str(manifest_path),
                        "--full-version",
                        "3.0.0.1",
                        "--channel",
                        "production",
                        "--bucket",
                        "crosspaste-desktop",
                        "--require-all-platforms",
                        "--files-out",
                        str(files_out),
                    ]
                ),
                0,
            )
            listed = files_out.read_text(encoding="utf-8").splitlines()
            self.assertIn("checksum.txt", listed)
            self.assertIn("CrossPaste-3.0.0-macos-universal.dmg", listed)
            self.assertIn("crosspaste-3.0.0-1-windows-amd64.zip", listed)

            # Channel mismatch must fail.
            self.assertNotEqual(
                ar.main(
                    [
                        "verify-release-downloads",
                        "--release-dir",
                        str(release_dir),
                        "--manifest",
                        str(manifest_path),
                        "--full-version",
                        "3.0.0.1",
                        "--channel",
                        "native-preview",
                    ]
                ),
                0,
            )

            # Extra stray file must fail.
            extra = release_dir / "unexpected.bin"
            extra.write_bytes(b"stray")
            self.assertNotEqual(
                ar.main(
                    [
                        "verify-release-downloads",
                        "--release-dir",
                        str(release_dir),
                        "--manifest",
                        str(manifest_path),
                        "--full-version",
                        "3.0.0.1",
                        "--channel",
                        "production",
                    ]
                ),
                0,
            )
            extra.unlink()

            # Tampered artifact bytes must fail.
            dmg = release_dir / "CrossPaste-3.0.0-macos-universal.dmg"
            dmg.write_bytes(b"tampered-dmg-bytes")
            self.assertNotEqual(
                ar.main(
                    [
                        "verify-release-downloads",
                        "--release-dir",
                        str(release_dir),
                        "--manifest",
                        str(manifest_path),
                        "--full-version",
                        "3.0.0.1",
                        "--channel",
                        "production",
                    ]
                ),
                0,
            )

    def test_verify_release_downloads_excludes_store_msix_for_github_release(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            base_url = "https://oss.crosspaste.com/3.0.0.1"
            mac = _make_macos_bundle(tmp / "mac", version="3.0.0", revision=1, base_url=base_url)
            win = _make_windows_bundle(
                tmp / "win",
                version="3.0.0",
                revision=1,
                base_url=base_url,
                include_arm64_zip=True,
                include_msixbundle=True,
            )
            lin = _make_linux_bundle(tmp / "lin", version="3.0.0", revision=1)
            out = tmp / "staged"

            self.assertEqual(
                ar.main(
                    [
                        "stage",
                        "--version",
                        "3.0.0",
                        "--revision",
                        "1",
                        "--channel",
                        "production",
                        "--macos-dir",
                        str(mac),
                        "--windows-dir",
                        str(win),
                        "--linux-dir",
                        str(lin),
                        "--require-all-platforms",
                        "--output-dir",
                        str(out),
                    ]
                ),
                0,
            )

            manifest_path = out / "site-staging" / "meta" / "manifest.json"
            release_dir = out / "release"
            gh_assets = tmp / "github-release-assets"
            files_out = tmp / "verified-files.txt"

            # --exclude-store-packages without --github-assets-dir must fail closed.
            self.assertNotEqual(
                ar.main(
                    [
                        "verify-release-downloads",
                        "--release-dir",
                        str(release_dir),
                        "--manifest",
                        str(manifest_path),
                        "--full-version",
                        "3.0.0.1",
                        "--channel",
                        "production",
                        "--exclude-store-packages",
                    ]
                ),
                0,
            )

            # Overlapping --github-assets-dir with --release-dir, --manifest/staging tree (including
            # sibling packages/), or an isolated fake cwd / ancestor must fail closed even when
            # --clean is passed, without ever invoking shutil.rmtree.
            fake_cwd = tmp / "fake-workspace" / "repo"
            fake_cwd.mkdir(parents=True)
            fake_cwd_sentinel = fake_cwd / "sentinel.txt"
            fake_cwd_sentinel.write_text("safe", encoding="utf-8")
            with (
                mock.patch.object(ar.Path, "cwd", return_value=fake_cwd),
                mock.patch.object(ar.shutil, "rmtree") as mock_rmtree,
            ):
                for forbidden_dir in (
                    release_dir,
                    out / "site-staging",
                    out / "site-staging" / "packages",
                    fake_cwd,
                    fake_cwd.parent,
                ):
                    self.assertNotEqual(
                        ar.main(
                            [
                                "verify-release-downloads",
                                "--release-dir",
                                str(release_dir),
                                "--manifest",
                                str(manifest_path),
                                "--full-version",
                                "3.0.0.1",
                                "--channel",
                                "production",
                                "--exclude-store-packages",
                                "--github-assets-dir",
                                str(forbidden_dir),
                                "--clean",
                            ]
                        ),
                        0,
                        f"Expected --github-assets-dir={forbidden_dir} to be rejected",
                    )
                mock_rmtree.assert_not_called()
            self.assertTrue(manifest_path.is_file())
            self.assertTrue((out / "site-staging" / "packages").is_dir())
            self.assertTrue(fake_cwd_sentinel.is_file())

            # Pre-existing --github-assets-dir must fail closed unless --clean is passed.
            existing_dir = tmp / "existing-assets"
            existing_dir.mkdir()
            sentinel = existing_dir / "keep.txt"
            sentinel.write_text("keep", encoding="utf-8")
            self.assertNotEqual(
                ar.main(
                    [
                        "verify-release-downloads",
                        "--release-dir",
                        str(release_dir),
                        "--manifest",
                        str(manifest_path),
                        "--full-version",
                        "3.0.0.1",
                        "--channel",
                        "production",
                        "--exclude-store-packages",
                        "--github-assets-dir",
                        str(existing_dir),
                    ]
                ),
                0,
            )
            self.assertTrue(sentinel.is_file())

            # Passing --clean replaces an existing non-overlapping directory cleanly, and works
            # in the flat github-release.yml workspace layout where staged-manifest.json sits next
            # to downloaded-release/ and github-release-assets/.
            flat_workspace = tmp / "runner-workspace"
            flat_workspace.mkdir()
            flat_manifest = flat_workspace / "staged-manifest.json"
            shutil.copy2(manifest_path, flat_manifest)
            flat_gh_assets = flat_workspace / "github-release-assets"
            flat_gh_assets.mkdir()
            (flat_gh_assets / "stale.txt").write_text("stale", encoding="utf-8")
            self.assertEqual(
                ar.main(
                    [
                        "verify-release-downloads",
                        "--release-dir",
                        str(release_dir),
                        "--manifest",
                        str(flat_manifest),
                        "--full-version",
                        "3.0.0.1",
                        "--channel",
                        "production",
                        "--exclude-store-packages",
                        "--github-assets-dir",
                        str(flat_gh_assets),
                        "--clean",
                    ]
                ),
                0,
            )
            self.assertFalse((flat_gh_assets / "stale.txt").exists())
            self.assertTrue((flat_gh_assets / "checksum.txt").is_file())

            # Clean GitHub Release staging excludes unsigned Store packages while preserving OSS.
            self.assertEqual(
                ar.main(
                    [
                        "verify-release-downloads",
                        "--release-dir",
                        str(release_dir),
                        "--manifest",
                        str(manifest_path),
                        "--full-version",
                        "3.0.0.1",
                        "--channel",
                        "production",
                        "--bucket",
                        "crosspaste-desktop",
                        "--require-all-platforms",
                        "--exclude-store-packages",
                        "--github-assets-dir",
                        str(gh_assets),
                        "--files-out",
                        str(files_out),
                    ]
                ),
                0,
            )

            listed = files_out.read_text(encoding="utf-8").splitlines()
            self.assertIn("checksum.txt", listed)
            self.assertIn("CrossPaste-3.0.0-windows-x64-setup.exe", listed)
            self.assertIn("crosspaste-3.0.0-1-windows-amd64.zip", listed)
            self.assertIn("crosspaste-3.0.0-1-windows-arm64.zip", listed)
            for store_pkg in (
                "crosspaste-3.0.0-store.x64.msix",
                "crosspaste-3.0.0-store.arm64.msix",
                "crosspaste-3.0.0-store.msixbundle",
            ):
                self.assertNotIn(store_pkg, listed)
                self.assertFalse((gh_assets / store_pkg).exists())
                # Original OSS release dir keeps Store packages intact for publish-msstore.sh.
                self.assertTrue((release_dir / store_pkg).is_file())

            gh_checksums = ar.verify_checksum_file(gh_assets / "checksum.txt", gh_assets)
            self.assertEqual(set(gh_checksums.keys()), set(listed) - {"checksum.txt"})

            # Tampering with an excluded Store package in OSS downloads must still be caught.
            (release_dir / "crosspaste-3.0.0-store.msixbundle").write_bytes(b"tampered-store")
            self.assertNotEqual(
                ar.main(
                    [
                        "verify-release-downloads",
                        "--release-dir",
                        str(release_dir),
                        "--manifest",
                        str(manifest_path),
                        "--full-version",
                        "3.0.0.1",
                        "--channel",
                        "production",
                        "--exclude-store-packages",
                        "--github-assets-dir",
                        str(tmp / "github-release-assets-2"),
                    ]
                ),
                0,
            )

    def test_render_github_release_notes_extracts_changelog_and_preview_banner(self) -> None:
        ws_version = ar.read_workspace_version(REPO_ROOT / "Cargo.toml")
        full_version = f"{ws_version}.1"
        repo_changelog = REPO_ROOT / "CHANGELOG.md"
        prod_notes = ar.render_github_release_notes(
            changelog_path=repo_changelog,
            version=ws_version,
            full_version=full_version,
            channel="production",
            prerelease=False,
        )
        self.assertNotIn("Pre-release preview", prod_notes)
        self.assertIn("# Highlights", prod_notes)
        self.assertNotIn("# [2.3.2]", prod_notes)
        self.assertIn("checksum.txt", prod_notes)

        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            manifest_path = tmp / "manifest.json"
            manifest_path.write_text(
                json.dumps(
                    {
                        "platforms": ["linux", "macos", "windows"],
                        "release": {
                            "checksum.txt": {"size": 10, "sha256": "0" * 64},
                            "a.dmg": {"size": 20, "sha256": "1" * 64},
                            "b.exe": {"size": 30, "sha256": "2" * 64},
                        },
                    }
                ),
                encoding="utf-8",
            )
            out_md = tmp / "notes.md"
            self.assertEqual(
                ar.main(
                    [
                        "render-release-notes",
                        "--changelog",
                        str(repo_changelog),
                        "--version",
                        ws_version,
                        "--full-version",
                        full_version,
                        "--channel",
                        "native-preview",
                        "--prerelease",
                        "--manifest",
                        str(manifest_path),
                        "--output",
                        str(out_md),
                    ]
                ),
                0,
            )
            preview_notes = out_md.read_text(encoding="utf-8")
            self.assertIn(f"Pre-release preview (`{full_version}`)", preview_notes)
            self.assertIn("`linux, macos, windows` (2 downloadable artifact(s) + `checksum.txt`)", preview_notes)

            # With --exclude-store-packages, Store-only MSIX packages are omitted from the count
            # and Windows installation guidance reflects only actual manifest artifacts without
            # claiming unverified Authenticode signing or unbuilt architectures.
            manifest_with_store = tmp / "manifest-store.json"
            manifest_with_store.write_text(
                json.dumps(
                    {
                        "platforms": ["linux", "macos", "windows"],
                        "release": {
                            "checksum.txt": {"size": 10, "sha256": "0" * 64},
                            f"CrossPaste-{ws_version}-windows-x64-setup.exe": {"size": 20, "sha256": "1" * 64},
                            f"crosspaste-{ws_version}-1-windows-amd64.zip": {"size": 25, "sha256": "5" * 64},
                            f"crosspaste-{ws_version}-store.x64.msix": {"size": 30, "sha256": "2" * 64},
                            f"crosspaste-{ws_version}-store.arm64.msix": {"size": 31, "sha256": "3" * 64},
                            f"crosspaste-{ws_version}-store.msixbundle": {"size": 60, "sha256": "4" * 64},
                        },
                    }
                ),
                encoding="utf-8",
            )
            filtered_notes = ar.render_github_release_notes(
                changelog_path=repo_changelog,
                version=ws_version,
                full_version=full_version,
                channel="production",
                prerelease=False,
                manifest_path=manifest_with_store,
                exclude_store_packages=True,
            )
            self.assertIn(
                "`linux, macos, windows` (2 downloadable artifact(s) + `checksum.txt`)",
                filtered_notes,
            )
            self.assertIn(f"`CrossPaste-{ws_version}-windows-x64-setup.exe`", filtered_notes)
            self.assertIn(f"`crosspaste-{ws_version}-1-windows-amd64.zip`", filtered_notes)
            self.assertNotIn("arm64-setup.exe", filtered_notes)
            self.assertNotIn("signed `CrossPaste", filtered_notes)
            self.assertIn("Microsoft Store", filtered_notes)

            # Missing changelog section must fail.
            with self.assertRaises(ValueError):
                ar.extract_changelog_section(repo_changelog.read_text(encoding="utf-8"), "9.9.9")

    def test_dual_mode_pure_agpl_and_bundled_crossmouse_staging_and_release_notes(self) -> None:
        def write_bundled_sidecar(platform_dir: Path, os_name: str, version: str = "0.1.0") -> None:
            sidecar = {
                "schema_version": 1,
                "plugins": [
                    {
                        "id": "com.crosspaste.mouse",
                        "name": "CrossMouse",
                        "version": version,
                        "license": "LicenseRef-CrossMouse-Proprietary",
                        "license_file": "LICENSE-CrossMouse.txt",
                        "artifacts": [
                            {
                                "os": os_name,
                                "arch": ["x64"],
                                "filename": f"crossmouse-{version}-{os_name}.zip",
                                "sha256": "a" * 64,
                            }
                        ],
                    }
                ],
            }
            (platform_dir / "bundled-plugins.json").write_text(
                json.dumps(sidecar, indent=2) + "\n", encoding="utf-8"
            )

        bundled_zip_entries = {
            "bin/CrossPaste.exe": b"MZ-gui",
            "bin/crosspaste_ffi.dll": b"MZ-ffi",
            "bin/LICENSE": b"AGPL-3.0",
            "bin/LICENSE-CrossMouse.txt": b"CrossMouse AGPL-3.0 Section 5 Notice",
            "bin/Assets/Icons/crosspaste.ico": b"ICO",
            "bin/NetSparkle_Ed25519.pub": (DUMMY_ED25519_PUB_B64 + "\n").encode("utf-8"),
            "bin/plugins/com.crosspaste.mouse/manifest.json": b'{"id":"com.crosspaste.mouse"}',
            "bin/plugins/com.crosspaste.mouse/crossmouse.exe": b"MZ-cm",
            "bin/plugins/com.crosspaste.mouse/crossmouse_ffi.dll": b"MZ-cm-ffi",
            "app/bin/crosspaste-cli.exe": b"MZ-cli",
            "LICENSE": b"AGPL-3.0",
        }

        with tempfile.TemporaryDirectory(prefix="cp-ar-dual-") as tmp_str:
            tmp = Path(tmp_str)
            base_url = "https://oss.crosspaste.com/native-releases/3.0.1.1"
            mac = _make_macos_bundle(tmp / "mac", version="3.0.1", revision=1, base_url=base_url)
            win = _make_windows_bundle(
                tmp / "win",
                version="3.0.1",
                revision=1,
                base_url=base_url,
                zip_entries=bundled_zip_entries,
            )
            lin = _make_linux_bundle(tmp / "lin", version="3.0.1", revision=1)
            write_bundled_sidecar(mac, "macos")
            write_bundled_sidecar(win, "windows")
            write_bundled_sidecar(lin, "linux")

            staged = tmp / "staged-bundled"
            self.assertEqual(
                ar.main(
                    [
                        "stage",
                        "--version",
                        "3.0.1",
                        "--revision",
                        "1",
                        "--channel",
                        "native-preview",
                        "--macos-dir",
                        str(mac),
                        "--windows-dir",
                        str(win),
                        "--linux-dir",
                        str(lin),
                        "--require-all-platforms",
                        "--output-dir",
                        str(staged),
                    ]
                ),
                0,
            )
            # bundled-plugins.json must NOT leak into flat downloadable release/ dir.
            self.assertFalse((staged / "release" / "bundled-plugins.json").exists())
            manifest_path = staged / "site-staging" / "meta" / "manifest.json"
            manifest = json.loads(manifest_path.read_text(encoding="utf-8"))
            self.assertEqual(len(manifest["bundled_plugins"]), 1)
            self.assertEqual(manifest["bundled_plugins"][0]["id"], "com.crosspaste.mouse")
            self.assertEqual(manifest["bundled_plugins"][0]["version"], "0.1.0")
            self.assertEqual(len(manifest["bundled_plugins"][0]["artifacts"]), 3)

            # verify-staging and verify-release-downloads (OSS -> GitHub Release mirror) pass cleanly.
            self.assertEqual(
                ar.main(
                    [
                        "verify-staging",
                        "--staging-dir",
                        str(staged / "site-staging"),
                        "--release-dir",
                        str(staged / "release"),
                        "--version",
                        "3.0.1",
                        "--revision",
                        "1",
                        "--channel",
                        "native-preview",
                        "--require-all-platforms",
                    ]
                ),
                0,
            )
            self.assertEqual(
                ar.main(
                    [
                        "verify-release-downloads",
                        "--release-dir",
                        str(staged / "release"),
                        "--manifest",
                        str(manifest_path),
                        "--full-version",
                        "3.0.1.1",
                        "--channel",
                        "native-preview",
                        "--require-all-platforms",
                    ]
                ),
                0,
            )

            # Release notes must include AGPL-3.0 Section 5 Mere Aggregation disclosure when bundled.
            changelog = tmp / "CHANGELOG.md"
            changelog.write_text("# [3.0.1] - 2026-12-29\n\n- Bundled CrossMouse support.\n", encoding="utf-8")
            bundled_notes = ar.render_github_release_notes(
                changelog_path=changelog,
                version="3.0.1",
                full_version="3.0.1.1",
                channel="native-preview",
                prerelease=True,
                manifest_path=manifest_path,
            )
            self.assertIn("AGPL-3.0 Section 5 Mere Aggregation", bundled_notes)
            self.assertIn("com.crosspaste.mouse", bundled_notes)
            self.assertIn("LICENSE-CrossMouse.txt", bundled_notes)
            self.assertIn("disabled by default", bundled_notes)

            # Pure AGPL release notes must NOT emit the CrossMouse aggregation disclosure.
            pure_manifest = tmp / "pure-manifest.json"
            pure_manifest.write_text(
                json.dumps({"platforms": ["macos", "windows", "linux"], "release": {"checksum.txt": {}}}),
                encoding="utf-8",
            )
            pure_notes = ar.render_github_release_notes(
                changelog_path=changelog,
                version="3.0.1",
                full_version="3.0.1.1",
                channel="production",
                prerelease=False,
                manifest_path=pure_manifest,
            )
            self.assertNotIn("AGPL-3.0 Section 5 Mere Aggregation", pure_notes)
            self.assertNotIn("LICENSE-CrossMouse.txt", pure_notes)

            # Cross-platform inconsistency (Linux missing bundled-plugins.json) must fail closed.
            (lin / "bundled-plugins.json").unlink()
            self.assertNotEqual(
                ar.main(
                    [
                        "stage",
                        "--version",
                        "3.0.1",
                        "--revision",
                        "1",
                        "--channel",
                        "native-preview",
                        "--macos-dir",
                        str(mac),
                        "--windows-dir",
                        str(win),
                        "--linux-dir",
                        str(lin),
                        "--output-dir",
                        str(tmp / "staged-mismatch-state"),
                    ]
                ),
                0,
            )

            # Cross-platform CrossMouse version mismatch (Linux 0.2.0 vs macOS/Windows 0.1.0) must fail closed.
            write_bundled_sidecar(lin, "linux", version="0.2.0")
            self.assertNotEqual(
                ar.main(
                    [
                        "stage",
                        "--version",
                        "3.0.1",
                        "--revision",
                        "1",
                        "--channel",
                        "native-preview",
                        "--macos-dir",
                        str(mac),
                        "--windows-dir",
                        str(win),
                        "--linux-dir",
                        str(lin),
                        "--output-dir",
                        str(tmp / "staged-mismatch-ver"),
                    ]
                ),
                0,
            )

            # Portable ZIP carrying MSIX packaging-channel.txt must fail closed.
            bad_win = _make_windows_bundle(
                tmp / "win-bad-channel",
                version="3.0.1",
                revision=1,
                base_url=base_url,
                zip_entries={**bundled_zip_entries, "bin/packaging-channel.txt": b"msstore\n"},
            )
            write_bundled_sidecar(bad_win, "windows")
            self.assertNotEqual(
                ar.main(
                    [
                        "stage",
                        "--version",
                        "3.0.1",
                        "--revision",
                        "1",
                        "--channel",
                        "native-preview",
                        "--windows-dir",
                        str(bad_win),
                        "--output-dir",
                        str(tmp / "staged-bad-channel"),
                    ]
                ),
                0,
            )


if __name__ == "__main__":
    unittest.main()
