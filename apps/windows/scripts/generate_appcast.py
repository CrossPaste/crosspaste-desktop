#!/usr/bin/env python3
"""Generate, sign, and verify NetSparkleUpdater 3 Windows appcast feeds.

Supports zero-dependency RFC 8032 Ed25519 signing/verification via OpenSSL
(with automatic fallback to Python `cryptography` when available) so CI runners
and developer machines on Windows, macOS, and Linux can produce and audit
`appcast-windows.xml` and `checksum.txt` consistently.

Key formats accepted:
  - Raw 32-byte Ed25519 public key encoded as Base64 (44 chars; NetSparkle/Sparkle format)
  - Raw 32-byte Ed25519 seed private key encoded as Base64 (Sparkle format)
  - 64-byte expanded Ed25519 private key (seed || public) encoded as Base64 (NetSparkle format)
  - PKCS#8 PEM Ed25519 private key file
"""

from __future__ import annotations

import argparse
import base64
import datetime
import email.utils
import hashlib
import os
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.parse
import xml.etree.ElementTree as ET
from dataclasses import dataclass
from pathlib import Path

SPARKLE_NS = "http://www.andymatuschak.org/xml-namespaces/sparkle"
ALLOWED_INSTALLER_EXTS = (".exe", ".msi")
ALLOWED_PORTABLE_EXTS = (".zip",)
FEED_KINDS = ("installer", "portable")
ARCH_PATTERNS = {
    "arm64": ("arm64", "aarch64"),
    "x64": ("x64", "amd64", "x86_64", "win64"),
}

# RFC 8410 DER prefixes for raw 32-byte Ed25519 keys.
ED25519_PKCS8_PREFIX = bytes.fromhex("302e020100300506032b657004220420")
ED25519_SPKI_PREFIX = bytes.fromhex("302a300506032b6570032100")

SEMVER_RE = re.compile(r"^\d+\.\d+\.\d+(?:[-+][A-Za-z0-9.-]+)?$")
QUAD_VERSION_RE = re.compile(r"^\d+\.\d+\.\d+(?:\.\d+)?$")


@dataclass(frozen=True)
class InstallerArtifact:
    path: Path
    arch: str
    url: str
    signature: str
    length: int
    sha256: str


def _der_to_pem(der: bytes, label: str) -> bytes:
    b64 = base64.encodebytes(der).decode("ascii")
    return f"-----BEGIN {label}-----\n{b64}-----END {label}-----\n".encode("ascii")


def _pem_to_der(pem: bytes) -> bytes:
    lines = [
        line.strip()
        for line in pem.decode("ascii").splitlines()
        if line.strip() and not line.strip().startswith("-----")
    ]
    return base64.b64decode("".join(lines))


def _resolve_openssl() -> str:
    exe = shutil.which("openssl")
    if exe:
        return exe
    for candidate in (
        r"C:\Program Files\Git\usr\bin\openssl.exe",
        r"C:\Program Files\OpenSSL-Win64\bin\openssl.exe",
    ):
        if Path(candidate).is_file():
            return candidate
    raise RuntimeError("openssl executable not found on PATH (and Python `cryptography` is not installed).")


def _try_import_cryptography():
    try:
        from cryptography.hazmat.primitives import serialization
        from cryptography.hazmat.primitives.asymmetric.ed25519 import (
            Ed25519PrivateKey,
            Ed25519PublicKey,
        )

        return Ed25519PrivateKey, Ed25519PublicKey, serialization
    except Exception:
        return None


