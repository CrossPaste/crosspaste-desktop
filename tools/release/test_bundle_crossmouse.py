#!/usr/bin/env python3
"""Unit tests for optional build-time CrossMouse bundler and fail-closed verifiers."""

from __future__ import annotations

import hashlib
import http.server
import io
import json
import os
import plistlib
import stat
import struct
import sys
import tarfile
import tempfile
import threading
import unittest
import zipfile
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
sys.path.insert(0, str(SCRIPT_DIR))
import bundle_crossmouse as bc  # noqa: E402


def make_macho_thin(cpu_type: int) -> bytes:
    # Little-endian 64-bit Mach-O header (0xFEEDFACF LE -> bytes cf fa ed fe).
    return struct.pack("<IIII", 0xFEEDFACF, cpu_type, 0, 2) + b"\x00" * 16


def make_macho_universal(cpu_types: list[int]) -> bytes:
    out = bytearray(struct.pack(">II", bc.MACHO_FAT_MAGIC, len(cpu_types)))
    offset = 4096
    for cpu in cpu_types:
        out.extend(struct.pack(">IIIII", cpu, 0, offset, 32, 12))
        offset += 4096
    return bytes(out)


def make_pe_stub(machine: int) -> bytes:
    dos = bytearray(64)
    dos[0:2] = b"MZ"
    struct.pack_into("<I", dos, 60, 64)
    pe = b"PE\x00\x00" + struct.pack("<H", machine) + b"\x00" * 18
    return bytes(dos) + pe


def make_elf_stub(e_machine: int) -> bytes:
    hdr = bytearray(64)
    hdr[0:4] = b"\x7fELF"
    hdr[4] = 2  # 64-bit
    hdr[5] = 1  # little-endian
    hdr[6] = 1  # version
    struct.pack_into("<HH", hdr, 16, 3, e_machine)  # ET_DYN + machine
    return bytes(hdr)


def make_plugin_manifest(
    *,
    version: str = "0.1.0",
    min_app_version: str = "3.0.1",
    macos_arch: list[str] | None = None,
    windows_arch: list[str] | None = None,
    linux_arch: list[str] | None = None,
    macos_cmd: list[str] | None = None,
) -> dict:
    return {
        "id": bc.CROSSMOUSE_PLUGIN_ID,
        "version": version,
        "minAppVersion": min_app_version,
        "name": {"en": "CrossMouse", "zh": "CrossMouse 键鼠共享"},
        "runtime": "service",
        "headless": False,
        "capabilities": ["devices.read", "peer.psk", "clipboard.sync", "account.read"],
        "service": {
            "startupTimeoutMs": 10000,
            "shutdownTimeoutMs": 5000,
            "restartPolicy": "onFailure",
        },
        "platforms": {
            "macos": {
                "arch": macos_arch if macos_arch is not None else ["arm64", "x64"],
                "command": macos_cmd
                if macos_cmd is not None
                else ["./CrossMouse.app/Contents/MacOS/crossmouse"],
            },
            "windows": {
                "arch": windows_arch if windows_arch is not None else ["x64"],
                "command": ["./crossmouse.exe"],
            },
            "linux": {
                "arch": linux_arch if linux_arch is not None else ["x64"],
                "command": ["./crossmouse"],
            },
        },
    }


