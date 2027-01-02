#!/usr/bin/env python3
"""Cross-platform unit tests for Linux packaging, APT/DNF repo generation, and release metadata."""

from __future__ import annotations

import base64
import gzip
import hashlib
import io
import json
import lzma
import os
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path
from unittest import mock

SCRIPTS_DIR = Path(__file__).resolve().parent
LINUX_DIR = SCRIPTS_DIR.parent
REPO_ROOT = LINUX_DIR.parent.parent

sys.path.insert(0, str(SCRIPTS_DIR))
import build_apt_repo  # noqa: E402
import generate_release_metadata  # noqa: E402


def _make_ar_member(name: str, data: bytes) -> bytes:
    header = (
        f"{name:<16}"
        f"{'0':<12}"
        f"{'0':<6}"
        f"{'0':<6}"
        f"{'100644':<8}"
        f"{len(data):<10}"
        "`\n"
    ).encode("ascii")
    assert len(header) == 60
    pad = b"\n" if len(data) % 2 == 1 else b""
    return header + data + pad


def _build_synthetic_deb(
    dest: Path,
    *,
    package: str = "crosspaste",
    version: str = "3.0.0-1",
    arch: str = "amd64",
    embedded_keyring: bytes | None = None,
) -> Path:
    control_content = (
        f"Package: {package}\n"
        f"Version: {version}\n"
        f"Section: utils\n"
        f"Priority: optional\n"
        f"Architecture: {arch}\n"
        f"Depends: libgtk-4-1, curl, ca-certificates\n"
        f"Maintainer: CrossPaste <support@crosspaste.com>\n"
        f"Description: CrossPaste test package\n"
        f" Synthetic test package.\n"
    ).encode("utf-8")

    control_buf = io.BytesIO()
    with tarfile.open(fileobj=control_buf, mode="w:gz") as tf:
        info = tarfile.TarInfo(name="./control")
        info.size = len(control_content)
        tf.addfile(info, io.BytesIO(control_content))

    data_buf = io.BytesIO()
    with tarfile.open(fileobj=data_buf, mode="w:gz") as tf:
        if embedded_keyring is not None:
            info = tarfile.TarInfo(
                name="./usr/share/keyrings/crosspaste-archive-keyring.gpg"
            )
            info.size = len(embedded_keyring)
            tf.addfile(info, io.BytesIO(embedded_keyring))

    deb_bytes = (
        b"!<arch>\n"
        + _make_ar_member("debian-binary", b"2.0\n")
        + _make_ar_member("control.tar.gz", control_buf.getvalue())
        + _make_ar_member("data.tar.gz", data_buf.getvalue())
    )
    dest.write_bytes(deb_bytes)
    return dest


class ReleaseMetadataTests(unittest.TestCase):
    def test_generate_and_verify_roundtrip(self) -> None:
        with tempfile.TemporaryDirectory(prefix="cp-linux-meta-") as tmp:
            tmp_dir = Path(tmp)
            dist_dir = tmp_dir / "dist"
            dist_dir.mkdir()
            (dist_dir / "crosspaste-3.0.0-linux-x86_64.tar.gz").write_bytes(
                b"tarball-payload"
            )
            (dist_dir / "crosspaste_3.0.0-4_amd64.deb").write_bytes(b"deb-payload")

            meta_path = dist_dir / "metadata.properties"
            json_path = dist_dir / "desktop.json"
            checksum_path = dist_dir / "checksum.txt"

            ws_ver = generate_release_metadata.read_workspace_version(
                REPO_ROOT / "Cargo.toml"
            )
            rc = generate_release_metadata.main(
                [
                    "generate",
                    "--version",
                    ws_ver,
                    "--revision",
                    "4",
                    "--cargo-toml",
                    str(REPO_ROOT / "Cargo.toml"),
                    "--artifacts-dir",
                    str(dist_dir),
                    "--metadata-out",
                    str(meta_path),
                    "--desktop-json-out",
                    str(json_path),
                    "--checksum-out",
                    str(checksum_path),
                ]
            )
            self.assertEqual(rc, 0)

            self.assertEqual(
                meta_path.read_text(encoding="utf-8"),
                f"app.version = {ws_ver}\napp.revision = 4\n",
            )
            self.assertEqual(
                json.loads(json_path.read_text(encoding="utf-8")),
                {"version": ws_ver, "revision": "4"},
            )

            # Checksum covers all files in dist_dir (including metadata files written before checksum)
            # and excludes checksum.txt itself.
            checksum_text = checksum_path.read_text(encoding="utf-8")
            self.assertNotIn("checksum.txt", checksum_text)
            self.assertIn("crosspaste-3.0.0-linux-x86_64.tar.gz", checksum_text)
            self.assertIn("crosspaste_3.0.0-4_amd64.deb", checksum_text)

            rc = generate_release_metadata.main(
                [
                    "verify",
                    "--metadata",
                    str(meta_path),
                    "--desktop-json",
                    str(json_path),
                    "--checksum",
                    str(checksum_path),
                    "--artifacts-dir",
                    str(dist_dir),
                    "--expected-version",
                    ws_ver,
                    "--expected-revision",
                    "4",
                ]
            )
            self.assertEqual(rc, 0)

            # Tampering an artifact must fail verification.
            (dist_dir / "crosspaste_3.0.0-4_amd64.deb").write_bytes(b"tampered")
            rc = generate_release_metadata.main(
                [
                    "verify",
                    "--checksum",
                    str(checksum_path),
                    "--artifacts-dir",
                    str(dist_dir),
                ]
            )
            self.assertNotEqual(rc, 0)

    def test_rejects_mismatched_version_and_invalid_revision(self) -> None:
        with tempfile.TemporaryDirectory(prefix="cp-linux-meta-bad-") as tmp:
            tmp_dir = Path(tmp)
            rc = generate_release_metadata.main(
                [
                    "generate",
                    "--version",
                    "9.9.9",
                    "--revision",
                    "1",
                    "--cargo-toml",
                    str(REPO_ROOT / "Cargo.toml"),
                    "--metadata-out",
                    str(tmp_dir / "metadata.properties"),
                ]
            )
            self.assertNotEqual(rc, 0)

            rc = generate_release_metadata.main(
                [
                    "generate",
                    "--version",
                    "3.0.0",
                    "--revision",
                    "70000",
                    "--metadata-out",
                    str(tmp_dir / "metadata.properties"),
                ]
            )
            self.assertNotEqual(rc, 0)