def parse_private_key_seed(raw_text_or_path: str) -> bytes:
    """Parse an Ed25519 private key from file path or inline string into a 32-byte seed."""
    candidate = raw_text_or_path.strip()
    if not candidate:
        raise ValueError("Ed25519 private key is empty.")

    path = Path(candidate)
    if "\n" not in candidate and path.is_file():
        content = path.read_text(encoding="utf-8").strip()
    else:
        content = candidate

    if "-----BEGIN" in content:
        der = _pem_to_der(content.encode("ascii"))
        if der.startswith(ED25519_PKCS8_PREFIX) and len(der) == len(ED25519_PKCS8_PREFIX) + 32:
            return der[len(ED25519_PKCS8_PREFIX) :]
        crypto = _try_import_cryptography()
        if crypto is not None:
            _, _, serialization = crypto
            key = serialization.load_pem_private_key(content.encode("ascii"), password=None)
            return key.private_bytes(
                encoding=serialization.Encoding.Raw,
                format=serialization.PrivateFormat.Raw,
                encryption_algorithm=serialization.NoEncryption(),
            )
        raise ValueError("Unsupported PEM Ed25519 private key encoding.")

    raw = base64.b64decode(content, validate=True)
    if len(raw) == 32:
        return raw
    if len(raw) == 64:
        # NetSparkle / Chaos.NaCl expanded private key: first 32 bytes are the RFC 8032 seed.
        return raw[:32]
    raise ValueError(
        f"Expected 32-byte seed or 64-byte expanded Base64 Ed25519 private key, got {len(raw)} bytes."
    )


def parse_public_key_raw(raw_text_or_path: str) -> bytes:
    """Parse an Ed25519 public key from file path or Base64 string into 32 raw bytes."""
    candidate = raw_text_or_path.strip()
    if not candidate:
        raise ValueError("Ed25519 public key is empty.")

    path = Path(candidate)
    if "\n" not in candidate and path.is_file():
        content = path.read_text(encoding="utf-8").strip()
    else:
        content = candidate

    if "-----BEGIN" in content:
        der = _pem_to_der(content.encode("ascii"))
        if der.startswith(ED25519_SPKI_PREFIX) and len(der) == len(ED25519_SPKI_PREFIX) + 32:
            return der[len(ED25519_SPKI_PREFIX) :]
        raise ValueError("Unsupported PEM Ed25519 public key encoding.")

    raw = base64.b64decode(content, validate=True)
    if len(raw) != 32:
        raise ValueError(f"Expected 32-byte Base64 Ed25519 public key, got {len(raw)} bytes.")
    return raw


def derive_public_key_raw(seed: bytes) -> bytes:
    if len(seed) != 32:
        raise ValueError("Ed25519 seed must be 32 bytes.")

    crypto = _try_import_cryptography()
    if crypto is not None:
        Ed25519PrivateKey, _, serialization = crypto
        priv = Ed25519PrivateKey.from_private_bytes(seed)
        return priv.public_key().public_bytes(
            encoding=serialization.Encoding.Raw,
            format=serialization.PublicFormat.Raw,
        )

    openssl = _resolve_openssl()
    with tempfile.TemporaryDirectory(prefix="crosspaste-ed25519-") as tmp:
        priv_pem = Path(tmp) / "priv.pem"
        priv_pem.write_bytes(_der_to_pem(ED25519_PKCS8_PREFIX + seed, "PRIVATE KEY"))
        proc = subprocess.run(
            [openssl, "pkey", "-in", str(priv_pem), "-pubout", "-outform", "DER"],
            check=True,
            capture_output=True,
        )
        der = proc.stdout
        if not der.startswith(ED25519_SPKI_PREFIX) or len(der) != len(ED25519_SPKI_PREFIX) + 32:
            raise RuntimeError("Unexpected SPKI DER returned by OpenSSL for Ed25519 public key.")
        return der[len(ED25519_SPKI_PREFIX) :]


def generate_keypair() -> tuple[str, str]:
    """Generate a new (private_seed_b64, public_key_b64) Ed25519 keypair."""
    seed = os.urandom(32)
    pub = derive_public_key_raw(seed)
    return base64.b64encode(seed).decode("ascii"), base64.b64encode(pub).decode("ascii")