def make_synthetic_crossmouse_release_dir(
    root: Path,
    *,
    version: str = "0.1.0",
    min_app_version: str = "3.0.1",
    macos_cpus: list[int] | None = None,
    win_x64_machine: int = bc.PE_MACHINE_AMD64,
    win_arm64_machine: int = bc.PE_MACHINE_ARM64,
    linux_x64_machine: int = bc.ELF_MACHINE_X86_64,
    linux_arm64_machine: int = bc.ELF_MACHINE_AARCH64,
    include_pdb_in_win: bool = False,
) -> Path:
    root.mkdir(parents=True, exist_ok=True)
    artifacts = []

    def _add_zip_entry(zf: zipfile.ZipFile, name: str, data: bytes, mode: int = 0o100644) -> None:
        info = zipfile.ZipInfo(name)
        info.external_attr = mode << 16
        zf.writestr(info, data)

    # 1. macOS universal ZIP
    mac_name = f"crossmouse-{version}-macos-universal.zip"
    mac_zip = root / mac_name
    mac_plist = plistlib.dumps(
        {
            "CFBundleIdentifier": bc.CROSSMOUSE_PLUGIN_ID,
            "CFBundleExecutable": "crossmouse",
            "CFBundleShortVersionString": version,
            "CFBundleVersion": version,
            "LSUIElement": True,
        }
    )
    mac_bin = make_macho_universal(
        macos_cpus if macos_cpus is not None else [bc.MACHO_CPU_TYPE_X86_64, bc.MACHO_CPU_TYPE_ARM64]
    )
    mac_manifest = json.dumps(
        make_plugin_manifest(version=version, min_app_version=min_app_version), indent=2
    ).encode("utf-8")
    with zipfile.ZipFile(mac_zip, "w", compression=zipfile.ZIP_DEFLATED) as zf:
        _add_zip_entry(zf, "CrossMouse.app/Contents/Info.plist", mac_plist, 0o100644)
        _add_zip_entry(zf, "CrossMouse.app/Contents/MacOS/crossmouse", mac_bin, 0o100755)
        _add_zip_entry(zf, "CrossMouse.app/Contents/PkgInfo", b"APPL????", 0o100644)
        _add_zip_entry(zf, "manifest.json", mac_manifest, 0o100644)
    artifacts.append(
        {
            "os": "macos",
            "arch": ["arm64", "x64"],
            "filename": mac_name,
            "archiveFormat": "zip",
            "sizeBytes": mac_zip.stat().st_size,
            "sha256": bc.sha256_file(mac_zip),
            "command": ["./CrossMouse.app/Contents/MacOS/crossmouse"],
            "signed": True,
            "notarized": True,
        }
    )

    # 2. Windows x64 and arm64 ZIPs
    for arch, machine in (("x64", win_x64_machine), ("arm64", win_arm64_machine)):
        win_name = f"crossmouse-{version}-windows-{arch}.zip"
        win_zip = root / win_name
        win_manifest = json.dumps(
            make_plugin_manifest(
                version=version, min_app_version=min_app_version, windows_arch=[arch]
            ),
            indent=2,
        ).encode("utf-8")
        with zipfile.ZipFile(win_zip, "w", compression=zipfile.ZIP_DEFLATED) as zf:
            _add_zip_entry(zf, "crossmouse.exe", make_pe_stub(machine), 0o100755)
            _add_zip_entry(zf, "crossmouse_ffi.dll", make_pe_stub(machine), 0o100644)
            _add_zip_entry(zf, "manifest.json", win_manifest, 0o100644)
            if include_pdb_in_win:
                _add_zip_entry(zf, "crossmouse.pdb", b"PDB", 0o100644)
        artifacts.append(
            {
                "os": "windows",
                "arch": [arch],
                "filename": win_name,
                "archiveFormat": "zip",
                "sizeBytes": win_zip.stat().st_size,
                "sha256": bc.sha256_file(win_zip),
                "command": ["./crossmouse.exe"],
                "signed": True,
                "notarized": False,
            }
        )

    # 3. Linux x64 and arm64 tar.gz
    for arch, machine in (("x64", linux_x64_machine), ("arm64", linux_arm64_machine)):
        lin_name = f"crossmouse-{version}-linux-{arch}.tar.gz"
        lin_tar = root / lin_name
        lin_manifest = json.dumps(
            make_plugin_manifest(
                version=version, min_app_version=min_app_version, linux_arch=[arch]
            ),
            indent=2,
        ).encode("utf-8")
        elf_bytes = make_elf_stub(machine)
        with tarfile.open(lin_tar, "w:gz") as tf:
            info_bin = tarfile.TarInfo("crossmouse")
            info_bin.size = len(elf_bytes)
            info_bin.mode = 0o755
            tf.addfile(info_bin, io.BytesIO(elf_bytes))

            info_man = tarfile.TarInfo("manifest.json")
            info_man.size = len(lin_manifest)
            info_man.mode = 0o644
            tf.addfile(info_man, io.BytesIO(lin_manifest))
        artifacts.append(
            {
                "os": "linux",
                "arch": [arch],
                "filename": lin_name,
                "archiveFormat": "tar.gz",
                "sizeBytes": lin_tar.stat().st_size,
                "sha256": bc.sha256_file(lin_tar),
                "command": ["./crossmouse"],
                "signed": False,
                "notarized": False,
            }
        )

    release_manifest = {
        "schemaVersion": 1,
        "pluginId": bc.CROSSMOUSE_PLUGIN_ID,
        "version": version,
        "minAppVersion": min_app_version,
        "runtime": "service",
        "checksumsFile": "SHA256SUMS.txt",
        "artifacts": artifacts,
    }
    manifest_bytes = (json.dumps(release_manifest, indent=2) + "\n").encode("utf-8")
    (root / "release-manifest.json").write_bytes(manifest_bytes)

    sum_lines = [f"{a['sha256']}  {a['filename']}\n" for a in artifacts]
    sum_lines.append(f"{bc.sha256_bytes(manifest_bytes)}  release-manifest.json\n")
    (root / "SHA256SUMS.txt").write_text("".join(sum_lines), encoding="utf-8")
    return root