class AptRepoBuilderTests(unittest.TestCase):
    def test_builds_multi_arch_apt_repository_metadata(self) -> None:
        with tempfile.TemporaryDirectory(prefix="cp-apt-repo-test-") as tmp:
            tmp_dir = Path(tmp)
            deb_dir = tmp_dir / "debs"
            deb_dir.mkdir()
            amd64_deb = _build_synthetic_deb(
                deb_dir / "crosspaste_3.0.0-2_amd64.deb",
                version="3.0.0-2",
                arch="amd64",
            )
            arm64_deb = _build_synthetic_deb(
                deb_dir / "crosspaste_3.0.0-2_arm64.deb",
                version="3.0.0-2",
                arch="arm64",
            )

            repo_dir = tmp_dir / "site-debian"
            rc = build_apt_repo.main(
                [
                    "--deb-dir",
                    str(deb_dir),
                    "--output-dir",
                    str(repo_dir),
                    "--no-sign",
                ]
            )
            self.assertEqual(rc, 0)

            self.assertTrue(
                (
                    repo_dir / "pool/main/c/crosspaste/crosspaste_3.0.0-2_amd64.deb"
                ).is_file()
            )
            self.assertTrue(
                (
                    repo_dir / "pool/main/c/crosspaste/crosspaste_3.0.0-2_arm64.deb"
                ).is_file()
            )

            for arch, src_deb in (("amd64", amd64_deb), ("arm64", arm64_deb)):
                bin_dir = repo_dir / f"dists/stable/main/binary-{arch}"
                pkg_raw = (bin_dir / "Packages").read_bytes()
                self.assertEqual(gzip.decompress((bin_dir / "Packages.gz").read_bytes()), pkg_raw)
                self.assertEqual(lzma.decompress((bin_dir / "Packages.xz").read_bytes()), pkg_raw)
                pkg_text = pkg_raw.decode("utf-8")
                self.assertIn(
                    f"Filename: pool/main/c/crosspaste/{src_deb.name}", pkg_text
                )
                self.assertIn(
                    f"SHA256: {hashlib.sha256(src_deb.read_bytes()).hexdigest()}",
                    pkg_text,
                )

            release_text = (repo_dir / "dists/stable/Release").read_text(encoding="utf-8")
            self.assertIn("Origin: CrossPaste", release_text)
            self.assertIn("Suite: stable", release_text)
            self.assertIn("Architectures: amd64 arm64", release_text)
            self.assertIn("Components: main", release_text)
            self.assertIn("main/binary-amd64/Packages.xz", release_text)
            self.assertIn("main/binary-arm64/Packages.xz", release_text)

    def test_rejects_duplicate_package_arch_version(self) -> None:
        with tempfile.TemporaryDirectory(prefix="cp-apt-dup-") as tmp:
            tmp_dir = Path(tmp)
            deb1 = _build_synthetic_deb(tmp_dir / "a.deb", version="3.0.0-1", arch="amd64")
            deb2 = _build_synthetic_deb(tmp_dir / "b.deb", version="3.0.0-1", arch="amd64")
            with self.assertRaises(ValueError):
                build_apt_repo.build_apt_repo(
                    [deb1, deb2], tmp_dir / "repo", signing_key_armored=None
                )

    def test_refuses_output_dir_overlapping_input_deb(self) -> None:
        with tempfile.TemporaryDirectory(prefix="cp-apt-overlap-") as tmp:
            tmp_dir = Path(tmp)
            deb_dir = tmp_dir / "debs"
            deb_dir.mkdir()
            deb = _build_synthetic_deb(
                deb_dir / "crosspaste_3.0.0-1_amd64.deb", version="3.0.0-1", arch="amd64"
            )
            original_bytes = deb.read_bytes()

            # Same directory as input .deb must be refused without deleting source .deb.
            with self.assertRaises(ValueError):
                build_apt_repo.build_apt_repo([deb], deb_dir, signing_key_armored=None)
            self.assertEqual(deb.read_bytes(), original_bytes)

            # Ancestor directory of input .deb must also be refused.
            with self.assertRaises(ValueError):
                build_apt_repo.build_apt_repo([deb], tmp_dir, signing_key_armored=None)
            self.assertEqual(deb.read_bytes(), original_bytes)

    def test_preserves_existing_output_on_failure(self) -> None:
        with tempfile.TemporaryDirectory(prefix="cp-apt-preserve-") as tmp:
            tmp_dir = Path(tmp)
            deb = _build_synthetic_deb(
                tmp_dir / "crosspaste_3.0.0-1_amd64.deb",
                version="3.0.0-1",
                arch="amd64",
                embedded_keyring=b"different-keyring",
            )
            repo_dir = tmp_dir / "existing-repo"
            (repo_dir / "dists/stable").mkdir(parents=True)
            sentinel = repo_dir / "dists/stable/Release"
            sentinel.write_text("Origin: ExistingRepo\n", encoding="utf-8")

            # Passing invalid GPG key material must fail before touching existing output.
            with self.assertRaises((RuntimeError, subprocess.CalledProcessError)):
                build_apt_repo.build_apt_repo(
                    [deb], repo_dir, signing_key_armored="not-a-valid-gpg-key"
                )
            self.assertEqual(sentinel.read_text(encoding="utf-8"), "Origin: ExistingRepo\n")

    def test_refuses_symlink_output_dir_and_preserves_target_files(self) -> None:
        with tempfile.TemporaryDirectory(prefix="cp-apt-symlink-") as tmp:
            tmp_dir = Path(tmp)
            deb = _build_synthetic_deb(
                tmp_dir / "crosspaste_3.0.0-1_amd64.deb", version="3.0.0-1", arch="amd64"
            )
            real_target = tmp_dir / "real-target"
            real_target.mkdir()
            keep_file = real_target / "keep.txt"
            keep_file.write_text("do-not-delete\n", encoding="utf-8")

            link_out = tmp_dir / "repo-link"
            link_out.symlink_to(real_target)

            with self.assertRaises(ValueError):
                build_apt_repo.build_apt_repo([deb], link_out, signing_key_armored=None)

            self.assertTrue(link_out.is_symlink())
            self.assertEqual(link_out.resolve(), real_target.resolve())
            self.assertEqual(keep_file.read_text(encoding="utf-8"), "do-not-delete\n")

    def test_builds_legacy_flat_apt_bridge_without_duplicating_debs(self) -> None:
        with tempfile.TemporaryDirectory(prefix="cp-apt-legacy-flat-") as tmp:
            tmp_dir = Path(tmp)
            deb_dir = tmp_dir / "debs"
            deb_dir.mkdir()
            amd64_deb = _build_synthetic_deb(
                deb_dir / "crosspaste_3.0.0-3_amd64.deb",
                version="3.0.0-3",
                arch="amd64",
            )
            arm64_deb = _build_synthetic_deb(
                deb_dir / "crosspaste_3.0.0-3_arm64.deb",
                version="3.0.0-3",
                arch="arm64",
            )

            repo_dir = tmp_dir / "site" / "debian"
            rc = build_apt_repo.main(
                [
                    "--deb-dir",
                    str(deb_dir),
                    "--output-dir",
                    str(repo_dir),
                    "--emit-legacy-flat",
                    "--no-sign",
                ]
            )
            self.assertEqual(rc, 0)

            # Only pool/ should contain .deb payloads (no duplicate copies at repo root).
            self.assertEqual(list(repo_dir.glob("*.deb")), [])

            flat_pkg_raw = (repo_dir / "Packages").read_bytes()
            self.assertEqual(gzip.decompress((repo_dir / "Packages.gz").read_bytes()), flat_pkg_raw)
            self.assertEqual(lzma.decompress((repo_dir / "Packages.xz").read_bytes()), flat_pkg_raw)
            flat_pkg_text = flat_pkg_raw.decode("utf-8")
            for src_deb in (amd64_deb, arm64_deb):
                self.assertIn(
                    f"Filename: debian/pool/main/c/crosspaste/{src_deb.name}",
                    flat_pkg_text,
                )
                self.assertIn(
                    f"SHA256: {hashlib.sha256(src_deb.read_bytes()).hexdigest()}",
                    flat_pkg_text,
                )

            flat_release = (repo_dir / "Release").read_text(encoding="utf-8")
            self.assertIn("Origin: CrossPaste", flat_release)
            self.assertNotIn("Label:", flat_release)
            self.assertIn("Suite: debian", flat_release)
            self.assertNotIn("Codename:", flat_release)
            self.assertIn("Architectures: amd64 arm64", flat_release)
            self.assertIn(" Packages.xz\n", flat_release)

            stable_release = (repo_dir / "dists/stable/Release").read_text(encoding="utf-8")
            self.assertIn("Label: CrossPaste", stable_release)

    @unittest.skipUnless(shutil.which("gpg"), "gpg is required for signed APT repo test")
    def test_signed_dual_key_apt_repo_with_base64_legacy_key_and_fingerprint_guard(self) -> None:
        def _gen_ephemeral_gpg_key(gnupghome: Path, uid: str) -> tuple[str, bytes, str]:
            gnupghome.mkdir(parents=True, exist_ok=True)
            gnupghome.chmod(0o700)
            (gnupghome / "gpg.conf").write_text(
                "batch\nyes\npinentry-mode loopback\n", encoding="utf-8"
            )
            (gnupghome / "gpg-agent.conf").write_text(
                "allow-loopback-pinentry\n", encoding="utf-8"
            )
            env = {**os.environ, "GNUPGHOME": str(gnupghome)}
            subprocess.run(
                [
                    "gpg",
                    "--batch",
                    "--passphrase",
                    "",
                    "--quick-generate-key",
                    uid,
                    "ed25519",
                    "sign",
                    "never",
                ],
                env=env,
                check=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            out = subprocess.check_output(
                ["gpg", "--batch", "--with-colons", "--list-secret-keys"],
                env=env,
                text=True,
            )
            fpr = next(
                line.split(":")[9]
                for line in out.splitlines()
                if line.startswith("fpr:")
            )
            armored = subprocess.check_output(
                ["gpg", "--batch", "--armor", "--export-secret-keys", fpr],
                env=env,
                text=True,
            )
            binary = subprocess.check_output(
                ["gpg", "--batch", "--export-secret-keys", fpr],
                env=env,
            )
            return fpr, binary, armored

        gpg_base = "/tmp" if Path("/tmp").is_dir() else None
        with tempfile.TemporaryDirectory(prefix="cp-apt-g-", dir=gpg_base) as tmp:
            tmp_dir = Path(tmp)
            primary_fpr, _, primary_armored = _gen_ephemeral_gpg_key(
                tmp_dir / "p", "CrossPaste Primary <primary@example.com>"
            )
            legacy_fpr, legacy_binary, _ = _gen_ephemeral_gpg_key(
                tmp_dir / "l", "CrossPaste Legacy <legacy@example.com>"
            )
            self.assertNotEqual(primary_fpr, legacy_fpr)
            legacy_b64 = base64.b64encode(legacy_binary).decode("ascii")

            deb_dir = tmp_dir / "debs"
            deb_dir.mkdir()
            _build_synthetic_deb(
                deb_dir / "crosspaste_3.0.0-3_amd64.deb",
                version="3.0.0-3",
                arch="amd64",
            )

            repo_dir = tmp_dir / "site" / "debian"
            legacy_pub_out = tmp_dir / "legacy-pub.asc"

            # Mismatched expected fingerprint must fail fast before creating output.
            bad_fpr = ("0" if legacy_fpr[0] != "0" else "1") + legacy_fpr[1:]
            with self.assertRaises(ValueError):
                build_apt_repo.build_apt_repo(
                    [deb_dir / "crosspaste_3.0.0-3_amd64.deb"],
                    repo_dir,
                    signing_key_armored=primary_armored,
                    emit_legacy_flat=True,
                    legacy_signing_key_armored=legacy_b64,
                    expected_legacy_fingerprint=bad_fpr,
                    legacy_keyring_out=legacy_pub_out,
                )
            self.assertFalse(repo_dir.exists())
            self.assertFalse(legacy_pub_out.exists())

            # Matching fingerprint + Base64 binary legacy key succeeds and signs each index with its own key.
            with mock.patch.dict(
                os.environ,
                {
                    "TEST_APT_PRIMARY_KEY": primary_armored,
                    "TEST_APT_LEGACY_KEY": legacy_b64,
                },
            ):
                rc = build_apt_repo.main(
                    [
                        "--deb-dir",
                        str(deb_dir),
                        "--output-dir",
                        str(repo_dir),
                        "--signing-key-env",
                        "TEST_APT_PRIMARY_KEY",
                        "--emit-legacy-flat",
                        "--legacy-signing-key-env",
                        "TEST_APT_LEGACY_KEY",
                        "--expected-legacy-fingerprint",
                        legacy_fpr.lower(),
                        "--legacy-keyring-out",
                        str(legacy_pub_out),
                    ]
                )
            self.assertEqual(rc, 0)
            self.assertTrue((repo_dir / "dists/stable/InRelease").is_file())
            self.assertTrue((repo_dir / "InRelease").is_file())
            self.assertTrue((repo_dir / "Release.gpg").is_file())
            self.assertTrue(legacy_pub_out.is_file())

            # Verify flat InRelease succeeds ONLY against legacy public key, and dists/stable ONLY against primary.
            verify_legacy_home = tmp_dir / "verify-legacy"
            verify_legacy_home.mkdir(mode=0o700)
            v_legacy_env = {**os.environ, "GNUPGHOME": str(verify_legacy_home)}
            subprocess.run(
                ["gpg", "--batch", "--import", str(legacy_pub_out)],
                env=v_legacy_env,
                check=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            subprocess.run(
                ["gpg", "--batch", "--verify", str(repo_dir / "InRelease")],
                env=v_legacy_env,
                check=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            cross_check = subprocess.run(
                ["gpg", "--batch", "--verify", str(repo_dir / "dists/stable/InRelease")],
                env=v_legacy_env,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            self.assertNotEqual(cross_check.returncode, 0)

            verify_primary_home = tmp_dir / "verify-primary"
            verify_primary_home.mkdir(mode=0o700)
            v_primary_env = {**os.environ, "GNUPGHOME": str(verify_primary_home)}
            subprocess.run(
                ["gpg", "--batch", "--import", str(repo_dir / "crosspaste-archive-keyring.gpg")],
                env=v_primary_env,
                check=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            subprocess.run(
                ["gpg", "--batch", "--verify", str(repo_dir / "dists/stable/InRelease")],
                env=v_primary_env,
                check=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            cross_check_2 = subprocess.run(
                ["gpg", "--batch", "--verify", str(repo_dir / "InRelease")],
                env=v_primary_env,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            self.assertNotEqual(cross_check_2.returncode, 0)


class PackagingManifestAndScriptTests(unittest.TestCase):
    def test_repo_templates_and_spec_contracts(self) -> None:
        rpm_repo = (LINUX_DIR / "packaging/crosspaste.repo").read_text(encoding="utf-8")
        self.assertIn("baseurl=https://oss.crosspaste.com/site/rpm/", rpm_repo)
        self.assertIn("gpgcheck=1", rpm_repo)
        self.assertIn("repo_gpgcheck=1", rpm_repo)
        self.assertIn("gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-CrossPaste", rpm_repo)

        apt_sources = (LINUX_DIR / "packaging/crosspaste.sources").read_text(
            encoding="utf-8"
        )
        self.assertIn("Types: deb", apt_sources)
        self.assertIn("URIs: https://oss.crosspaste.com/site/debian", apt_sources)
        self.assertIn("Suites: stable", apt_sources)
        self.assertIn("Components: main", apt_sources)
        self.assertIn(
            "Signed-By: /usr/share/keyrings/crosspaste-archive-keyring.gpg", apt_sources
        )

        spec = (LINUX_DIR / "packaging/crosspaste.spec").read_text(encoding="utf-8")
        self.assertIn("Requires:       ca-certificates", spec)
        self.assertIn("%if 0%{?with_repo_config}", spec)
        self.assertIn("%config(noreplace) /etc/yum.repos.d/crosspaste.repo", spec)
        self.assertIn("/etc/pki/rpm-gpg/RPM-GPG-KEY-CrossPaste", spec)
        self.assertIn("__provides_exclude_from", spec)
        self.assertIn("__requires_exclude_from ^/usr/lib/crosspaste/plugins/.*$", spec)
        self.assertIn("%if 0%{?with_bundled_crossmouse}", spec)
        self.assertIn("License:        AGPL-3.0-only AND LicenseRef-CrossMouse-Proprietary", spec)
        self.assertIn("LICENSE-CrossMouse.txt", spec)
        self.assertNotRegex(spec, r"(?i)(/dev/uinput|\busermod\b|\bgpasswd\b|udev/rules\.d)")

        build_sh = (SCRIPTS_DIR / "build.sh").read_text(encoding="utf-8")
        self.assertRegex(build_sh, r"(?m)^Depends:.*\bca-certificates\b")
        self.assertIn("DEBIAN/preinst", build_sh)
        self.assertIn("crosspaste-conveyor-sources.bak", build_sh)
        self.assertIn('abort-upgrade', build_sh)
        self.assertIn("--bundled-crossmouse-dir", build_sh)
        self.assertIn("--bundled-crossmouse-tag", build_sh)
        self.assertIn("--bundled-crossmouse-manifest-url", build_sh)
        self.assertIn("render-deb-copyright", build_sh)
        self.assertIn("with_bundled_crossmouse 1", build_sh)
        self.assertNotRegex(build_sh, r"(?i)(/dev/uinput|\busermod\b|\bgpasswd\b|udev/rules\.d)")

        verify_sh = (SCRIPTS_DIR / "verify-package.sh").read_text(encoding="utf-8")
        self.assertIn("Depends is missing ca-certificates", verify_sh)
        self.assertIn("Requires is missing ca-certificates", verify_sh)
        self.assertIn("--expect-bundled-crossmouse", verify_sh)
        self.assertIn("--expect-pure-agpl", verify_sh)
        self.assertIn("assert_no_uinput_or_group_mutation", verify_sh)
        self.assertIn("LicenseRef-CrossMouse-Proprietary", verify_sh)

        metainfo = ET.parse(LINUX_DIR / "data/com.crosspaste.desktop.metainfo.xml")
        root = metainfo.getroot()
        self.assertEqual(root.findtext("id"), "com.crosspaste.desktop")

        dockerfile = (LINUX_DIR / "packaging/Dockerfile.el9").read_text(encoding="utf-8")
        self.assertIn("-c clippy", dockerfile)
        self.assertIn("cargo clippy --version", dockerfile)

    def test_linux_release_workflow_is_manual_only(self) -> None:
        wf_path = REPO_ROOT / ".github/workflows/linux-release.yml"
        wf = wf_path.read_text(encoding="utf-8")
        self.assertIn("workflow_dispatch:", wf)
        self.assertNotIn("\n  push:", wf)
        self.assertNotIn("\n  pull_request:", wf)
        self.assertIn("CROSSPASTE_APPIMAGE_MAX_GLIBC=2.34", wf)
        self.assertIn("build-rpm-repo.sh", wf)
        self.assertIn("build_apt_repo.py", wf)
        self.assertIn("LEGACY_CONVEYOR_APT_SIGNING_KEY", wf)
        self.assertIn("--emit-legacy-flat", wf)
        self.assertIn("generate_release_metadata.py", wf)
        # Pinned appimagetool release with SHA-256 verification (no mutable continuous tag).
        self.assertNotIn("/download/continuous/", wf)
        self.assertIn("/download/1.9.1/appimagetool-", wf)
        self.assertIn("sha256sum -c -", wf)
        # Ensure RPM_SIGNING_KEY and CROSSMOUSE_GITHUB_TOKEN are never passed into the build/AppImage container step.
        appimage_step_start = wf.index("Build, test, and package EL9 tarball and AppImage")
        rpm_step_start = wf.index("Package and sign EL9 RPM")
        appimage_step = wf[appimage_step_start:rpm_step_start]
        self.assertNotIn("secrets.RPM_SIGNING_KEY", appimage_step)
        self.assertNotIn("-e RPM_SIGNING_KEY", appimage_step)
        self.assertNotIn("secrets.CROSSMOUSE_RELEASE_TOKEN", appimage_step)
        self.assertNotIn("secrets.RELEASE_TOKEN", appimage_step)
        self.assertNotIn("-e CROSSMOUSE_GITHUB_TOKEN", appimage_step)
        self.assertIn("crossmouse_release_tag:", wf)
        self.assertIn("crossmouse_manifest_url:", wf)
        self.assertIn("bundled-plugins.json", wf)
        self.assertIn("--expect-bundled-crossmouse", wf)
        self.assertIn("--expect-pure-agpl", wf)

        build_sh = (SCRIPTS_DIR / "build.sh").read_text(encoding="utf-8")
        self.assertIn("check_bundled_crossmouse_glibc", build_sh)
        self.assertIn("CROSSPASTE_BUNDLED_PLUGIN_MAX_GLIBC", build_sh)
        self.assertIn("patchelf --set-rpath '$ORIGIN/../../..' \"${cm_bin}\"", build_sh)
        self.assertIn("patchelf is required to build an AppImage with bundled CrossMouse", build_sh)

        verify_sh = (SCRIPTS_DIR / "verify-package.sh").read_text(encoding="utf-8")
        self.assertIn("verify_appimage_bundled_crossmouse_runtime", verify_sh)
        self.assertIn("bundled CrossMouse requires patchelf-patched ELF RUNPATH", verify_sh)
        self.assertIn('$ORIGIN/../../..', verify_sh)

    def test_dual_mode_tarball_pure_agpl_and_bundled_crossmouse(self) -> None:
        """Exercise build.sh --tarball --skip-build in both pure AGPL and bundled CrossMouse modes."""
        sys.path.insert(0, str(REPO_ROOT / "tools" / "release"))
        import bundle_crossmouse as bc  # noqa: E402
        import test_bundle_crossmouse as tbc  # noqa: E402

        ws_ver = generate_release_metadata.read_workspace_version(REPO_ROOT / "Cargo.toml")
        uname_m = os.uname().machine
        expected_arch = "aarch64" if uname_m in ("aarch64", "arm64") else "x86_64"
        arch_label = "arm64" if expected_arch == "aarch64" else "x86_64"

        with tempfile.TemporaryDirectory(prefix="cp-linux-dual-") as tmp_str:
            tmp = Path(tmp_str)
            target_dir = tmp / "target"
            rel_dir = target_dir / "release"
            rel_dir.mkdir(parents=True)
            for bin_name in ("crosspaste-linux", "crosspaste-standalone"):
                p = rel_dir / bin_name
                p.write_text("#!/bin/sh\necho ok\n", encoding="utf-8")
                p.chmod(0o755)

            # 1. Pure AGPL build (no CrossMouse flags): zero plugins/ and zero LICENSE-CrossMouse.txt.
            pure_dist = tmp / "dist-pure"
            env_base = {
                **os.environ,
                "CARGO_TARGET_DIR": str(target_dir),
                "CROSSPASTE_APP_VERSION": ws_ver,
                "CROSSPASTE_APP_REVISION": "1",
            }
            proc_pure = subprocess.run(
                ["bash", str(SCRIPTS_DIR / "build.sh"), "release", "--tarball", "--skip-build", "--no-strip"],
                env={**env_base, "CROSSPASTE_DIST_DIR": str(pure_dist)},
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(proc_pure.returncode, 0, f"stderr={proc_pure.stderr}\nstdout={proc_pure.stdout}")
            pure_tar = pure_dist / f"crosspaste-{ws_ver}-linux-{arch_label}.tar.gz"
            self.assertTrue(pure_tar.is_file())
            with tarfile.open(pure_tar, "r:gz") as tf:
                names = tf.getnames()
            self.assertFalse(any("com.crosspaste.mouse" in n for n in names))
            self.assertFalse(any("LICENSE-CrossMouse.txt" in n for n in names))

            # 2. Bundled CrossMouse build: verified ELF, manifest.json, executable bit, LICENSE-CrossMouse.txt.
            cm_src = tbc.make_synthetic_crossmouse_release_dir(
                tmp / "cm-rel", version="0.1.0", min_app_version=ws_ver
            )
            bundled_dist = tmp / "dist-bundled"
            bundled_meta = bundled_dist / "bundled-plugins.json"
            proc_bundled = subprocess.run(
                [
                    "bash",
                    str(SCRIPTS_DIR / "build.sh"),
                    "release",
                    "--tarball",
                    "--skip-build",
                    "--no-strip",
                    "--bundled-crossmouse-dir",
                    str(cm_src),
                    "--bundled-crossmouse-metadata-out",
                    str(bundled_meta),
                ],
                env={**env_base, "CROSSPASTE_DIST_DIR": str(bundled_dist)},
                capture_output=True,
                text=True,
                check=False,
            )
            self.assertEqual(
                proc_bundled.returncode, 0, f"stderr={proc_bundled.stderr}\nstdout={proc_bundled.stdout}"
            )
            self.assertTrue(bundled_meta.is_file())
            bundled_tar = bundled_dist / f"crosspaste-{ws_ver}-linux-{arch_label}.tar.gz"
            extract_dir = tmp / "extract-bundled"
            with tarfile.open(bundled_tar, "r:gz") as tf:
                tf.extractall(extract_dir)
            bundle_root = extract_dir / f"crosspaste-{ws_ver}-linux-{arch_label}"
            bc.verify_staged_crossmouse(
                platform="linux",
                arch=expected_arch,
                plugin_dir=bundle_root / "plugins/com.crosspaste.mouse",
                license_file=bundle_root / "LICENSE-CrossMouse.txt",
                app_version=ws_ver,
                expected_version="0.1.0",
            )

    def test_shell_scripts_syntax_and_glibc_prefix_validation(self) -> None:
        for script in (
            "build.sh",
            "verify-package.sh",
            "build-rpm-repo.sh",
            "gpg_signing_key.sh",
        ):
            proc = subprocess.run(
                ["bash", "-n", str(SCRIPTS_DIR / script)],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            self.assertEqual(
                proc.returncode, 0, f"bash -n failed for {script}: {proc.stderr}"
            )

        # Ensure incomplete "GLIBC_" value is explicitly rejected as invalid (not ignored).
        build_sh_text = (SCRIPTS_DIR / "build.sh").read_text(encoding="utf-8")
        start_idx = build_sh_text.index("check_appimage_glibc_baseline() {")
        end_idx = build_sh_text.index("\n}\n", start_idx) + 3
        fn_src = build_sh_text[start_idx:end_idx]
        proc = subprocess.run(
            ["bash", "-s"],
            input=f"{fn_src}\nCROSSPASTE_APPIMAGE_MAX_GLIBC=GLIBC_ check_appimage_glibc_baseline /tmp\n",
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        self.assertNotEqual(proc.returncode, 0)
        self.assertIn("invalid CROSSPASTE_APPIMAGE_MAX_GLIBC", proc.stderr)

        # Ensure invalid CROSSPASTE_APP_REVISION is rejected early (including octal-looking 065536
        # and 64-bit integer overflow wrap-around values such as 18446744073709551617).
        for bad_rev in (
            "not-a-number",
            "065536",
            "70000",
            "18446744073709551617",
            "999999999999999999999",
        ):
            proc_rev = subprocess.run(
                ["bash", str(SCRIPTS_DIR / "build.sh"), "--tarball", "--skip-build"],
                env={"PATH": "/usr/bin:/bin", "CROSSPASTE_APP_REVISION": bad_rev},
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            self.assertNotEqual(proc_rev.returncode, 0, f"expected failure for revision={bad_rev}")
            self.assertIn("invalid revision", proc_rev.stderr)

        # Leading-zero decimal 08 must NOT trigger bash octal syntax error (it should proceed past revision check).
        proc_08 = subprocess.run(
            ["bash", str(SCRIPTS_DIR / "build.sh"), "--tarball", "--skip-build"],
            env={
                "PATH": "/usr/bin:/bin",
                "CROSSPASTE_APP_REVISION": "08",
                "CARGO_TARGET_DIR": "/nonexistent-crosspaste-target",
            },
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )
        self.assertNotIn("invalid revision", proc_08.stderr)
        self.assertNotIn("value too great for base", proc_08.stderr)
        self.assertIn("expected built binaries", proc_08.stderr)

    def test_portable_tarball_uses_standalone_cli_while_managed_packages_use_thin_cli(
        self,
    ) -> None:
        build_sh = (SCRIPTS_DIR / "build.sh").read_text(encoding="utf-8")
        # Portable `.tar.gz` must build and stage `crosspaste-standalone` (with `embedded-daemon`
        # so GTK4-less headless servers work), while `.deb`/`.rpm`/`.AppImage` build and stage
        # `crosspaste-thin` (`--no-default-features`) with no silent cross-variant fallback.
        self.assertIn(
            'cargo build -p crosspaste-cli --bin crosspaste "${CARGO_FLAGS[@]}"',
            build_sh,
        )
        self.assertIn(
            'cargo build -p crosspaste-cli --no-default-features --bin crosspaste "${CARGO_FLAGS[@]}"',
            build_sh,
        )
        self.assertIn(
            'install -m 755 "${RAW_CARGO_CLI_BIN}" "${RAW_STANDALONE_CLI_BIN}"',
            build_sh,
        )
        self.assertIn(
            'install -m 755 "${RAW_CARGO_CLI_BIN}" "${RAW_THIN_CLI_BIN}"',
            build_sh,
        )
        self.assertIn(
            'stage_portable_bundle "${TARBALL_WORK}/${BUNDLE_NAME}" "${STANDALONE_CLI_BIN}"',
            build_sh,
        )
        self.assertIn(
            'stage_portable_bundle "${RPM_STAGE_WORK}/${BUNDLE_NAME}" "${THIN_CLI_BIN}"',
            build_sh,
        )
        self.assertIn(
            'install -m 755 "${THIN_CLI_BIN}" "${DEB_ROOT}/usr/lib/crosspaste/bin/crosspaste"',
            build_sh,
        )
        self.assertIn(
            'install -m 755 "${THIN_CLI_BIN}" "${APPDIR}/usr/bin/crosspaste"',
            build_sh,
        )

        # Functional check 1: when both variants exist, `--tarball --skip-build` packages
        # `crosspaste-standalone`.
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            target_dir = tmp_path / "target"
            rel_dir = target_dir / "release"
            dist_dir = tmp_path / "dist"
            rel_dir.mkdir(parents=True)
            (rel_dir / "crosspaste-linux").write_bytes(b"FAKE_GUI_BIN")
            (rel_dir / "crosspaste").write_bytes(b"FAKE_AMBIGUOUS_CLI")
            (rel_dir / "crosspaste-thin").write_bytes(b"FAKE_THIN_CLI")
            (rel_dir / "crosspaste-standalone").write_bytes(b"FAKE_STANDALONE_CLI")

            proc = subprocess.run(
                [
                    "bash",
                    str(SCRIPTS_DIR / "build.sh"),
                    "release",
                    "--tarball",
                    "--skip-build",
                    "--no-strip",
                ],
                env={
                    "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
                    "CARGO_TARGET_DIR": str(target_dir),
                    "CROSSPASTE_DIST_DIR": str(dist_dir),
                },
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            self.assertEqual(
                proc.returncode,
                0,
                f"build.sh --tarball failed:\nstdout={proc.stdout}\nstderr={proc.stderr}",
            )
            tarballs = list(dist_dir.glob("crosspaste-*-linux-*.tar.gz"))
            self.assertEqual(len(tarballs), 1, f"expected 1 tarball, got {tarballs}")
            with tarfile.open(tarballs[0], "r:gz") as tf:
                cli_member = next(
                    m for m in tf.getmembers() if m.name.endswith("/bin/crosspaste")
                )
                extracted = tf.extractfile(cli_member)
                assert extracted is not None
                self.assertEqual(extracted.read(), b"FAKE_STANDALONE_CLI")

        # Functional check 2: when `crosspaste-standalone` is missing (e.g., after building only
        # `--deb`), `--tarball --skip-build` must fail instead of falling back to the thin CLI.
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            target_dir = tmp_path / "target"
            rel_dir = target_dir / "release"
            dist_dir = tmp_path / "dist"
            rel_dir.mkdir(parents=True)
            (rel_dir / "crosspaste-linux").write_bytes(b"FAKE_GUI_BIN")
            (rel_dir / "crosspaste").write_bytes(b"FAKE_THIN_CLI")
            (rel_dir / "crosspaste-thin").write_bytes(b"FAKE_THIN_CLI")

            proc_missing = subprocess.run(
                [
                    "bash",
                    str(SCRIPTS_DIR / "build.sh"),
                    "release",
                    "--tarball",
                    "--skip-build",
                    "--no-strip",
                ],
                env={
                    "PATH": os.environ.get("PATH", "/usr/bin:/bin"),
                    "CARGO_TARGET_DIR": str(target_dir),
                    "CROSSPASTE_DIST_DIR": str(dist_dir),
                },
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
            )
            self.assertNotEqual(proc_missing.returncode, 0)
            self.assertIn("crosspaste-standalone", proc_missing.stderr)
            self.assertEqual(list(dist_dir.glob("crosspaste-*-linux-*.tar.gz")), [])


if __name__ == "__main__":
    unittest.main()