def sign_file_ed25519(file_path: Path, seed: bytes) -> str:
    """Return the Base64-encoded 64-byte RFC 8032 Ed25519 signature of `file_path`."""
    if not file_path.is_file():
        raise FileNotFoundError(f"Installer file not found: {file_path}")

    crypto = _try_import_cryptography()
    if crypto is not None:
        Ed25519PrivateKey, _, _ = crypto
        priv = Ed25519PrivateKey.from_private_bytes(seed)
        sig = priv.sign(file_path.read_bytes())
        return base64.b64encode(sig).decode("ascii")

    openssl = _resolve_openssl()
    with tempfile.TemporaryDirectory(prefix="crosspaste-ed25519-") as tmp:
        priv_pem = Path(tmp) / "priv.pem"
        sig_file = Path(tmp) / "sig.bin"
        priv_pem.write_bytes(_der_to_pem(ED25519_PKCS8_PREFIX + seed, "PRIVATE KEY"))
        subprocess.run(
            [
                openssl,
                "pkeyutl",
                "-sign",
                "-inkey",
                str(priv_pem),
                "-rawin",
                "-in",
                str(file_path),
                "-out",
                str(sig_file),
            ],
            check=True,
            capture_output=True,
        )
        sig = sig_file.read_bytes()
        if len(sig) != 64:
            raise RuntimeError(f"Expected 64-byte Ed25519 signature, got {len(sig)} bytes.")
        return base64.b64encode(sig).decode("ascii")


def verify_file_ed25519(file_path: Path, public_key_raw: bytes, signature_b64: str) -> bool:
    """Verify a Base64-encoded RFC 8032 Ed25519 signature over `file_path`."""
    if not file_path.is_file():
        return False
    try:
        sig = base64.b64decode(signature_b64.strip(), validate=True)
    except Exception:
        return False
    if len(sig) != 64:
        return False

    crypto = _try_import_cryptography()
    if crypto is not None:
        _, Ed25519PublicKey, _ = crypto
        pub = Ed25519PublicKey.from_public_bytes(public_key_raw)
        try:
            pub.verify(sig, file_path.read_bytes())
            return True
        except Exception:
            return False

    openssl = _resolve_openssl()
    with tempfile.TemporaryDirectory(prefix="crosspaste-ed25519-") as tmp:
        pub_pem = Path(tmp) / "pub.pem"
        sig_file = Path(tmp) / "sig.bin"
        pub_pem.write_bytes(_der_to_pem(ED25519_SPKI_PREFIX + public_key_raw, "PUBLIC KEY"))
        sig_file.write_bytes(sig)
        proc = subprocess.run(
            [
                openssl,
                "pkeyutl",
                "-verify",
                "-pubin",
                "-inkey",
                str(pub_pem),
                "-rawin",
                "-in",
                str(file_path),
                "-sigfile",
                str(sig_file),
            ],
            check=False,
            capture_output=True,
        )
        return proc.returncode == 0


def compute_sha256(file_path: Path) -> str:
    digest = hashlib.sha256()
    with file_path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def detect_arch_from_filename(filename: str) -> str:
    lower = filename.lower()
    mentions_arm64 = any(token in lower for token in ARCH_PATTERNS["arm64"])
    mentions_x64 = any(token in lower for token in ARCH_PATTERNS["x64"])
    if mentions_arm64 and not mentions_x64:
        return "arm64"
    if mentions_x64 and not mentions_arm64:
        return "x64"
    raise ValueError(
        f"Cannot unambiguously determine Windows architecture (x64 vs arm64) from '{filename}'. "
        "Include 'x64' or 'arm64' in the filename or pass explicit <arch>=<path>."
    )


def allowed_exts_for_kind(kind: str) -> tuple[str, ...]:
    if kind == "installer":
        return ALLOWED_INSTALLER_EXTS
    if kind == "portable":
        return ALLOWED_PORTABLE_EXTS
    raise ValueError(f"Unsupported appcast kind '{kind}'; expected one of {FEED_KINDS}.")