class BundleCrossMouseTests(unittest.TestCase):
    def test_prepare_and_verify_all_three_platforms_from_source_dir(self) -> None:
        with tempfile.TemporaryDirectory(prefix="cp-cm-all-") as tmp_str:
            tmp = Path(tmp_str)
            src = make_synthetic_crossmouse_release_dir(tmp / "cm-rel")

            # macOS universal (TN2206 Helpers/CrossMouse.app + rewritten command)
            mac_out = tmp / "stage-mac"
            mac_meta = tmp / "mac-meta.json"
            rc = bc.main(
                [
                    "prepare",
                    "--platform",
                    "macos",
                    "--arch",
                    "universal",
                    "--app-version",
                    "3.0.1",
                    "--source-dir",
                    str(src),
                    "--output-dir",
                    str(mac_out),
                    "--metadata-out",
                    str(mac_meta),
                    "--require-signed",
                    "--require-notarized",
                ]
            )
            self.assertEqual(rc, 0)
            self.assertTrue((mac_out / "Helpers/CrossMouse.app/Contents/MacOS/crossmouse").is_file())
            self.assertFalse((mac_out / "Resources/plugins/com.crosspaste.mouse/CrossMouse.app").exists())
            mac_manifest = json.loads(
                (mac_out / "Resources/plugins/com.crosspaste.mouse/manifest.json").read_text(encoding="utf-8")
            )
            self.assertEqual(
                mac_manifest["platforms"]["macos"]["command"],
                ["../../../Helpers/CrossMouse.app/Contents/MacOS/crossmouse"],
            )
            self.assertEqual(
                bc.main(
                    [
                        "verify-staged",
                        "--platform",
                        "macos",
                        "--arch",
                        "universal",
                        "--app-version",
                        "3.0.1",
                        "--plugin-dir",
                        str(mac_out / "Resources/plugins/com.crosspaste.mouse"),
                        "--helper-app",
                        str(mac_out / "Helpers/CrossMouse.app"),
                        "--license-file",
                        str(mac_out / "Resources/LICENSE-CrossMouse.txt"),
                    ]
                ),
                0,
            )

            # Windows x64 and arm64
            win_metas = []
            for arch in ("x64", "arm64"):
                win_out = tmp / f"stage-win-{arch}"
                win_meta = tmp / f"win-{arch}-meta.json"
                win_metas.append(win_meta)
                self.assertEqual(
                    bc.main(
                        [
                            "prepare",
                            "--platform",
                            "windows",
                            "--arch",
                            arch,
                            "--app-version",
                            "3.0.1",
                            "--source-dir",
                            str(src),
                            "--output-dir",
                            str(win_out),
                            "--metadata-out",
                            str(win_meta),
                            "--require-signed",
                        ]
                    ),
                    0,
                )
                self.assertEqual(
                    bc.main(
                        [
                            "verify-staged",
                            "--platform",
                            "windows",
                            "--arch",
                            arch,
                            "--app-version",
                            "3.0.1",
                            "--plugin-dir",
                            str(win_out / "plugins/com.crosspaste.mouse"),
                            "--license-file",
                            str(win_out / "LICENSE-CrossMouse.txt"),
                        ]
                    ),
                    0,
                )

            # Merge Windows x64 + arm64 metadata JSON
            merged_path = tmp / "win-merged.json"
            self.assertEqual(
                bc.main(
                    [
                        "merge-metadata",
                        "--input",
                        str(win_metas[0]),
                        "--input",
                        str(win_metas[1]),
                        "--output",
                        str(merged_path),
                    ]
                ),
                0,
            )
            merged_doc = json.loads(merged_path.read_text(encoding="utf-8"))
            self.assertEqual(len(merged_doc["plugins"][0]["artifacts"]), 2)

            # Linux x86_64 and aarch64
            for arch in ("x86_64", "aarch64"):
                lin_out = tmp / f"stage-linux-{arch}"
                self.assertEqual(
                    bc.main(
                        [
                            "prepare",
                            "--platform",
                            "linux",
                            "--arch",
                            arch,
                            "--app-version",
                            "3.0.1",
                            "--source-dir",
                            str(src),
                            "--output-dir",
                            str(lin_out),
                        ]
                    ),
                    0,
                )
                self.assertEqual(
                    bc.main(
                        [
                            "verify-staged",
                            "--platform",
                            "linux",
                            "--arch",
                            arch,
                            "--app-version",
                            "3.0.1",
                            "--plugin-dir",
                            str(lin_out / "plugins/com.crosspaste.mouse"),
                            "--license-file",
                            str(lin_out / "LICENSE-CrossMouse.txt"),
                        ]
                    ),
                    0,
                )

    def test_fail_closed_on_checksum_version_arch_and_unsafe_archive(self) -> None:
        with tempfile.TemporaryDirectory(prefix="cp-cm-fail-") as tmp_str:
            tmp = Path(tmp_str)

            # 1. Tampered SHA256SUMS.txt for release-manifest.json
            src_bad_sum = make_synthetic_crossmouse_release_dir(tmp / "bad-sum")
            sums_path = src_bad_sum / "SHA256SUMS.txt"
            sums_path.write_text(
                sums_path.read_text(encoding="utf-8").replace("release-manifest.json", "other.json"),
                encoding="utf-8",
            )
            with self.assertRaisesRegex(ValueError, "release-manifest.json"):
                bc.prepare_bundled_crossmouse(
                    platform="linux",
                    arch="x86_64",
                    app_version="3.0.1",
                    source_dir=src_bad_sum,
                    output_dir=tmp / "out-bad-sum",
                )

            # 2. Tampered archive bytes (size same, hash mismatched)
            src_tampered = make_synthetic_crossmouse_release_dir(tmp / "tampered")
            tar_file = src_tampered / "crossmouse-0.1.0-linux-x64.tar.gz"
            raw = bytearray(tar_file.read_bytes())
            raw[-1] ^= 0x01
            tar_file.write_bytes(bytes(raw))
            with self.assertRaisesRegex(ValueError, "SHA-256 mismatch"):
                bc.prepare_bundled_crossmouse(
                    platform="linux",
                    arch="x86_64",
                    app_version="3.0.1",
                    source_dir=src_tampered,
                    output_dir=tmp / "out-tampered",
                )

            # 3. Incompatible minAppVersion (app 3.0.0 < minAppVersion 3.0.1)
            src_ok = make_synthetic_crossmouse_release_dir(tmp / "ok")
            with self.assertRaisesRegex(ValueError, "minAppVersion"):
                bc.prepare_bundled_crossmouse(
                    platform="linux",
                    arch="x86_64",
                    app_version="3.0.0",
                    source_dir=src_ok,
                    output_dir=tmp / "out-old-app",
                )

            # 4. Missing Mach-O arm64 slice when universal requested
            src_x64_only_mac = make_synthetic_crossmouse_release_dir(
                tmp / "mac-x64-only", macos_cpus=[bc.MACHO_CPU_TYPE_X86_64]
            )
            with self.assertRaisesRegex(ValueError, "do not cover required target architecture"):
                bc.prepare_bundled_crossmouse(
                    platform="macos",
                    arch="universal",
                    app_version="3.0.1",
                    source_dir=src_x64_only_mac,
                    output_dir=tmp / "out-mac-bad",
                )

            # 5. Wrong PE arch in Windows archive (arm64 binary inside x64 archive)
            src_bad_win = make_synthetic_crossmouse_release_dir(
                tmp / "win-wrong-arch", win_x64_machine=bc.PE_MACHINE_ARM64
            )
            with self.assertRaisesRegex(ValueError, "PE architecture"):
                bc.prepare_bundled_crossmouse(
                    platform="windows",
                    arch="x64",
                    app_version="3.0.1",
                    source_dir=src_bad_win,
                    output_dir=tmp / "out-win-bad",
                )

            # 6. Wrong ELF arch in Linux archive
            src_bad_lin = make_synthetic_crossmouse_release_dir(
                tmp / "lin-wrong-arch", linux_x64_machine=bc.ELF_MACHINE_AARCH64
            )
            with self.assertRaisesRegex(ValueError, "ELF architecture"):
                bc.prepare_bundled_crossmouse(
                    platform="linux",
                    arch="x86_64",
                    app_version="3.0.1",
                    source_dir=src_bad_lin,
                    output_dir=tmp / "out-lin-bad",
                )

            # 7. PDB leaked into Windows archive must be rejected
            src_pdb = make_synthetic_crossmouse_release_dir(tmp / "win-pdb", include_pdb_in_win=True)
            with self.assertRaisesRegex(ValueError, r"\.pdb"):
                bc.prepare_bundled_crossmouse(
                    platform="windows",
                    arch="x64",
                    app_version="3.0.1",
                    source_dir=src_pdb,
                    output_dir=tmp / "out-pdb",
                )

            # 8. Symlink or traversal entry in archive rejected
            evil_zip = tmp / "evil.zip"
            with zipfile.ZipFile(evil_zip, "w") as zf:
                info = zipfile.ZipInfo("../escape.txt")
                zf.writestr(info, b"evil")
            with self.assertRaisesRegex(ValueError, "path traversal"):
                bc.extract_archive_safely(evil_zip, "zip", tmp / "evil-out")

            symlink_tar = tmp / "symlink.tar.gz"
            with tarfile.open(symlink_tar, "w:gz") as tf:
                ti = tarfile.TarInfo("link")
                ti.type = tarfile.SYMTYPE
                ti.linkname = "/etc/passwd"
                tf.addfile(ti)
            with self.assertRaisesRegex(ValueError, "non-regular"):
                bc.extract_archive_safely(symlink_tar, "tar.gz", tmp / "sym-out")

    def test_fetch_from_loopback_manifest_url_and_reject_plain_http(self) -> None:
        with tempfile.TemporaryDirectory(prefix="cp-cm-http-") as tmp_str:
            tmp = Path(tmp_str)
            src = make_synthetic_crossmouse_release_dir(tmp / "served")

            class _SilentHandler(http.server.SimpleHTTPRequestHandler):
                def __init__(self, *args, **kwargs):
                    super().__init__(*args, directory=str(src), **kwargs)

                def log_message(self, format, *args):
                    pass

            server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), _SilentHandler)
            port = server.server_address[1]
            thread = threading.Thread(target=server.serve_forever, daemon=True)
            thread.start()
            try:
                manifest_url = f"http://127.0.0.1:{port}/release-manifest.json"
                # Plain HTTP without allow_http must fail closed.
                with self.assertRaisesRegex(ValueError, "non-HTTPS"):
                    bc.prepare_bundled_crossmouse(
                        platform="linux",
                        arch="x86_64",
                        app_version="3.0.1",
                        manifest_url=manifest_url,
                        output_dir=tmp / "out-no-http",
                    )

                # With allow_http=True on loopback, fetch + verify + stage succeeds.
                out_dir = tmp / "out-http-ok"
                meta = bc.prepare_bundled_crossmouse(
                    platform="linux",
                    arch="x86_64",
                    app_version="3.0.1",
                    manifest_url=manifest_url,
                    output_dir=out_dir,
                    allow_http=True,
                )
                self.assertEqual(meta["plugins"][0]["version"], "0.1.0")
                self.assertTrue((out_dir / "plugins/com.crosspaste.mouse/crossmouse").is_file())
                self.assertTrue((out_dir / "LICENSE-CrossMouse.txt").is_file())
            finally:
                server.shutdown()
                server.server_close()

    def test_verify_staged_rejects_tn2206_violation_on_macos(self) -> None:
        with tempfile.TemporaryDirectory(prefix="cp-cm-tn2206-") as tmp_str:
            tmp = Path(tmp_str)
            src = make_synthetic_crossmouse_release_dir(tmp / "src")
            mac_out = tmp / "mac-stage"
            bc.prepare_bundled_crossmouse(
                platform="macos",
                arch="universal",
                app_version="3.0.1",
                source_dir=src,
                output_dir=mac_out,
            )
            # Illegally nest a .app inside Resources/plugins/com.crosspaste.mouse/
            (mac_out / "Resources/plugins/com.crosspaste.mouse/CrossMouse.app").mkdir()
            with self.assertRaisesRegex(ValueError, "TN2206"):
                bc.verify_staged_crossmouse(
                    platform="macos",
                    arch="universal",
                    plugin_dir=mac_out / "Resources/plugins/com.crosspaste.mouse",
                    helper_app=mac_out / "Helpers/CrossMouse.app",
                    license_file=mac_out / "Resources/LICENSE-CrossMouse.txt",
                )

    def test_fetch_and_prepare_refuse_non_empty_output_dir_without_deleting_files(self) -> None:
        with tempfile.TemporaryDirectory(prefix="cp-cm-safe-out-") as tmp_str:
            tmp = Path(tmp_str)
            src = make_synthetic_crossmouse_release_dir(tmp / "src")

            # Existing non-empty directory must never be deleted or modified on either invalid or valid inputs.
            occupied = tmp / "occupied"
            occupied.mkdir()
            sentinel = occupied / "keep-me.txt"
            sentinel.write_text("precious user file\n", encoding="utf-8")

            with self.assertRaisesRegex(ValueError, "Invalid CrossMouse release tag"):
                bc.fetch_crossmouse_source_dir(
                    platform="linux",
                    arch="x86_64",
                    app_version="3.0.1",
                    output_dir=occupied,
                    release_tag="../bad-tag",
                )
            self.assertEqual(sentinel.read_text(encoding="utf-8"), "precious user file\n")

            with self.assertRaisesRegex(ValueError, "non-empty output directory"):
                bc.fetch_crossmouse_source_dir(
                    platform="linux",
                    arch="x86_64",
                    app_version="3.0.1",
                    output_dir=occupied,
                    release_tag="v0.1.0",
                )
            self.assertEqual(sentinel.read_text(encoding="utf-8"), "precious user file\n")

            with self.assertRaisesRegex(ValueError, "non-empty output directory"):
                bc.prepare_bundled_crossmouse(
                    platform="linux",
                    arch="x86_64",
                    app_version="3.0.1",
                    source_dir=src,
                    output_dir=occupied,
                )
            self.assertEqual(sentinel.read_text(encoding="utf-8"), "precious user file\n")

            # An existing empty directory (such as mktemp -d) must succeed cleanly.
            empty_dir = tmp / "empty-stage"
            empty_dir.mkdir()
            meta = bc.prepare_bundled_crossmouse(
                platform="linux",
                arch="x86_64",
                app_version="3.0.1",
                source_dir=src,
                output_dir=empty_dir,
            )
            self.assertEqual(meta["plugins"][0]["version"], "0.1.0")
            self.assertTrue((empty_dir / "plugins/com.crosspaste.mouse/crossmouse").is_file())


if __name__ == "__main__":
    unittest.main()
