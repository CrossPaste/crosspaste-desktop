#!/usr/bin/env python3
"""Cross-platform unit tests for CrossPaste macOS packaging, manifests, and Sparkle 2 appcast tooling."""

from __future__ import annotations

import base64
import hashlib
import json
import os
import plistlib
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest import mock
import xml.etree.ElementTree as ET
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
MACOS_DIR = SCRIPT_DIR.parent
REPO_ROOT = MACOS_DIR.parent.parent

sys.path.insert(0, str(SCRIPT_DIR))
import generate_appcast as ga  # noqa: E402


class TestSparkleEd25519Vectors(unittest.TestCase):
    """Pin PureEdDSA (RFC 8032 Section 7.1) byte-for-byte compatibility with Sparkle 2."""

    def test_rfc8032_test_vector_3_two_bytes(self) -> None:
        seed = bytes.fromhex("c5aa8df43f9f837bedb7442f31dcb7b166d38535076f094b85ce3a2e0b4458f7")
        expected_pub = bytes.fromhex(
            "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025"
        )
        expected_sig = bytes.fromhex(
            "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac"
            "18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a"
        )

        pub = ga.derive_public_key_bytes(seed)
        self.assertEqual(pub, expected_pub)

        with tempfile.TemporaryDirectory() as tmp:
            msg_file = Path(tmp) / "two.bin"
            msg_file.write_bytes(b"\xaf\x82")
            sig_b64 = ga.sign_file_ed25519(msg_file, seed)
            self.assertEqual(base64.b64decode(sig_b64), expected_sig)
            self.assertTrue(ga.verify_file_ed25519(msg_file, pub, sig_b64))

    def test_rfc8032_test_vector_2_single_byte(self) -> None:
        seed = bytes.fromhex("4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb")
        expected_pub = bytes.fromhex(
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
        )
        expected_sig = bytes.fromhex(
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da"
            "085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00"
        )

        pub = ga.derive_public_key_bytes(seed)
        self.assertEqual(pub, expected_pub)

        with tempfile.TemporaryDirectory() as tmp:
            msg_file = Path(tmp) / "one.bin"
            msg_file.write_bytes(b"\x72")
            sig_b64 = ga.sign_file_ed25519(msg_file, seed)
            self.assertEqual(base64.b64decode(sig_b64), expected_sig)
            self.assertTrue(ga.verify_file_ed25519(msg_file, pub, sig_b64))

    def test_parse_key_formats_and_mismatch_rejection(self) -> None:
        seed = bytes.fromhex("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60")
        pub = ga.derive_public_key_bytes(seed)

        # 32-byte Sparkle seed Base64
        self.assertEqual(ga.parse_private_key_seed(base64.b64encode(seed).decode("ascii")), seed)
        # 64-byte expanded seed||pub Base64
        self.assertEqual(
            ga.parse_private_key_seed(base64.b64encode(seed + pub).decode("ascii")), seed
        )
        # PKCS#8 PEM
        pem = ga._der_to_pem(ga.ED25519_PKCS8_PREFIX + seed, "PRIVATE KEY").decode("ascii")
        self.assertEqual(ga.parse_private_key_seed(pem), seed)

        # Corrupted embedded public key in 64-byte form must fail
        bad_pub = bytes([pub[0] ^ 0xFF]) + pub[1:]
        with self.assertRaises(ValueError):
            ga.parse_private_key_seed(base64.b64encode(seed + bad_pub).decode("ascii"))

    def test_96_byte_legacy_sparkle_conveyor_key_matches_rfc8032(self) -> None:
        """96-byte Sparkle < 2.6 / `conveyor keys export` sparkle.key format matches RFC 8032 byte for byte."""
        seed = bytes.fromhex("4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb")
        expected_pub = bytes.fromhex(
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
        )
        expected_sig = bytes.fromhex(
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da"
            "085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00"
        )

        # Build the exact 96-byte orlp/Sparkle/Conveyor pre-hashed key layout:
        # clamped SHA-512(seed)[0:32] || SHA-512(seed)[32:64] || public_key[0:32]
        h = bytearray(hashlib.sha512(seed).digest())
        h[0] &= 248
        h[31] &= 63
        h[31] |= 64
        legacy_96 = bytes(h) + expected_pub
        self.assertEqual(len(legacy_96), 96)
        legacy_b64 = base64.b64encode(legacy_96).decode("ascii")

        parsed = ga.parse_signing_key(legacy_b64)
        self.assertEqual(parsed.public_key, expected_pub)
        self.assertIsNone(parsed.seed)

        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            msg_file = tmp / "one.bin"
            msg_file.write_bytes(b"\x72")
            sig_b64 = ga.sign_file_ed25519(msg_file, parsed)
            self.assertEqual(base64.b64decode(sig_b64), expected_sig)
            self.assertTrue(ga.verify_file_ed25519(msg_file, expected_pub, sig_b64))

            # Full CLI round-trip with 96-byte key used as --legacy-private-key AND --private-key.
            zip_path = tmp / "CrossPaste-3.0.0-macos-universal.zip"
            zip_path.write_bytes(b"conveyor-migration-archive")
            key_file = tmp / "sparkle.key"
            key_file.write_text(legacy_b64 + "\n", encoding="utf-8")
            pub_b64 = base64.b64encode(expected_pub).decode("ascii")
            appcast = tmp / "appcast-macos.xml"
            legacy_dir = tmp / "legacy"

            self.assertEqual(
                ga.main(
                    [
                        "generate",
                        "--version",
                        "3.0.0",
                        "--revision",
                        "5",
                        "--base-url",
                        "https://oss.crosspaste.com/3.0.0.5",
                        "--archive",
                        str(zip_path),
                        "--private-key",
                        str(key_file),
                        "--legacy-rss-dir",
                        str(legacy_dir),
                        "--legacy-private-key",
                        str(key_file),
                        "--output",
                        str(appcast),
                    ]
                ),
                0,
            )
            self.assertEqual(
                ga.main(
                    [
                        "verify",
                        "--appcast",
                        str(appcast),
                        "--public-key",
                        pub_b64,
                        "--artifacts-dir",
                        str(tmp),
                        "--legacy-rss-dir",
                        str(legacy_dir),
                        "--legacy-public-key",
                        pub_b64,
                    ]
                ),
                0,
            )

        # Unclamped 96-byte scalar (Hydraulic Conveyor `conveyor keys export` layout) must also sign & verify.
        unclamped_h = bytearray(hashlib.sha512(seed).digest())
        unclamped_h[0] |= 0x04  # Deliberately set a low bit cleared by Ed25519 clamping
        conveyor_96 = bytes(unclamped_h) + expected_pub
        conveyor_parsed = ga.parse_signing_key(base64.b64encode(conveyor_96).decode("ascii"))
        self.assertEqual(conveyor_parsed.public_key, expected_pub)
        with tempfile.TemporaryDirectory() as tmp_str:
            msg_file = Path(tmp_str) / "one.bin"
            msg_file.write_bytes(b"\x72")
            conv_sig = ga.sign_file_ed25519(msg_file, conveyor_parsed)
            self.assertEqual(base64.b64decode(conv_sig), expected_sig)
            self.assertTrue(ga.verify_file_ed25519(msg_file, expected_pub, conv_sig))

        # Corrupted public key inside 96-byte legacy key must be rejected.
        bad_legacy = bytes(h) + bytes([expected_pub[0] ^ 0x01]) + expected_pub[1:]
        with self.assertRaises(ValueError):
            ga.parse_signing_key(base64.b64encode(bad_legacy).decode("ascii"))

    def test_openssl_probe_skips_libressl_and_prefers_ed25519_backend(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            fake_libressl = tmp / "fake-libressl"
            fake_libressl.write_text("#!/bin/sh\necho 'LibreSSL 3.3.6'\n", encoding="utf-8")
            fake_libressl.chmod(stat.S_IRWXU)

            self.assertFalse(ga._probe_openssl_ed25519(str(fake_libressl)))

            # If only a LibreSSL candidate exists, _resolve_openssl raises a clear instructional error.
            ga._resolve_openssl.cache_clear()
            try:
                with mock.patch.object(ga, "_openssl_candidates", return_value=[str(fake_libressl)]):
                    with self.assertRaises(RuntimeError) as ctx:
                        ga._resolve_openssl()
                    self.assertIn("LibreSSL", str(ctx.exception))
                    self.assertIn("openssl@3", str(ctx.exception))
            finally:
                ga._resolve_openssl.cache_clear()

            # On macOS, the real /usr/bin/openssl (LibreSSL) must be rejected by the probe.
            sys_openssl = Path("/usr/bin/openssl")
            if sys.platform == "darwin" and sys_openssl.is_file():
                self.assertFalse(ga._probe_openssl_ed25519(str(sys_openssl)))

    def test_openssl_only_backend_derives_signs_and_verifies_without_cryptography(self) -> None:
        """Exercise the pure OpenSSL 3+ backend with Python `cryptography` disabled."""
        seed = bytes.fromhex("4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb")
        expected_pub = bytes.fromhex(
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"
        )
        expected_sig = bytes.fromhex(
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da"
            "085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00"
        )

        ga._resolve_openssl.cache_clear()
        try:
            with mock.patch.object(ga, "_try_import_cryptography", return_value=None):
                openssl_exe = ga._resolve_openssl()
                self.assertTrue(Path(openssl_exe).is_file())
                self.assertEqual(ga.derive_public_key_bytes(seed), expected_pub)

                with tempfile.TemporaryDirectory() as tmp_str:
                    tmp = Path(tmp_str)
                    msg_file = tmp / "one.bin"
                    msg_file.write_bytes(b"\x72")
                    sig_b64 = ga.sign_file_ed25519(msg_file, seed)
                    self.assertEqual(base64.b64decode(sig_b64), expected_sig)
                    self.assertTrue(ga.verify_file_ed25519(msg_file, expected_pub, sig_b64))

                    # Full CLI generate + verify purely via OpenSSL 3+.
                    zip_path = tmp / "CrossPaste-3.0.0-macos-universal.zip"
                    zip_path.write_bytes(b"PK\x03\x04openssl-only-archive")
                    priv_path = tmp / "priv.key"
                    pub_path = tmp / "pub.key"
                    self.assertEqual(
                        ga.main(["keygen", "--private-out", str(priv_path), "--public-out", str(pub_path)]),
                        0,
                    )
                    appcast = tmp / "appcast-macos.xml"
                    self.assertEqual(
                        ga.main(
                            [
                                "generate",
                                "--version",
                                "3.0.0",
                                "--revision",
                                "1",
                                "--base-url",
                                "https://oss.crosspaste.com/3.0.0.1",
                                "--archive",
                                str(zip_path),
                                "--private-key",
                                str(priv_path),
                                "--output",
                                str(appcast),
                            ]
                        ),
                        0,
                    )
                    self.assertEqual(
                        ga.main(
                            [
                                "verify",
                                "--appcast",
                                str(appcast),
                                "--public-key",
                                str(pub_path),
                                "--artifacts-dir",
                                str(tmp),
                            ]
                        ),
                        0,
                    )
        finally:
            ga._resolve_openssl.cache_clear()


class TestMacosAppcastCLI(unittest.TestCase):
    def test_universal_generate_and_verify_roundtrip(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            priv = tmp / "sparkle-private.key"
            pub = tmp / "sparkle-public.key"
            self.assertEqual(
                ga.main(["keygen", "--private-out", str(priv), "--public-out", str(pub)]), 0
            )

            ws_version = ga.read_workspace_version(REPO_ROOT / "Cargo.toml")
            full_version = f"{ws_version}.42"
            zip_path = tmp / f"CrossPaste-{ws_version}-macos-universal.zip"
            dmg_path = tmp / f"CrossPaste-{ws_version}-macos-universal.dmg"
            zip_path.write_bytes(b"PK\x03\x04universal-sparkle-archive-payload")
            dmg_path.write_bytes(b"koly-dmg-installer-payload")

            appcast = tmp / "appcast-macos.xml"
            legacy_dir = tmp / "legacy"
            meta = tmp / "metadata.properties"
            dj = tmp / "desktop.json"
            checksum = tmp / "checksum.txt"

            rc = ga.main(
                [
                    "generate",
                    "--version",
                    ws_version,
                    "--revision",
                    "42",
                    "--cargo-toml",
                    str(REPO_ROOT / "Cargo.toml"),
                    "--base-url",
                    f"https://oss.crosspaste.com/{full_version}",
                    "--archive",
                    str(zip_path),
                    "--checksum-extra",
                    str(dmg_path),
                    "--private-key",
                    str(priv),
                    "--output",
                    str(appcast),
                    "--legacy-rss-dir",
                    str(legacy_dir),
                    "--metadata-out",
                    str(meta),
                    "--desktop-json-out",
                    str(dj),
                    "--checksum-out",
                    str(checksum),
                ]
            )
            self.assertEqual(rc, 0)

            # Universal item must NOT carry arm64 hardwareRequirements.
            xml_text = appcast.read_text(encoding="utf-8")
            self.assertNotIn("hardwareRequirements", xml_text)
            self.assertIn(full_version, xml_text)
            self.assertIn(
                f"https://oss.crosspaste.com/{full_version}/CrossPaste-{ws_version}-macos-universal.zip",
                xml_text,
            )

            # Both legacy Conveyor RSS migration feeds must exist and point at the universal ZIP.
            self.assertTrue((legacy_dir / "appcast-aarch64.rss").is_file())
            self.assertTrue((legacy_dir / "appcast-amd64.rss").is_file())

            # Metadata matches crosspaste-ui-core contract.
            self.assertEqual(
                meta.read_text(encoding="utf-8"),
                f"app.version = {ws_version}\napp.revision = 42\n",
            )
            self.assertEqual(
                json.loads(dj.read_text(encoding="utf-8")),
                {"version": ws_version, "revision": "42"},
            )

            # Full verification passes.
            rc_ver = ga.main(
                [
                    "verify",
                    "--appcast",
                    str(appcast),
                    "--public-key",
                    str(pub),
                    "--artifacts-dir",
                    str(tmp),
                    "--version",
                    ws_version,
                    "--full-version",
                    full_version,
                    "--legacy-rss-dir",
                    str(legacy_dir),
                    "--metadata",
                    str(meta),
                    "--desktop-json",
                    str(dj),
                    "--checksum",
                    str(checksum),
                ]
            )
            self.assertEqual(rc_ver, 0)

            # Tampering with a single byte must fail verification.
            zip_path.write_bytes(b"PK\x03\x04universal-sparkle-archive-payloaX")
            rc_tamper = ga.main(
                [
                    "verify",
                    "--appcast",
                    str(appcast),
                    "--public-key",
                    str(pub),
                    "--artifacts-dir",
                    str(tmp),
                ]
            )
            self.assertNotEqual(rc_tamper, 0)

    def test_split_arch_ordering_and_hardware_requirements(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            priv = tmp / "priv.key"
            pub = tmp / "pub.key"
            legacy_priv = tmp / "legacy-priv.key"
            legacy_pub = tmp / "legacy-pub.key"
            ga.main(["keygen", "--private-out", str(priv), "--public-out", str(pub)])
            ga.main(["keygen", "--private-out", str(legacy_priv), "--public-out", str(legacy_pub)])

            arm_zip = tmp / "CrossPaste-3.0.0-macos-arm64.zip"
            x64_zip = tmp / "CrossPaste-3.0.0-macos-x86_64.zip"
            arm_zip.write_bytes(b"arm64-binary-zip")
            x64_zip.write_bytes(b"x86_64-binary-zip")

            appcast = tmp / "appcast-macos.xml"
            legacy_dir = tmp / "legacy"

            # Deliberately pass x86_64 first; generator must emit arm64 before x86_64.
            rc = ga.main(
                [
                    "generate",
                    "--version",
                    "3.0.0",
                    "--full-version",
                    "3.0.0.7",
                    "--base-url",
                    "https://oss.crosspaste.com/3.0.0.7",
                    "--archive",
                    str(x64_zip),
                    "--archive",
                    str(arm_zip),
                    "--private-key",
                    str(priv),
                    "--output",
                    str(appcast),
                    "--legacy-rss-dir",
                    str(legacy_dir),
                    "--legacy-private-key",
                    str(legacy_priv),
                ]
            )
            self.assertEqual(rc, 0)

            root = ET.parse(appcast).getroot()
            items = root.findall("./channel/item")
            self.assertEqual(len(items), 2)
            first_url = items[0].find("enclosure").attrib["url"]
            second_url = items[1].find("enclosure").attrib["url"]
            self.assertTrue(first_url.endswith("arm64.zip"))
            self.assertTrue(second_url.endswith("x86_64.zip"))
            self.assertEqual(items[0].find(f"{{{ga.SPARKLE_NS}}}hardwareRequirements").text, "arm64")
            self.assertIsNone(items[1].find(f"{{{ga.SPARKLE_NS}}}hardwareRequirements"))

            # Verify primary appcast with primary pubkey and legacy RSS feeds with legacy pubkey.
            rc_ver = ga.main(
                [
                    "verify",
                    "--appcast",
                    str(appcast),
                    "--public-key",
                    str(pub),
                    "--artifacts-dir",
                    str(tmp),
                    "--legacy-rss-dir",
                    str(legacy_dir),
                    "--legacy-public-key",
                    str(legacy_pub),
                ]
            )
            self.assertEqual(rc_ver, 0)

            # Wrong key for legacy RSS must fail.
            rc_bad_key = ga.main(
                [
                    "verify",
                    "--appcast",
                    str(appcast),
                    "--public-key",
                    str(pub),
                    "--artifacts-dir",
                    str(tmp),
                    "--legacy-rss-dir",
                    str(legacy_dir),
                    "--legacy-public-key",
                    str(pub),
                ]
            )
            self.assertNotEqual(rc_bad_key, 0)

    def test_rejects_mixed_universal_and_split_or_non_https(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            priv = tmp / "priv.key"
            pub = tmp / "pub.key"
            ga.main(["keygen", "--private-out", str(priv), "--public-out", str(pub)])

            uni = tmp / "CrossPaste-3.0.0-macos-universal.zip"
            arm = tmp / "CrossPaste-3.0.0-macos-arm64.zip"
            uni.write_bytes(b"uni")
            arm.write_bytes(b"arm")

            # Mixing universal + arm64 rejected
            self.assertNotEqual(
                ga.main(
                    [
                        "generate",
                        "--version",
                        "3.0.0",
                        "--revision",
                        "1",
                        "--base-url",
                        "https://oss.crosspaste.com/3.0.0.1",
                        "--archive",
                        str(uni),
                        "--archive",
                        str(arm),
                        "--private-key",
                        str(priv),
                        "--output",
                        str(tmp / "out.xml"),
                    ]
                ),
                0,
            )

            # Plain HTTP rejected without --allow-http
            self.assertNotEqual(
                ga.main(
                    [
                        "generate",
                        "--version",
                        "3.0.0",
                        "--revision",
                        "1",
                        "--base-url",
                        "http://example.com/3.0.0.1",
                        "--archive",
                        str(uni),
                        "--private-key",
                        str(priv),
                        "--output",
                        str(tmp / "out.xml"),
                    ]
                ),
                0,
            )

            # Version mismatch against Cargo.toml rejected
            self.assertNotEqual(
                ga.main(
                    [
                        "generate",
                        "--version",
                        "9.9.9",
                        "--revision",
                        "1",
                        "--cargo-toml",
                        str(REPO_ROOT / "Cargo.toml"),
                        "--base-url",
                        "https://oss.crosspaste.com/9.9.9.1",
                        "--archive",
                        str(uni),
                        "--private-key",
                        str(priv),
                        "--output",
                        str(tmp / "out.xml"),
                    ]
                ),
                0,
            )

    def test_x86_64_only_refused_for_shared_feed_but_allowed_for_arch_scoped_feed(self) -> None:
        with tempfile.TemporaryDirectory() as tmp_str:
            tmp = Path(tmp_str)
            priv = tmp / "priv.key"
            pub = tmp / "pub.key"
            ga.main(["keygen", "--private-out", str(priv), "--public-out", str(pub)])

            x64_zip = tmp / "CrossPaste-3.0.0-macos-x86_64.zip"
            x64_zip.write_bytes(b"intel-only-archive")

            # Writing x86_64-only to shared appcast-macos.xml must be rejected.
            self.assertNotEqual(
                ga.main(
                    [
                        "generate",
                        "--version",
                        "3.0.0",
                        "--revision",
                        "1",
                        "--base-url",
                        "https://oss.crosspaste.com/3.0.0.1",
                        "--archive",
                        str(x64_zip),
                        "--private-key",
                        str(priv),
                        "--output",
                        str(tmp / "appcast-macos.xml"),
                    ]
                ),
                0,
            )

            # Arch-scoped feed + legacy appcast-amd64.rss succeeds and verifies cleanly.
            scoped = tmp / "appcast-macos-x86_64.xml"
            legacy_dir = tmp / "legacy"
            self.assertEqual(
                ga.main(
                    [
                        "generate",
                        "--version",
                        "3.0.0",
                        "--revision",
                        "1",
                        "--base-url",
                        "https://oss.crosspaste.com/3.0.0.1",
                        "--archive",
                        str(x64_zip),
                        "--private-key",
                        str(priv),
                        "--output",
                        str(scoped),
                        "--legacy-rss-dir",
                        str(legacy_dir),
                    ]
                ),
                0,
            )
            self.assertTrue((legacy_dir / "appcast-amd64.rss").is_file())
            self.assertFalse((legacy_dir / "appcast-aarch64.rss").is_file())
            self.assertEqual(
                ga.main(
                    [
                        "verify",
                        "--appcast",
                        str(scoped),
                        "--public-key",
                        str(pub),
                        "--artifacts-dir",
                        str(tmp),
                        "--legacy-rss-dir",
                        str(legacy_dir),
                    ]
                ),
                0,
            )

    def test_revision_rejects_leading_zeros_consistently(self) -> None:
        for valid in ("0", "1", "42", "65535"):
            self.assertEqual(ga.validate_revision(valid), int(valid))
        for invalid in ("00", "01", "08", "010", "-1", "65536", "abc"):
            with self.assertRaises(ValueError, msg=f"revision {invalid!r} should be rejected"):
                ga.validate_revision(invalid)
        with self.assertRaises(ValueError):
            ga.resolve_full_version("3.0.0", None, "3.0.0.010")


class TestMacosBundleMetadataAndWorkflowPolicy(unittest.TestCase):
    def test_info_plist_matches_kotlin_continuity_and_sparkle_contract(self) -> None:
        plist_path = MACOS_DIR / "Resources" / "Info.plist"
        with plist_path.open("rb") as fh:
            data = plistlib.load(fh)

        ws_version = ga.read_workspace_version(REPO_ROOT / "Cargo.toml")
        self.assertEqual(data["CFBundleIdentifier"], "com.crosspaste.mac")
        self.assertEqual(data["CFBundleShortVersionString"], ws_version)
        self.assertTrue(data["CFBundleVersion"].startswith(f"{ws_version}."))
        self.assertEqual(data["LSMinimumSystemVersion"], "14.0")
        self.assertTrue(data["LSUIElement"])
        self.assertIn("_crosspasteService._tcp", data["NSBonjourServices"])
        self.assertEqual(data["SUFeedURL"], "https://oss.crosspaste.com/site/appcast-macos.xml")
        # Dev/git Info.plist keeps SUPublicEDKey empty so dev builds bypass Sparkle cleanly.
        self.assertEqual(data["SUPublicEDKey"], "")

        schemes = [s for entry in data["CFBundleURLTypes"] for s in entry["CFBundleURLSchemes"]]
        self.assertIn("crosspaste", schemes)

    def test_entitlements_plist_is_valid_and_hardened(self) -> None:
        ent_path = MACOS_DIR / "packaging" / "CrossPaste.entitlements"
        with ent_path.open("rb") as fh:
            data = plistlib.load(fh)
        self.assertIsInstance(data, dict)
        self.assertNotIn("com.apple.security.cs.allow-jit", data)
        self.assertNotIn("com.apple.security.cs.disable-library-validation", data)

    def test_macos_release_workflow_is_manual_dispatch_only(self) -> None:
        wf_path = REPO_ROOT / ".github" / "workflows" / "macos-release.yml"
        if not wf_path.is_file():
            self.fail(f"Expected macOS release workflow at {wf_path}")
        text = wf_path.read_text(encoding="utf-8")
        # Per CLAUDE.md, macOS runners must never run automatically on push/pull_request.
        self.assertIn("workflow_dispatch:", text)
        on_section = text.split("\njobs:", 1)[0]
        self.assertNotRegex(on_section, r"(?m)^\s*(push|pull_request):")
        # Leading-zero revision guard and single-arch feed isolation must stay intact.
        self.assertIn("^(0|[1-9][0-9]*)$", text)
        self.assertIn('APPCAST_OUT="dist/appcast-macos-${INPUT_ARCH_MODE}.xml"', text)

        build_sh = (SCRIPT_DIR / "build.sh").read_text(encoding="utf-8")
        self.assertIn("^(0|[1-9][0-9]*)$", build_sh)
        self.assertIn("--bundled-crossmouse-dir", build_sh)
        self.assertIn("--bundled-crossmouse-tag", build_sh)
        self.assertIn("--bundled-crossmouse-manifest-url", build_sh)
        self.assertIn("Contents/Helpers/CrossMouse.app", build_sh)
        self.assertIn("Contents/Resources/plugins/com.crosspaste.mouse/manifest.json", build_sh)
        self.assertIn("Contents/Resources/LICENSE-CrossMouse.txt", build_sh)

        sign_sh = (SCRIPT_DIR / "sign-and-notarize.sh").read_text(encoding="utf-8")
        self.assertIn("sign_bundled_helpers", sign_sh)
        self.assertIn("sign_nested_helper_app", sign_sh)
        self.assertIn("Contents/Helpers", sign_sh)

        verify_sh = (SCRIPT_DIR / "verify-package.sh").read_text(encoding="utf-8")
        self.assertIn("--expect-bundled-crossmouse", verify_sh)
        self.assertIn("--expect-pure-agpl", verify_sh)
        self.assertIn("bundle_crossmouse.py", verify_sh)

        self.assertIn("crossmouse_release_tag:", text)
        self.assertIn("crossmouse_manifest_url:", text)
        self.assertIn("CROSSMOUSE_GITHUB_TOKEN:", text)
        self.assertIn("bundled-plugins.json", text)

    def test_macos_shell_scripts_syntax(self) -> None:
        for script_name in ("build.sh", "sign-and-notarize.sh", "verify-package.sh"):
            proc = subprocess.run(
                ["bash", "-n", str(SCRIPT_DIR / script_name)],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc.returncode, 0, f"bash -n failed for {script_name}: {proc.stderr}")

    def test_macos_build_cleanup_trap_preserves_exit_status_with_empty_temp_dirs(self) -> None:
        """Ensure macOS Bash 3.2 EXIT trap keeps exit code 0 when TEMP_DIRS is empty (pure AGPL app/zip)."""
        build_sh = (SCRIPT_DIR / "build.sh").read_text(encoding="utf-8")
        start = build_sh.index("TEMP_DIRS=()")
        end = build_sh.index("trap cleanup_build_temps EXIT") + len("trap cleanup_build_temps EXIT")
        snippet = build_sh[start:end]

        bash_bin = "/bin/bash" if Path("/bin/bash").is_file() else "bash"
        # Pure AGPL app/zip build leaves TEMP_DIRS empty and must exit 0.
        proc_ok = subprocess.run(
            [bash_bin, "-c", f"set -euo pipefail\n{snippet}\nFORMATS=app\nif [[ \"${{FORMATS}}\" == \"dmg\" ]]; then :; fi\n"],
            capture_output=True,
            text=True,
            check=False,
        )
        self.assertEqual(proc_ok.returncode, 0, f"stderr={proc_ok.stderr}")

        # Non-empty TEMP_DIRS must be cleaned up while preserving non-zero failure exit codes.
        with tempfile.TemporaryDirectory(prefix="cp-mac-trap-") as tmp_str:
            victim = Path(tmp_str) / "stage"
            victim.mkdir()
            proc_fail = subprocess.run(
                [bash_bin, "-c", f"set -euo pipefail\n{snippet}\nTEMP_DIRS+=({str(victim)!r})\nexit 42\n"],
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc_fail.returncode, 42, f"stderr={proc_fail.stderr}")
            self.assertFalse(victim.exists())

    @unittest.skipUnless(sys.platform == "darwin", "macOS codesign/lipo/otool checks require Darwin")
    def test_dual_mode_pure_agpl_and_bundled_crossmouse_sign_and_verify(self) -> None:
        """Exercise sign-and-notarize.sh + verify-package.sh in both pure AGPL and bundled CrossMouse modes."""
        sys.path.insert(0, str(REPO_ROOT / "tools" / "release"))
        import bundle_crossmouse as bc  # noqa: E402
        import test_bundle_crossmouse as tbc  # noqa: E402

        # Use a real universal system Mach-O binary (/usr/bin/true) for codesign/lipo compatibility.
        host_bin = Path("/usr/bin/true")
        if not host_bin.is_file():
            self.skipTest("/usr/bin/true not found")

        lipo_out = subprocess.check_output(["lipo", "-archs", str(host_bin)], text=True).strip()
        expected_arch = "universal" if ("arm64" in lipo_out and "x86_64" in lipo_out) else lipo_out.split()[0]

        # Compile a tiny dummy Mach-O with @executable_path/../Frameworks RPATH so verify-package.sh passes.
        if not shutil.which("cc"):
            self.skipTest("cc compiler required to build synthetic Mach-O for macOS bundle test")

        with tempfile.TemporaryDirectory(prefix="cp-mac-dual-") as tmp_str:
            tmp = Path(tmp_str)
            src_c = tmp / "stub.c"
            src_c.write_text("int main(void) { return 0; }\n", encoding="utf-8")

            def build_stub_binary(dest: Path, *, with_rpath: bool = False) -> None:
                flags = ["-Wl,-rpath,@executable_path/../Frameworks"] if with_rpath else []
                if expected_arch == "universal":
                    b_arm = tmp / f"{dest.name}.arm64"
                    b_x64 = tmp / f"{dest.name}.x86_64"
                    subprocess.run(
                        ["cc", "-arch", "arm64", *flags, str(src_c), "-o", str(b_arm)],
                        check=True,
                    )
                    subprocess.run(
                        ["cc", "-arch", "x86_64", *flags, str(src_c), "-o", str(b_x64)],
                        check=True,
                    )
                    subprocess.run(["lipo", "-create", str(b_arm), str(b_x64), "-output", str(dest)], check=True)
                else:
                    subprocess.run(["cc", *flags, str(src_c), "-o", str(dest)], check=True)
                dest.chmod(0o755)

            main_bin = tmp / "CrossPaste"
            cli_bin = tmp / "crosspaste-cli"
            sparkle_bin = tmp / "Sparkle"
            cm_bin = tmp / "crossmouse"
            build_stub_binary(main_bin, with_rpath=True)
            build_stub_binary(cli_bin)
            build_stub_binary(sparkle_bin)
            build_stub_binary(cm_bin)

            ws_version = ga.read_workspace_version(REPO_ROOT / "Cargo.toml")
            full_version = f"{ws_version}.1"

            def write_min_plist(dest: Path, bundle_id: str, executable: str, pkg_type: str = "APPL") -> None:
                dest.parent.mkdir(parents=True, exist_ok=True)
                with dest.open("wb") as fh:
                    plistlib.dump(
                        {
                            "CFBundleIdentifier": bundle_id,
                            "CFBundleExecutable": executable,
                            "CFBundlePackageType": pkg_type,
                            "CFBundleShortVersionString": "1.0.0",
                            "CFBundleVersion": "1",
                        },
                        fh,
                    )

            def create_synthetic_app(app_path: Path) -> None:
                (app_path / "Contents/MacOS").mkdir(parents=True)
                (app_path / "Contents/Resources/bin").mkdir(parents=True)
                fw = app_path / "Contents/Frameworks/Sparkle.framework"
                ver_b = fw / "Versions/B"
                (ver_b / "Resources").mkdir(parents=True)
                shutil.copy2(sparkle_bin, ver_b / "Sparkle")
                shutil.copy2(cli_bin, ver_b / "Autoupdate")
                write_min_plist(ver_b / "Resources/Info.plist", "org.sparkle-project.Sparkle", "Sparkle", "FMWK")
                for xpc_name in ("Downloader.xpc", "Installer.xpc"):
                    xpc = ver_b / "XPCServices" / xpc_name
                    (xpc / "Contents/MacOS").mkdir(parents=True)
                    exe_name = xpc_name.replace(".xpc", "")
                    shutil.copy2(cli_bin, xpc / "Contents/MacOS" / exe_name)
                    write_min_plist(xpc / "Contents/Info.plist", f"org.sparkle-project.{exe_name}", exe_name, "XPC!")
                updater = ver_b / "Updater.app"
                (updater / "Contents/MacOS").mkdir(parents=True)
                shutil.copy2(cli_bin, updater / "Contents/MacOS/Updater")
                write_min_plist(updater / "Contents/Info.plist", "org.sparkle-project.Updater", "Updater", "APPL")
                (fw / "Versions/Current").symlink_to("B")
                (fw / "Sparkle").symlink_to("Versions/Current/Sparkle")
                (fw / "Resources").symlink_to("Versions/Current/Resources")
                shutil.copy2(main_bin, app_path / "Contents/MacOS/CrossPaste")
                shutil.copy2(cli_bin, app_path / "Contents/Resources/bin/crosspaste-cli")
                (app_path / "Contents/Resources/AppIcon.icns").write_bytes(b"icns")
                (app_path / "Contents/Resources/LICENSE").write_text("AGPL-3.0\n", encoding="utf-8")
                (app_path / "Contents/Resources/LICENSE-material-symbols.txt").write_text("Apache-2.0\n", encoding="utf-8")
                with (MACOS_DIR / "Resources/Info.plist").open("rb") as fh:
                    plist_data = plistlib.load(fh)
                plist_data["CFBundleShortVersionString"] = ws_version
                plist_data["CFBundleVersion"] = full_version
                with (app_path / "Contents/Info.plist").open("wb") as fh:
                    plistlib.dump(plist_data, fh)

            # 1. Pure AGPL-3.0 mode: passes --expect-pure-agpl and rejects --expect-bundled-crossmouse.
            pure_app = tmp / "pure" / "CrossPaste.app"
            create_synthetic_app(pure_app)
            subprocess.run(
                [str(SCRIPT_DIR / "sign-and-notarize.sh"), "app", str(pure_app), "--identity", "-"],
                check=True,
                capture_output=True,
                text=True,
            )
            subprocess.run(
                [
                    str(SCRIPT_DIR / "verify-package.sh"),
                    "--app",
                    str(pure_app),
                    "--version",
                    ws_version,
                    "--full-version",
                    full_version,
                    "--arch",
                    expected_arch,
                    "--expect-pure-agpl",
                ],
                check=True,
                capture_output=True,
                text=True,
            )
            fail_pure = subprocess.run(
                [
                    str(SCRIPT_DIR / "verify-package.sh"),
                    "--app",
                    str(pure_app),
                    "--version",
                    ws_version,
                    "--full-version",
                    full_version,
                    "--arch",
                    expected_arch,
                    "--expect-bundled-crossmouse",
                ],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(fail_pure.returncode, 0)

            # 2. Bundled CrossMouse mode (TN2206): prepare from synthetic CrossMouse release, inject,
            #    sign inside-out with sign-and-notarize.sh, and verify with --expect-bundled-crossmouse.
            cm_rel_dir = tmp / "cm-rel"
            cm_rel_dir.mkdir()
            cm_zip = cm_rel_dir / "crossmouse-0.1.0-macos-universal.zip"
            cm_manifest = json.dumps(
                tbc.make_plugin_manifest(version="0.1.0", min_app_version=ws_version), indent=2
            ).encode("utf-8")
            cm_plist = plistlib.dumps(
                {
                    "CFBundleIdentifier": bc.CROSSMOUSE_PLUGIN_ID,
                    "CFBundleExecutable": "crossmouse",
                    "CFBundlePackageType": "APPL",
                    "CFBundleShortVersionString": "0.1.0",
                    "CFBundleVersion": "0.1.0",
                    "LSUIElement": True,
                }
            )
            import zipfile

            with zipfile.ZipFile(cm_zip, "w", compression=zipfile.ZIP_DEFLATED) as zf:
                for name, data, mode in (
                    ("CrossMouse.app/Contents/Info.plist", cm_plist, 0o100644),
                    ("CrossMouse.app/Contents/MacOS/crossmouse", cm_bin.read_bytes(), 0o100755),
                    ("CrossMouse.app/Contents/PkgInfo", b"APPL????", 0o100644),
                    # Simulate stale upstream stapled ticket that sign-and-notarize.sh must strip before re-signing.
                    ("CrossMouse.app/Contents/CodeResources", b"stale-ticket", 0o100644),
                    ("manifest.json", cm_manifest, 0o100644),
                ):
                    zi = zipfile.ZipInfo(name)
                    zi.external_attr = mode << 16
                    zf.writestr(zi, data)
            cm_zip_sha = bc.sha256_file(cm_zip)
            rel_manifest_bytes = (
                json.dumps(
                    {
                        "schemaVersion": 1,
                        "pluginId": bc.CROSSMOUSE_PLUGIN_ID,
                        "version": "0.1.0",
                        "minAppVersion": ws_version,
                        "runtime": "service",
                        "checksumsFile": "SHA256SUMS.txt",
                        "artifacts": [
                            {
                                "os": "macos",
                                "arch": ["arm64", "x64"],
                                "filename": cm_zip.name,
                                "archiveFormat": "zip",
                                "sizeBytes": cm_zip.stat().st_size,
                                "sha256": cm_zip_sha,
                                "command": ["./CrossMouse.app/Contents/MacOS/crossmouse"],
                                "signed": True,
                                "notarized": True,
                            }
                        ],
                    },
                    indent=2,
                )
                + "\n"
            ).encode("utf-8")
            (cm_rel_dir / "release-manifest.json").write_bytes(rel_manifest_bytes)
            (cm_rel_dir / "SHA256SUMS.txt").write_text(
                f"{cm_zip_sha}  {cm_zip.name}\n{bc.sha256_bytes(rel_manifest_bytes)}  release-manifest.json\n",
                encoding="utf-8",
            )

            cm_stage = tmp / "cm-stage"
            bc.prepare_bundled_crossmouse(
                platform="macos",
                arch=expected_arch,
                app_version=ws_version,
                source_dir=cm_rel_dir,
                output_dir=cm_stage,
            )

            bundled_app = tmp / "bundled" / "CrossPaste.app"
            create_synthetic_app(bundled_app)
            shutil.copytree(cm_stage / "Helpers/CrossMouse.app", bundled_app / "Contents/Helpers/CrossMouse.app")
            (bundled_app / "Contents/Resources/plugins/com.crosspaste.mouse").mkdir(parents=True)
            shutil.copy2(
                cm_stage / "Resources/plugins/com.crosspaste.mouse/manifest.json",
                bundled_app / "Contents/Resources/plugins/com.crosspaste.mouse/manifest.json",
            )
            shutil.copy2(
                cm_stage / "Resources/LICENSE-CrossMouse.txt",
                bundled_app / "Contents/Resources/LICENSE-CrossMouse.txt",
            )

            subprocess.run(
                [str(SCRIPT_DIR / "sign-and-notarize.sh"), "app", str(bundled_app), "--identity", "-"],
                check=True,
                capture_output=True,
                text=True,
            )
            # Stale upstream Contents/CodeResources must be cleared during inside-out re-signing.
            self.assertFalse((bundled_app / "Contents/Helpers/CrossMouse.app/Contents/CodeResources").exists())
            subprocess.run(
                [
                    str(SCRIPT_DIR / "verify-package.sh"),
                    "--app",
                    str(bundled_app),
                    "--version",
                    ws_version,
                    "--full-version",
                    full_version,
                    "--arch",
                    expected_arch,
                    "--expect-bundled-crossmouse",
                ],
                check=True,
                capture_output=True,
                text=True,
            )
            # Bundled app must fail --expect-pure-agpl.
            fail_agpl = subprocess.run(
                [
                    str(SCRIPT_DIR / "verify-package.sh"),
                    "--app",
                    str(bundled_app),
                    "--version",
                    ws_version,
                    "--full-version",
                    full_version,
                    "--arch",
                    expected_arch,
                    "--expect-pure-agpl",
                ],
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(fail_agpl.returncode, 0)


if __name__ == "__main__":
    unittest.main()