def validate_installer_url(url: str, *, kind: str = "installer") -> None:
    allowed_exts = allowed_exts_for_kind(kind)
    parsed = urllib.parse.urlparse(url)
    if parsed.scheme not in ("https", "http") or not parsed.netloc:
        raise ValueError(f"Invalid Windows update download URL: '{url}'")
    path_lower = parsed.path.lower()
    if not any(path_lower.endswith(ext) for ext in allowed_exts):
        raise ValueError(
            f"Windows {kind} URL must end with one of {allowed_exts} (required by NetSparkleEngine), got '{url}'"
        )


def build_appcast_xml(
    short_version: str,
    full_version: str,
    artifacts: list[InstallerArtifact],
    release_notes_url: str,
    pub_date: str | None = None,
    *,
    kind: str = "installer",
) -> str:
    allowed_exts_for_kind(kind)
    if not SEMVER_RE.match(short_version):
        raise ValueError(f"Invalid short version '{short_version}'; expected SemVer x.y.z")
    if not QUAD_VERSION_RE.match(full_version):
        raise ValueError(f"Invalid full version '{full_version}'; expected x.y.z or x.y.z.rev")
    if not artifacts:
        raise ValueError(f"At least one Windows {kind} artifact is required.")

    ET.register_namespace("sparkle", SPARKLE_NS)
    rss = ET.Element(
        "rss",
        {
            "version": "2.0",
            "xmlns:sparkle": SPARKLE_NS,
        },
    )
    channel = ET.SubElement(rss, "channel")
    ET.SubElement(channel, "title").text = (
        "CrossPaste Windows Portable Updates"
        if kind == "portable"
        else "CrossPaste Windows Updates"
    )
    ET.SubElement(channel, "link").text = "https://crosspaste.com"
    ET.SubElement(channel, "description").text = (
        "Signed portable ZIP release updates for CrossPaste Desktop on Windows."
        if kind == "portable"
        else "Signed release updates for CrossPaste Desktop on Windows."
    )
    ET.SubElement(channel, "language").text = "en"

    effective_date = pub_date or email.utils.format_datetime(
        datetime.datetime.now(datetime.timezone.utc), usegmt=True
    )

    for artifact in artifacts:
        validate_installer_url(artifact.url, kind=kind)
        item = ET.SubElement(channel, "item")
        ET.SubElement(item, "title").text = f"Version {short_version} ({artifact.arch})"
        ET.SubElement(item, "pubDate").text = effective_date
        if release_notes_url:
            ET.SubElement(item, f"{{{SPARKLE_NS}}}releaseNotesLink").text = release_notes_url
        ET.SubElement(
            item,
            "enclosure",
            {
                "url": artifact.url,
                f"{{{SPARKLE_NS}}}version": full_version,
                f"{{{SPARKLE_NS}}}shortVersionString": short_version,
                f"{{{SPARKLE_NS}}}os": f"windows-{artifact.arch}",
                f"{{{SPARKLE_NS}}}edSignature": artifact.signature,
                "length": str(artifact.length),
                "type": "application/octet-stream",
            },
        )

    ET.indent(rss, space="  ")
    # Serialize without duplicating the explicit xmlns:sparkle declaration.
    rss.attrib.pop("xmlns:sparkle", None)
    xml_body = ET.tostring(rss, encoding="unicode", xml_declaration=False)
    return f'<?xml version="1.0" encoding="utf-8"?>\n{xml_body}\n'


def verify_appcast_xml(
    appcast_path: Path,
    public_key_raw: bytes,
    artifacts_dir: Path | None = None,
    *,
    kind: str = "installer",
) -> list[dict[str, str]]:
    """Parse and validate a Windows Sparkle appcast, optionally checking local files and Ed25519 signatures."""
    allowed_exts_for_kind(kind)
    tree = ET.parse(appcast_path)
    root = tree.getroot()
    if root.tag != "rss":
        raise ValueError(f"Expected <rss> root element, got <{root.tag}>")

    channel = root.find("channel")
    if channel is None:
        raise ValueError("Missing <channel> element in appcast XML.")

    items = channel.findall("item")
    if not items:
        raise ValueError("Appcast contains no <item> entries.")

    verified: list[dict[str, str]] = []
    seen_arches: set[str] = set()

    for item in items:
        enclosure = item.find("enclosure")
        if enclosure is None:
            raise ValueError("Appcast <item> is missing <enclosure>.")

        url = enclosure.attrib.get("url", "").strip()
        validate_installer_url(url, kind=kind)

        version = enclosure.attrib.get(f"{{{SPARKLE_NS}}}version", "").strip()
        short_version = enclosure.attrib.get(f"{{{SPARKLE_NS}}}shortVersionString", "").strip()
        os_attr = enclosure.attrib.get(f"{{{SPARKLE_NS}}}os", "").strip()
        sig = enclosure.attrib.get(f"{{{SPARKLE_NS}}}edSignature", "").strip()
        length_str = enclosure.attrib.get("length", "").strip()

        if not version or not short_version:
            raise ValueError("Appcast enclosure missing sparkle:version or sparkle:shortVersionString.")
        if os_attr not in ("windows-x64", "windows-arm64"):
            raise ValueError(f"Appcast enclosure has unexpected sparkle:os='{os_attr}'.")
        if os_attr in seen_arches:
            raise ValueError(f"Duplicate sparkle:os='{os_attr}' entry in appcast.")
        seen_arches.add(os_attr)
        if not sig:
            raise ValueError(f"Appcast enclosure for {os_attr} is missing sparkle:edSignature.")
        expected_len = int(length_str)
        if expected_len <= 0:
            raise ValueError(f"Appcast enclosure for {os_attr} has invalid length='{length_str}'.")

        filename = Path(urllib.parse.urlparse(url).path).name
        if artifacts_dir is not None:
            local_file = artifacts_dir / filename
            if not local_file.is_file():
                raise FileNotFoundError(f"Referenced installer missing in {artifacts_dir}: {filename}")
            actual_len = local_file.stat().st_size
            if actual_len != expected_len:
                raise ValueError(
                    f"Length mismatch for {filename}: appcast says {expected_len}, actual is {actual_len}."
                )
            if not verify_file_ed25519(local_file, public_key_raw, sig):
                raise ValueError(f"Ed25519 signature verification FAILED for {filename}.")

        verified.append(
            {
                "os": os_attr,
                "version": version,
                "short_version": short_version,
                "filename": filename,
                "url": url,
                "length": str(expected_len),
            }
        )

    return verified


def parse_installer_spec(spec: str, *, kind: str = "installer") -> tuple[str, Path]:
    allowed_exts = allowed_exts_for_kind(kind)
    if "=" in spec:
        arch, raw_path = spec.split("=", 1)
        arch = arch.strip().lower()
        if arch not in ("x64", "arm64"):
            raise ValueError(f"Unsupported architecture '{arch}' in '{spec}'; expected x64 or arm64.")
        path = Path(raw_path.strip())
    else:
        path = Path(spec.strip())
        arch = detect_arch_from_filename(path.name)

    if path.suffix.lower() not in allowed_exts:
        raise ValueError(
            f"Unsupported Windows {kind} extension for '{path.name}'; expected {allowed_exts}."
        )
    if not path.is_file():
        raise FileNotFoundError(f"Windows {kind} file not found: {path}")
    return arch, path


def cmd_keygen(args: argparse.Namespace) -> int:
    priv_b64, pub_b64 = generate_keypair()
    if args.private_out:
        priv_path = Path(args.private_out)
        priv_path.parent.mkdir(parents=True, exist_ok=True)
        priv_path.write_text(priv_b64 + "\n", encoding="utf-8")
        try:
            os.chmod(priv_path, 0o600)
        except OSError:
            pass
    if args.public_out:
        pub_path = Path(args.public_out)
        pub_path.parent.mkdir(parents=True, exist_ok=True)
        pub_path.write_text(pub_b64 + "\n", encoding="utf-8")
    if not args.private_out:
        print(f"PRIVATE_ED25519_KEY={priv_b64}")
    if not args.public_out:
        print(f"PUBLIC_ED25519_KEY={pub_b64}")
    return 0


def cmd_generate(args: argparse.Namespace) -> int:
    private_key_input = args.private_key or os.environ.get("CROSSPASTE_SPARKLE_PRIVATE_ED_KEY", "")
    seed = parse_private_key_seed(private_key_input)
    pub_raw = derive_public_key_raw(seed)
    pub_b64 = base64.b64encode(pub_raw).decode("ascii")

    if args.expected_public_key:
        expected_pub = parse_public_key_raw(args.expected_public_key)
        if expected_pub != pub_raw:
            raise ValueError("Derived Ed25519 public key does not match --expected-public-key.")

    base_url = args.base_url.rstrip("/")
    release_notes_url = args.release_notes_url or (
        f"https://github.com/CrossPaste/crosspaste-desktop/releases/tag/{args.full_version}"
    )

    artifacts: list[InstallerArtifact] = []
    seen_arches: set[str] = set()
    for spec in args.installer:
        arch, path = parse_installer_spec(spec, kind=args.kind)
        if arch in seen_arches:
            raise ValueError(f"Duplicate {args.kind} artifact specified for architecture '{arch}'.")
        seen_arches.add(arch)

        signature = sign_file_ed25519(path, seed)
        if not verify_file_ed25519(path, pub_raw, signature):
            raise RuntimeError(f"Self-verification of Ed25519 signature failed for {path}.")

        artifacts.append(
            InstallerArtifact(
                path=path,
                arch=arch,
                url=f"{base_url}/{urllib.parse.quote(path.name)}",
                signature=signature,
                length=path.stat().st_size,
                sha256=compute_sha256(path),
            )
        )

    xml_text = build_appcast_xml(
        short_version=args.version,
        full_version=args.full_version,
        artifacts=artifacts,
        release_notes_url=release_notes_url,
        pub_date=args.pub_date,
        kind=args.kind,
    )

    output_path = Path(args.output)
    output_path.parent.mkdir(parents=True, exist_ok=True)
    output_path.write_text(xml_text, encoding="utf-8")

    if args.public_key_out:
        pub_out = Path(args.public_key_out)
        pub_out.parent.mkdir(parents=True, exist_ok=True)
        pub_out.write_text(pub_b64 + "\n", encoding="utf-8")

    if args.checksum_out:
        checksum_entries: list[tuple[str, str]] = [
            (a.sha256, a.path.name) for a in artifacts
        ]
        for extra in args.checksum_extra or []:
            extra_path = Path(extra)
            if not extra_path.is_file():
                raise FileNotFoundError(f"Extra checksum file not found: {extra_path}")
            checksum_entries.append((compute_sha256(extra_path), extra_path.name))
        checksum_entries.sort(key=lambda pair: pair[1])
        checksum_path = Path(args.checksum_out)
        checksum_path.parent.mkdir(parents=True, exist_ok=True)
        checksum_path.write_text(
            "".join(f"{digest}  {name}\n" for digest, name in checksum_entries),
            encoding="utf-8",
        )

    print(f"Generated {output_path} ({len(artifacts)} signed Windows enclosure(s), pubkey={pub_b64})")
    return 0


def cmd_verify(args: argparse.Namespace) -> int:
    pub_input = args.public_key or os.environ.get("CROSSPASTE_SPARKLE_PUBLIC_ED_KEY", "")
    pub_raw = parse_public_key_raw(pub_input)
    artifacts_dir = Path(args.artifacts_dir) if args.artifacts_dir else None
    verified = verify_appcast_xml(
        Path(args.appcast), pub_raw, artifacts_dir=artifacts_dir, kind=args.kind
    )
    for entry in verified:
        print(
            f"OK {entry['os']} {entry['version']} ({entry['short_version']}) -> {entry['filename']} ({entry['length']} bytes)"
        )
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Generate, Ed25519-sign, and verify CrossPaste Windows NetSparkle appcast feeds."
    )
    sub = parser.add_subparsers(dest="command", required=True)

    p_keygen = sub.add_parser("keygen", help="Generate a new Ed25519 signing keypair.")
    p_keygen.add_argument("--private-out", help="Write Base64 32-byte private seed to this path.")
    p_keygen.add_argument("--public-out", help="Write Base64 32-byte public key (NetSparkle_Ed25519.pub) to this path.")
    p_keygen.set_defaults(func=cmd_keygen)

    p_gen = sub.add_parser("generate", help="Sign Windows installers or portable ZIPs and write a Sparkle appcast.")
    p_gen.add_argument(
        "--kind",
        choices=FEED_KINDS,
        default="installer",
        help="Artifact feed type: 'installer' (.exe/.msi -> appcast-windows.xml) or 'portable' (.zip -> appcast-windows-portable.xml).",
    )
    p_gen.add_argument("--version", required=True, help="Short SemVer version (e.g. 3.0.0).")
    p_gen.add_argument("--full-version", required=True, help="Full monotonic version (e.g. 3.0.0.1).")
    p_gen.add_argument(
        "--base-url",
        required=True,
        help="Public HTTPS base URL where installers will be hosted (e.g. https://oss.crosspaste.com/3.0.0.1).",
    )
    p_gen.add_argument(
        "--installer",
        action="append",
        required=True,
        help="Installer path or '<arch>=<path>' (repeatable for x64 and arm64).",
    )
    p_gen.add_argument(
        "--private-key",
        help="Ed25519 private key (Base64 seed/64-byte or PEM path). Defaults to $CROSSPASTE_SPARKLE_PRIVATE_ED_KEY.",
    )
    p_gen.add_argument(
        "--expected-public-key",
        help="Optional Base64 or path to public key to guard against key mismatch.",
    )
    p_gen.add_argument("--release-notes-url", help="Release notes URL for sparkle:releaseNotesLink.")
    p_gen.add_argument("--pub-date", help="Optional RFC 2822 UTC pubDate override.")
    p_gen.add_argument("--output", required=True, help="Output path for appcast-windows.xml.")
    p_gen.add_argument("--public-key-out", help="Optional path to write derived NetSparkle_Ed25519.pub.")
    p_gen.add_argument("--checksum-out", help="Optional path to write SHA256 checksum.txt.")
    p_gen.add_argument(
        "--checksum-extra",
        action="append",
        help="Additional release files (e.g. MSIX, portable ZIP) to include in checksum.txt.",
    )
    p_gen.set_defaults(func=cmd_generate)

    p_ver = sub.add_parser("verify", help="Validate Windows Sparkle appcast XML and verify Ed25519 signatures.")
    p_ver.add_argument(
        "--kind",
        choices=FEED_KINDS,
        default="installer",
        help="Expected artifact feed type ('installer' or 'portable').",
    )
    p_ver.add_argument("--appcast", required=True, help="Path to appcast-windows.xml or appcast-windows-portable.xml.")
    p_ver.add_argument(
        "--public-key",
        help="Base64 public key or path to NetSparkle_Ed25519.pub. Defaults to $CROSSPASTE_SPARKLE_PUBLIC_ED_KEY.",
    )
    p_ver.add_argument(
        "--artifacts-dir",
        help="Optional directory containing the installer binaries referenced by the appcast for full signature verification.",
    )
    p_ver.set_defaults(func=cmd_verify)

    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    return args.func(args)


if __name__ == "__main__":
    sys.exit(main())
