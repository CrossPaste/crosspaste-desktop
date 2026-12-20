#!/usr/bin/env python3
"""Generate, sign, and verify Sparkle 2 macOS appcast feeds and release metadata.

Supports zero-dependency RFC 8032 PureEdDSA (Ed25519) signing and verification
via OpenSSL 3+ (auto-skipping macOS Apple LibreSSL, with automatic fallback to
Python `cryptography` when available) plus cross-platform signing for 96-byte
legacy Sparkle / Hydraulic Conveyor exported Ed25519 keys (`conveyor keys export`).

Key formats accepted:
  - Raw 32-byte Ed25519 public key encoded as Base64 (44 chars; Sparkle `SUPublicEDKey`)
  - Raw 32-byte Ed25519 seed private key encoded as Base64 (Sparkle 2.6+ `generate_keys` format)
  - 64-byte expanded Ed25519 private key (seed || public) encoded as Base64
  - 96-byte legacy Sparkle / Conveyor `sparkle.key` (pre-hashed scalar || prefix || public) Base64
  - PKCS#8 PEM Ed25519 private key file
"""

from __future__ import annotations

import argparse
import base64
import datetime
import email.utils
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.parse
import xml.etree.ElementTree as ET
from dataclasses import dataclass
from functools import lru_cache
from pathlib import Path

SPARKLE_NS = "http://www.andymatuschak.org/xml-namespaces/sparkle"
ALLOWED_ARCHIVE_EXTS = (".zip", ".dmg", ".tar.xz")
ARCH_ORDER = {"universal": 0, "arm64": 1, "x86_64": 2}
ARCH_PATTERNS = {
    "universal": ("universal", "fat"),
    "arm64": ("arm64", "aarch64"),
    "x86_64": ("x86_64", "amd64", "x64", "intel"),
}

# RFC 8410 DER prefixes for raw 32-byte Ed25519 keys.
ED25519_PKCS8_PREFIX = bytes.fromhex("302e020100300506032b657004220420")
ED25519_SPKI_PREFIX = bytes.fromhex("302a300506032b6570032100")

# RFC 8032 Section 5.1 Ed25519 curve constants (used only for 96-byte legacy
# pre-hashed Sparkle / Conveyor keys that OpenSSL pkeyutl cannot load directly).
_ED25519_P = (1 << 255) - 19
_ED25519_L = (1 << 252) + 27742317777372353535851937790883648493
_ED25519_D = (-121665 * pow(121666, _ED25519_P - 2, _ED25519_P)) % _ED25519_P
_ED25519_BY = (4 * pow(5, _ED25519_P - 2, _ED25519_P)) % _ED25519_P
_ED25519_BX = 15112221349535400772501151409588531511454012693041857206046113283949847762202
_ED25519_BASE = (_ED25519_BX, _ED25519_BY, 1, (_ED25519_BX * _ED25519_BY) % _ED25519_P)

SEMVER_RE = re.compile(r"^\d+\.\d+\.\d+(?:[-+][A-Za-z0-9.-]+)?$")
REVISION_RE = re.compile(r"^(?:0|[1-9][0-9]*)$")
QUAD_VERSION_RE = re.compile(r"^\d+\.\d+\.\d+\.(?:0|[1-9][0-9]*)$")
MIN_OS_RE = re.compile(r"^\d+\.\d+(?:\.\d+)?$")


@dataclass(frozen=True)
class Ed25519SigningKey:
    """Normalized Ed25519 signing key supporting both 32-byte seeds and 96-byte legacy Sparkle keys."""

    public_key: bytes
    seed: bytes | None = None
    expanded_scalar: bytes | None = None
    expanded_prefix: bytes | None = None


@dataclass(frozen=True)
class ArchiveArtifact:
    path: Path
    arch: str
    url: str
    signature: str
    length: int
    sha256: str


def _ed_point_add(
    p1: tuple[int, int, int, int], p2: tuple[int, int, int, int]
) -> tuple[int, int, int, int]:
    x1, y1, z1, t1 = p1
    x2, y2, z2, t2 = p2
    p = _ED25519_P
    a = ((y1 - x1) * (y2 - x2)) % p
    b = ((y1 + x1) * (y2 + x2)) % p
    c = (t1 * 2 * _ED25519_D * t2) % p
    d = (z1 * 2 * z2) % p
    e = (b - a) % p
    f = (d - c) % p
    g = (d + c) % p
    h = (b + a) % p
    return ((e * f) % p, (g * h) % p, (f * g) % p, (e * h) % p)


def _ed_scalar_mult_base(scalar: int) -> tuple[int, int, int, int]:
    q = (0, 1, 1, 0)
    pt = _ED25519_BASE
    k = scalar
    while k > 0:
        if k & 1:
            q = _ed_point_add(q, pt)
        pt = _ed_point_add(pt, pt)
        k >>= 1
    return q


def _ed_encode_point(pt: tuple[int, int, int, int]) -> bytes:
    x, y, z, _ = pt
    inv_z = pow(z, _ED25519_P - 2, _ED25519_P)
    x = (x * inv_z) % _ED25519_P
    y = (y * inv_z) % _ED25519_P
    enc = bytearray(y.to_bytes(32, "little"))
    enc[31] |= (x & 1) << 7
    return bytes(enc)


def _sha512_file_with_prefix(file_path: Path, *prefixes: bytes) -> bytes:
    digest = hashlib.sha512()
    for prefix in prefixes:
        digest.update(prefix)
    with file_path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.digest()


def _sign_file_expanded_ed25519(
    file_path: Path, scalar_bytes: bytes, prefix_bytes: bytes, public_key: bytes
) -> str:
    """Sign raw file bytes using a 96-byte Sparkle/Conveyor pre-hashed Ed25519 key."""
    a = int.from_bytes(scalar_bytes, "little")
    r_hash = _sha512_file_with_prefix(file_path, prefix_bytes)
    r = int.from_bytes(r_hash, "little") % _ED25519_L
    r_enc = _ed_encode_point(_ed_scalar_mult_base(r))

    k_hash = _sha512_file_with_prefix(file_path, r_enc, public_key)
    k = int.from_bytes(k_hash, "little") % _ED25519_L
    s = (r + k * a) % _ED25519_L
    sig = r_enc + s.to_bytes(32, "little")
    return base64.b64encode(sig).decode("ascii")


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


def _openssl_candidates() -> list[str]:
    raw_candidates: list[str] = []
    env_bin = os.environ.get("OPENSSL_BIN", "").strip()
    if env_bin:
        raw_candidates.append(env_bin)

    which_exe = shutil.which("openssl")
    if which_exe:
        raw_candidates.append(which_exe)

    # Fallback to standard Homebrew OpenSSL locations (including keg-only openssl@3) when
    # PATH points to macOS system /usr/bin/openssl (LibreSSL), which `_probe_openssl_ed25519` skips.
    for fixed in (
        "/opt/homebrew/bin/openssl",
        "/opt/homebrew/opt/openssl@3/bin/openssl",
        "/usr/local/bin/openssl",
        "/usr/local/opt/openssl@3/bin/openssl",
        "/usr/bin/openssl",
    ):
        raw_candidates.append(fixed)

    dedup: list[str] = []
    seen: set[str] = set()
    for candidate in raw_candidates:
        p = Path(candidate)
        if not p.is_file():
            continue
        try:
            resolved = str(p.resolve())
        except OSError:
            resolved = candidate
        if resolved not in seen:
            seen.add(resolved)
            dedup.append(candidate)
    return dedup


def _probe_openssl_ed25519(openssl_exe: str) -> bool:
    """Return True iff `openssl_exe` supports Ed25519 key loading and `pkeyutl -rawin`."""
    try:
        ver_proc = subprocess.run(
            [openssl_exe, "version"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=False,
        )
    except OSError:
        return False
    if ver_proc.returncode != 0:
        return False
    ver_text = ver_proc.stdout.decode("utf-8", errors="replace").strip()
    if "LibreSSL" in ver_text:
        return False

    # Probe real Ed25519 signing support (`pkeyutl -sign -rawin`) using non-empty RFC 8032 test vector 2
    # (OpenSSL 3 `pkeyutl -rawin` rejects 0-byte input files with "Could not allocate 0 bytes").
    test_seed = bytes.fromhex("4ccd089b28ff96da9db6c346ec114e0f5b8a319f35aba624da8cf6ed4fb8a6fb")
    expected_sig = bytes.fromhex(
        "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da"
        "085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00"
    )
    priv_pem = _der_to_pem(ED25519_PKCS8_PREFIX + test_seed, "PRIVATE KEY")
    with tempfile.TemporaryDirectory() as tmp:
        priv_path = Path(tmp) / "probe.pem"
        msg_path = Path(tmp) / "msg.bin"
        sig_path = Path(tmp) / "sig.bin"
        priv_path.write_bytes(priv_pem)
        msg_path.write_bytes(b"\x72")
        proc = subprocess.run(
            [
                openssl_exe,
                "pkeyutl",
                "-sign",
                "-inkey",
                str(priv_path),
                "-rawin",
                "-in",
                str(msg_path),
                "-out",
                str(sig_path),
            ],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            check=False,
        )
        return proc.returncode == 0 and sig_path.is_file() and sig_path.read_bytes() == expected_sig


@lru_cache(maxsize=1)
def _resolve_openssl() -> str:
    found_any = False
    for candidate in _openssl_candidates():
        found_any = True
        if _probe_openssl_ed25519(candidate):
            return candidate
    if found_any:
        raise RuntimeError(
            "No Ed25519-capable OpenSSL binary found (macOS system LibreSSL does not support Ed25519 `pkeyutl -rawin`). "
            "Install OpenSSL 3+ (e.g. `brew install openssl@3`), set `OPENSSL_BIN=/path/to/openssl`, "
            "or install Python `cryptography`."
        )
    raise RuntimeError(
        "openssl executable not found on PATH (and Python `cryptography` is not installed). "
        "Install OpenSSL 3+ (e.g. `brew install openssl@3`), set `OPENSSL_BIN`, or install Python `cryptography`."
    )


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


def _run_openssl(args: list[str], *, check: bool = True) -> subprocess.CompletedProcess[bytes]:
    openssl = _resolve_openssl()
    return subprocess.run(
        [openssl, *args],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=check,
    )


def _read_key_text(raw_text_or_path: str, *, allow_stdin: bool) -> str:
    candidate = raw_text_or_path.strip()
    if not candidate:
        raise ValueError("Ed25519 key is empty.")
    if allow_stdin and candidate == "-":
        content = sys.stdin.read().strip()
    else:
        path = Path(candidate)
        if "\n" not in candidate and path.is_file():
            content = path.read_text(encoding="utf-8").strip()
        else:
            content = candidate
    if not content:
        raise ValueError("Ed25519 key content is empty.")
    return content


def parse_signing_key(raw_text_or_path: str) -> Ed25519SigningKey:
    """Parse an Ed25519 signing key (32-byte seed, 64-byte seed||pub, 96-byte Sparkle/Conveyor legacy key, or PEM)."""
    content = _read_key_text(raw_text_or_path, allow_stdin=True)

    if "-----BEGIN" in content:
        der = _pem_to_der(content.encode("ascii"))
        if der.startswith(ED25519_PKCS8_PREFIX) and len(der) == len(ED25519_PKCS8_PREFIX) + 32:
            seed = der[len(ED25519_PKCS8_PREFIX) :]
            return Ed25519SigningKey(public_key=derive_public_key_bytes(seed), seed=seed)
        crypto = _try_import_cryptography()
        if crypto is not None:
            _, _, serialization = crypto
            key = serialization.load_pem_private_key(content.encode("ascii"), password=None)
            seed = key.private_bytes(
                encoding=serialization.Encoding.Raw,
                format=serialization.PrivateFormat.Raw,
                encryption_algorithm=serialization.NoEncryption(),
            )
            return Ed25519SigningKey(public_key=derive_public_key_bytes(seed), seed=seed)
        raise ValueError("Unsupported PEM Ed25519 private key format.")

    try:
        raw = base64.b64decode(content, validate=True)
    except Exception as exc:
        raise ValueError(f"Invalid Base64 Ed25519 private key: {exc}") from exc

    if len(raw) == 32:
        return Ed25519SigningKey(public_key=derive_public_key_bytes(raw), seed=raw)

    if len(raw) == 64:
        seed, embedded_pub = raw[:32], raw[32:]
        derived_pub = derive_public_key_bytes(seed)
        if embedded_pub != derived_pub:
            raise ValueError("64-byte Ed25519 private key has mismatched embedded public key.")
        return Ed25519SigningKey(public_key=derived_pub, seed=seed)

    if len(raw) == 96:
        # Sparkle < 2.6 & Hydraulic Conveyor (`conveyor keys export` -> `sparkle.key`) format:
        # 32-byte scalar || 32-byte nonce prefix || 32-byte compressed public key.
        # Note: Sparkle < 2.6 stores a pre-clamped scalar, whereas Conveyor exports an
        # unclamped scalar whose public key is clamp(scalar) * B. Support both safely by
        # matching the embedded public key.
        scalar_bytes, prefix_bytes, embedded_pub = raw[:32], raw[32:64], raw[64:96]
        clamped = bytearray(scalar_bytes)
        clamped[0] &= 248
        clamped[31] &= 63
        clamped[31] |= 64
        clamped_bytes = bytes(clamped)

        if _ed_encode_point(_ed_scalar_mult_base(int.from_bytes(scalar_bytes, "little"))) == embedded_pub:
            effective_scalar = scalar_bytes
        elif _ed_encode_point(_ed_scalar_mult_base(int.from_bytes(clamped_bytes, "little"))) == embedded_pub:
            effective_scalar = clamped_bytes
        else:
            raise ValueError("96-byte legacy Sparkle/Conveyor Ed25519 key has mismatched embedded public key.")
        return Ed25519SigningKey(
            public_key=embedded_pub,
            expanded_scalar=effective_scalar,
            expanded_prefix=prefix_bytes,
        )

    raise ValueError(
        "Ed25519 private key must decode to 32 bytes (Sparkle 2 seed), "
        f"64 bytes (seed || public), or 96 bytes (legacy Sparkle / Conveyor sparkle.key); got {len(raw)} bytes."
    )


def parse_private_key_seed(raw_text_or_path: str) -> bytes:
    """Parse an Ed25519 seed private key into 32 raw bytes."""
    key = parse_signing_key(raw_text_or_path)
    if key.seed is None:
        raise ValueError(
            "96-byte legacy Sparkle/Conveyor key is pre-hashed and has no raw 32-byte seed; "
            "use parse_signing_key() instead."
        )
    return key.seed


def parse_public_key_bytes(raw_text_or_path: str) -> bytes:
    """Parse an Ed25519 public key from file path or inline string into 32 raw bytes."""
    content = _read_key_text(raw_text_or_path, allow_stdin=False)

    if "-----BEGIN" in content:
        der = _pem_to_der(content.encode("ascii"))
        if der.startswith(ED25519_SPKI_PREFIX) and len(der) == len(ED25519_SPKI_PREFIX) + 32:
            return der[len(ED25519_SPKI_PREFIX) :]
        raise ValueError("Unsupported PEM Ed25519 public key format.")

    try:
        raw = base64.b64decode(content, validate=True)
    except Exception as exc:
        raise ValueError(f"Invalid Base64 Ed25519 public key: {exc}") from exc

    if len(raw) != 32:
        raise ValueError(f"Ed25519 public key must decode to 32 bytes (got {len(raw)} bytes).")
    return raw


def derive_public_key_bytes(seed: bytes) -> bytes:
    """Derive the 32-byte Ed25519 public key from a 32-byte private seed."""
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

    priv_pem = _der_to_pem(ED25519_PKCS8_PREFIX + seed, "PRIVATE KEY")
    with tempfile.TemporaryDirectory() as tmp:
        priv_path = Path(tmp) / "priv.pem"
        priv_path.write_bytes(priv_pem)
        proc = _run_openssl(["pkey", "-in", str(priv_path), "-pubout", "-outform", "DER"])
        der = proc.stdout
        if not der.startswith(ED25519_SPKI_PREFIX) or len(der) != len(ED25519_SPKI_PREFIX) + 32:
            raise RuntimeError("Unexpected SPKI DER length from OpenSSL Ed25519 public key derivation.")
        return der[len(ED25519_SPKI_PREFIX) :]


def sign_file_ed25519(file_path: Path, key: bytes | Ed25519SigningKey) -> str:
    """Sign raw file bytes with RFC 8032 PureEdDSA (Sparkle 2 `sparkle:edSignature`)."""
    if not file_path.is_file():
        raise FileNotFoundError(f"Archive not found: {file_path}")

    if isinstance(key, Ed25519SigningKey):
        if key.seed is None:
            if key.expanded_scalar is None or key.expanded_prefix is None:
                raise ValueError("Invalid Ed25519SigningKey: missing both seed and expanded key.")
            return _sign_file_expanded_ed25519(
                file_path, key.expanded_scalar, key.expanded_prefix, key.public_key
            )
        seed = key.seed
    else:
        seed = key

    if len(seed) != 32:
        raise ValueError("Ed25519 seed must be 32 bytes.")

    crypto = _try_import_cryptography()
    if crypto is not None:
        Ed25519PrivateKey, _, _ = crypto
        priv = Ed25519PrivateKey.from_private_bytes(seed)
        sig = priv.sign(file_path.read_bytes())
        return base64.b64encode(sig).decode("ascii")

    priv_pem = _der_to_pem(ED25519_PKCS8_PREFIX + seed, "PRIVATE KEY")
    with tempfile.TemporaryDirectory() as tmp:
        priv_path = Path(tmp) / "priv.pem"
        sig_path = Path(tmp) / "sig.bin"
        priv_path.write_bytes(priv_pem)
        _run_openssl(
            [
                "pkeyutl",
                "-sign",
                "-inkey",
                str(priv_path),
                "-rawin",
                "-in",
                str(file_path),
                "-out",
                str(sig_path),
            ]
        )
        sig = sig_path.read_bytes()
        if len(sig) != 64:
            raise RuntimeError(f"Expected 64-byte Ed25519 signature, got {len(sig)} bytes.")
        return base64.b64encode(sig).decode("ascii")


def verify_file_ed25519(file_path: Path, public_key: bytes, signature_b64: str) -> bool:
    """Verify an RFC 8032 PureEdDSA Base64 signature over raw file bytes."""
    if len(public_key) != 32:
        raise ValueError("Ed25519 public key must be 32 bytes.")
    try:
        sig = base64.b64decode(signature_b64.strip(), validate=True)
    except Exception:
        return False
    if len(sig) != 64:
        return False

    crypto = _try_import_cryptography()
    if crypto is not None:
        _, Ed25519PublicKey, _ = crypto
        pub = Ed25519PublicKey.from_public_bytes(public_key)
        try:
            pub.verify(sig, file_path.read_bytes())
            return True
        except Exception:
            return False

    pub_pem = _der_to_pem(ED25519_SPKI_PREFIX + public_key, "PUBLIC KEY")
    with tempfile.TemporaryDirectory() as tmp:
        pub_path = Path(tmp) / "pub.pem"
        sig_path = Path(tmp) / "sig.bin"
        pub_path.write_bytes(pub_pem)
        sig_path.write_bytes(sig)
        proc = _run_openssl(
            [
                "pkeyutl",
                "-verify",
                "-pubin",
                "-inkey",
                str(pub_path),
                "-rawin",
                "-in",
                str(file_path),
                "-sigfile",
                str(sig_path),
            ],
            check=False,
        )
        return proc.returncode == 0


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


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


def resolve_full_version(
    version: str, revision: str | int | None, full_version: str | None
) -> tuple[str, int]:
    if full_version:
        fv = full_version.strip()
        if not QUAD_VERSION_RE.match(fv):
            raise ValueError(
                f"Invalid --full-version '{fv}' (expected x.y.z.<revision> without leading zeros)."
            )
        prefix, rev_str = fv.rsplit(".", 1)
        rev = validate_revision(rev_str)
        if prefix != version:
            raise ValueError(f"--full-version '{fv}' does not match --version '{version}'.")
        if revision is not None:
            parsed_rev = validate_revision(revision)
            if parsed_rev != rev:
                raise ValueError(f"--revision {revision} conflicts with --full-version '{fv}'.")
        return fv, rev

    if revision is None:
        raise ValueError("Either --revision or --full-version must be provided.")
    rev = validate_revision(revision)
    return f"{version}.{rev}", rev


def detect_archive_arch(path: Path) -> str:
    lower = path.name.lower()
    if not any(lower.endswith(ext) for ext in ALLOWED_ARCHIVE_EXTS):
        raise ValueError(
            f"Unsupported macOS archive extension for '{path.name}' "
            f"(expected one of {', '.join(ALLOWED_ARCHIVE_EXTS)})."
        )
    tokens = [tok for tok in re.split(r"[^a-z0-9]+", lower) if tok]
    # Recombine x86_64 which splits on '_'
    if "x86_64" in lower:
        tokens.append("x86_64")
    matched: list[str] = []
    for arch, aliases in ARCH_PATTERNS.items():
        if any(alias in tokens for alias in aliases):
            matched.append(arch)
    if len(matched) != 1:
        raise ValueError(
            f"Could not unambiguously infer macOS architecture from '{path.name}' "
            f"(matched={matched}; include 'universal', 'arm64', or 'x86_64' in filename)."
        )
    return matched[0]


def validate_base_url(base_url: str, *, allow_http: bool = False) -> str:
    parsed = urllib.parse.urlparse(base_url.strip())
    allowed_schemes = ("https", "http") if allow_http else ("https",)
    if parsed.scheme.lower() not in allowed_schemes or not parsed.netloc:
        raise ValueError(
            f"Invalid --base-url '{base_url}' (must be a valid {' or '.join(allowed_schemes)} URL)."
        )
    return base_url.strip().rstrip("/")


def _is_shared_macos_feed_name(path: Path) -> bool:
    return path.name.lower() == "appcast-macos.xml"


def build_appcast_xml(
    *,
    artifacts: list[ArchiveArtifact],
    version: str,
    full_version: str,
    min_system_version: str,
    release_notes_url: str,
    channel_title: str = "CrossPaste macOS Updates",
    channel_description: str = "CrossPaste Desktop native macOS release feed.",
    pub_date: str | None = None,
    emit_hardware_requirements: bool = True,
) -> str:
    """Render a Sparkle 2 compliant RSS 2.0 appcast document."""
    if not artifacts:
        raise ValueError("At least one archive artifact is required.")

    ET.register_namespace("sparkle", SPARKLE_NS)
    rss = ET.Element("rss", {"version": "2.0"})
    channel = ET.SubElement(rss, "channel")
    ET.SubElement(channel, "title").text = channel_title
    ET.SubElement(channel, "description").text = channel_description
    ET.SubElement(channel, "language").text = "en"

    formatted_date = pub_date or email.utils.format_datetime(
        datetime.datetime.now(datetime.timezone.utc)
    )

    ordered = sorted(artifacts, key=lambda a: ARCH_ORDER.get(a.arch, 99))
    for art in ordered:
        item = ET.SubElement(channel, "item")
        arch_label = "" if art.arch == "universal" else f" ({art.arch})"
        ET.SubElement(item, "title").text = f"CrossPaste {version}{arch_label}"
        ET.SubElement(item, "pubDate").text = formatted_date
        ET.SubElement(item, f"{{{SPARKLE_NS}}}version").text = full_version
        ET.SubElement(item, f"{{{SPARKLE_NS}}}shortVersionString").text = version
        ET.SubElement(item, f"{{{SPARKLE_NS}}}minimumSystemVersion").text = min_system_version
        if release_notes_url:
            ET.SubElement(item, f"{{{SPARKLE_NS}}}releaseNotesLink").text = release_notes_url
        if emit_hardware_requirements and art.arch == "arm64":
            ET.SubElement(item, f"{{{SPARKLE_NS}}}hardwareRequirements").text = "arm64"
        ET.SubElement(
            item,
            "enclosure",
            {
                "url": art.url,
                "length": str(art.length),
                "type": "application/octet-stream",
                f"{{{SPARKLE_NS}}}edSignature": art.signature,
                f"{{{SPARKLE_NS}}}os": "macos",
            },
        )

    ET.indent(rss, space="  ")
    return '<?xml version="1.0" encoding="utf-8"?>\n' + ET.tostring(rss, encoding="unicode") + "\n"


def format_metadata_properties(version: str, revision: int) -> str:
    return f"app.version = {version}\napp.revision = {revision}\n"


def format_desktop_json(version: str, revision: int) -> str:
    return json.dumps({"version": version, "revision": str(revision)}, indent=2) + "\n"


def write_checksum_file(paths: list[Path], out_path: Path) -> None:
    dedup: dict[str, Path] = {}
    for p in paths:
        if not p.is_file():
            raise FileNotFoundError(f"Checksum input file not found: {p}")
        dedup[p.name] = p
    lines = [f"{sha256_file(dedup[name])}  {name}\n" for name in sorted(dedup.keys())]
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text("".join(lines), encoding="utf-8")


def verify_appcast_file(
    *,
    appcast_path: Path,
    public_key: bytes,
    artifacts_dir: Path,
    expected_version: str | None = None,
    expected_full_version: str | None = None,
    allow_http: bool = False,
    allow_x86_64_only: bool = False,
) -> list[str]:
    """Verify an appcast XML/RSS file against public key and archive files on disk."""
    if not appcast_path.is_file():
        raise FileNotFoundError(f"Appcast file not found: {appcast_path}")
    if not artifacts_dir.is_dir():
        raise NotADirectoryError(f"Artifacts directory not found: {artifacts_dir}")

    tree = ET.parse(appcast_path)
    root = tree.getroot()
    if root.tag != "rss":
        raise ValueError(f"Expected <rss> root element in {appcast_path}, got <{root.tag}>.")
    channel = root.find("channel")
    if channel is None:
        raise ValueError(f"Missing <channel> element in {appcast_path}.")

    items = channel.findall("item")
    if not items:
        raise ValueError(f"No <item> entries found in {appcast_path}.")

    allowed_schemes = ("https", "http") if allow_http else ("https",)
    verified_files: list[str] = []
    seen_arches: list[str] = []

    for idx, item in enumerate(items):
        ver_el = item.find(f"{{{SPARKLE_NS}}}version")
        short_el = item.find(f"{{{SPARKLE_NS}}}shortVersionString")
        min_os_el = item.find(f"{{{SPARKLE_NS}}}minimumSystemVersion")
        hw_el = item.find(f"{{{SPARKLE_NS}}}hardwareRequirements")
        enc = item.find("enclosure")

        if ver_el is None or not (ver_el.text or "").strip():
            raise ValueError(f"Item #{idx + 1} in {appcast_path} missing sparkle:version.")
        if short_el is None or not (short_el.text or "").strip():
            raise ValueError(f"Item #{idx + 1} in {appcast_path} missing sparkle:shortVersionString.")
        if min_os_el is None or not MIN_OS_RE.match((min_os_el.text or "").strip()):
            raise ValueError(f"Item #{idx + 1} in {appcast_path} has invalid sparkle:minimumSystemVersion.")
        if enc is None:
            raise ValueError(f"Item #{idx + 1} in {appcast_path} missing <enclosure>.")

        item_full_ver = ver_el.text.strip()
        item_short_ver = short_el.text.strip()
        if expected_full_version and item_full_ver != expected_full_version:
            raise ValueError(
                f"Item #{idx + 1} sparkle:version '{item_full_ver}' != expected '{expected_full_version}'."
            )
        if expected_version and item_short_ver != expected_version:
            raise ValueError(
                f"Item #{idx + 1} sparkle:shortVersionString '{item_short_ver}' != expected '{expected_version}'."
            )

        url = (enc.attrib.get("url") or "").strip()
        parsed_url = urllib.parse.urlparse(url)
        if parsed_url.scheme.lower() not in allowed_schemes or not parsed_url.netloc:
            raise ValueError(f"Item #{idx + 1} enclosure URL '{url}' has disallowed scheme or empty host.")

        os_attr = (enc.attrib.get(f"{{{SPARKLE_NS}}}os") or "").strip()
        if os_attr != "macos":
            raise ValueError(f"Item #{idx + 1} enclosure sparkle:os must be 'macos' (got '{os_attr}').")

        sig = (enc.attrib.get(f"{{{SPARKLE_NS}}}edSignature") or "").strip()
        if not sig:
            raise ValueError(f"Item #{idx + 1} enclosure missing sparkle:edSignature.")

        length_raw = (enc.attrib.get("length") or "").strip()
        if not length_raw.isdigit():
            raise ValueError(f"Item #{idx + 1} enclosure has invalid length '{length_raw}'.")
        declared_length = int(length_raw)

        filename = Path(urllib.parse.unquote(parsed_url.path)).name
        artifact_path = artifacts_dir / filename
        if not artifact_path.is_file():
            raise FileNotFoundError(
                f"Enclosure artifact '{filename}' referenced by {appcast_path} not found in {artifacts_dir}."
            )

        actual_length = artifact_path.stat().st_size
        if actual_length != declared_length:
            raise ValueError(
                f"Length mismatch for '{filename}': appcast declares {declared_length}, disk has {actual_length}."
            )

        if not verify_file_ed25519(artifact_path, public_key, sig):
            raise ValueError(f"Ed25519 signature verification failed for '{filename}'.")

        arch = detect_archive_arch(artifact_path)
        seen_arches.append(arch)
        hw_text = (hw_el.text or "").strip().lower() if hw_el is not None else ""
        if len(items) > 1:
            if arch == "arm64" and "arm64" not in hw_text:
                raise ValueError(
                    f"Multi-item feed arm64 entry '{filename}' must declare <sparkle:hardwareRequirements>arm64</sparkle:hardwareRequirements>."
                )
            if arch == "x86_64" and "arm64" in hw_text:
                raise ValueError(
                    f"Multi-item feed x86_64 entry '{filename}' must not require arm64 hardware."
                )
        elif arch == "universal" and "arm64" in hw_text:
            raise ValueError(f"Universal archive '{filename}' must not declare arm64 hardwareRequirements.")

        verified_files.append(filename)

    if len(seen_arches) == 1 and seen_arches[0] == "x86_64":
        if _is_shared_macos_feed_name(appcast_path) and not allow_x86_64_only:
            raise ValueError(
                f"Shared feed '{appcast_path.name}' contains only an x86_64 archive; "
                "Sparkle 2 on Apple Silicon would install it. Use a universal or split (arm64 + x86_64) build, "
                "or write to an architecture-scoped feed (e.g. appcast-macos-x86_64.xml)."
            )

    if len(seen_arches) > 1:
        if "universal" in seen_arches:
            raise ValueError("Appcast mixes universal and per-architecture items.")
        if len(set(seen_arches)) != len(seen_arches):
            raise ValueError(f"Appcast contains duplicate architectures: {seen_arches}.")
        if "arm64" in seen_arches and "x86_64" in seen_arches:
            if seen_arches.index("arm64") > seen_arches.index("x86_64"):
                raise ValueError(
                    "In a split-architecture Sparkle 2 appcast, arm64 must precede x86_64 so Apple Silicon picks arm64."
                )

    return verified_files


def verify_checksum_file(checksum_path: Path, artifacts_dir: Path) -> int:
    if not checksum_path.is_file():
        raise FileNotFoundError(f"Checksum file not found: {checksum_path}")
    count = 0
    for line_no, line in enumerate(checksum_path.read_text(encoding="utf-8").splitlines(), start=1):
        stripped = line.strip()
        if not stripped:
            continue
        match = re.match(r"^([0-9a-fA-F]{64})\s+(.+)$", stripped)
        if not match:
            raise ValueError(f"Malformed checksum line {line_no} in {checksum_path}: {line}")
        expected_hash, filename = match.group(1).lower(), match.group(2).strip()
        target = artifacts_dir / filename
        if not target.is_file():
            raise FileNotFoundError(f"Checksum target '{filename}' not found in {artifacts_dir}.")
        actual_hash = sha256_file(target)
        if actual_hash != expected_hash:
            raise ValueError(
                f"SHA-256 mismatch for '{filename}': expected {expected_hash}, got {actual_hash}."
            )
        count += 1
    if count == 0:
        raise ValueError(f"Checksum file is empty: {checksum_path}")
    return count


def cmd_keygen(args: argparse.Namespace) -> int:
    seed = os.urandom(32)
    pub = derive_public_key_bytes(seed)
    priv_b64 = base64.b64encode(seed).decode("ascii")
    pub_b64 = base64.b64encode(pub).decode("ascii")

    priv_out = Path(args.private_out)
    pub_out = Path(args.public_out)
    priv_out.parent.mkdir(parents=True, exist_ok=True)
    pub_out.parent.mkdir(parents=True, exist_ok=True)

    priv_out.write_text(priv_b64 + "\n", encoding="utf-8")
    try:
        os.chmod(priv_out, 0o600)
    except OSError:
        pass
    pub_out.write_text(pub_b64 + "\n", encoding="utf-8")

    print(f"Generated Sparkle 2 Ed25519 private seed: {priv_out}")
    print(f"Generated Sparkle 2 SUPublicEDKey:       {pub_out} ({pub_b64})")
    return 0


def cmd_pubkey(args: argparse.Namespace) -> int:
    key = parse_signing_key(args.private_key)
    pub_b64 = base64.b64encode(key.public_key).decode("ascii")
    print(pub_b64)
    return 0


def cmd_sign(args: argparse.Namespace) -> int:
    key = parse_signing_key(args.private_key)
    archive = Path(args.archive)
    sig = sign_file_ed25519(archive, key)
    if not verify_file_ed25519(archive, key.public_key, sig):
        raise RuntimeError(f"Self-verification failed after signing {archive.name}.")
    length = archive.stat().st_size
    if args.print_only_signature:
        print(sig)
    else:
        print(f'sparkle:edSignature="{sig}" length="{length}"')
    return 0


def cmd_generate(args: argparse.Namespace) -> int:
    version = validate_version(args.version)
    if args.cargo_toml:
        ws_ver = read_workspace_version(Path(args.cargo_toml))
        if ws_ver != version:
            raise ValueError(
                f"--version '{version}' does not match {args.cargo_toml} workspace version '{ws_ver}'."
            )

    full_version, revision = resolve_full_version(version, args.revision, args.full_version)
    if not MIN_OS_RE.match(args.min_system_version.strip()):
        raise ValueError(f"Invalid --min-system-version '{args.min_system_version}'.")
    base_url = validate_base_url(args.base_url, allow_http=args.allow_http)

    signing_key = parse_signing_key(args.private_key)
    out_path = Path(args.output)

    artifacts: list[ArchiveArtifact] = []
    seen_arches: set[str] = set()
    for raw_path in args.archive:
        path = Path(raw_path)
        if not path.is_file():
            raise FileNotFoundError(f"Archive file not found: {path}")
        arch = detect_archive_arch(path)
        if arch in seen_arches:
            raise ValueError(f"Duplicate macOS archive architecture '{arch}' ({path.name}).")
        seen_arches.add(arch)

        sig = sign_file_ed25519(path, signing_key)
        if not verify_file_ed25519(path, signing_key.public_key, sig):
            raise RuntimeError(f"Self-verification failed after signing {path.name}.")

        url = f"{base_url}/{urllib.parse.quote(path.name)}"
        artifacts.append(
            ArchiveArtifact(
                path=path,
                arch=arch,
                url=url,
                signature=sig,
                length=path.stat().st_size,
                sha256=sha256_file(path),
            )
        )

    if "universal" in seen_arches and len(seen_arches) > 1:
        raise ValueError(
            "Cannot mix a 'universal' archive with per-architecture ('arm64'/'x86_64') archives in one feed."
        )

    if seen_arches == {"x86_64"} and _is_shared_macos_feed_name(out_path) and not args.allow_x86_64_only:
        raise ValueError(
            f"Refusing to write an x86_64-only archive to shared feed '{out_path.name}': "
            "Sparkle 2 on Apple Silicon would install the Intel-only package. "
            "Use a universal or split (arm64 + x86_64) build, write to an architecture-scoped filename "
            "(e.g. appcast-macos-x86_64.xml), or pass --allow-x86-64-only explicitly."
        )

    release_notes_url = (
        args.release_notes_url
        or f"https://github.com/CrossPaste/crosspaste-desktop/releases/tag/{full_version}"
    )

    xml_text = build_appcast_xml(
        artifacts=artifacts,
        version=version,
        full_version=full_version,
        min_system_version=args.min_system_version.strip(),
        release_notes_url=release_notes_url,
    )
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(xml_text, encoding="utf-8")
    print(f"Wrote Sparkle 2 appcast: {out_path} ({len(artifacts)} item(s))")

    # Optional legacy Conveyor per-arch RSS migration feeds (`appcast-aarch64.rss`, `appcast-amd64.rss`).
    if args.legacy_rss_dir:
        legacy_dir = Path(args.legacy_rss_dir)
        legacy_dir.mkdir(parents=True, exist_ok=True)
        legacy_key = (
            parse_signing_key(args.legacy_private_key) if args.legacy_private_key else signing_key
        )
        by_arch = {a.arch: a for a in artifacts}

        legacy_targets = [
            ("appcast-aarch64.rss", by_arch.get("arm64") or by_arch.get("universal")),
            ("appcast-amd64.rss", by_arch.get("x86_64") or by_arch.get("universal")),
        ]
        for filename, art in legacy_targets:
            if art is None:
                continue
            legacy_sig = (
                art.signature
                if legacy_key == signing_key
                else sign_file_ed25519(art.path, legacy_key)
            )
            if not verify_file_ed25519(art.path, legacy_key.public_key, legacy_sig):
                raise RuntimeError(f"Self-verification failed for legacy feed {filename}.")
            legacy_art = ArchiveArtifact(
                path=art.path,
                arch=art.arch,
                url=art.url,
                signature=legacy_sig,
                length=art.length,
                sha256=art.sha256,
            )
            legacy_xml = build_appcast_xml(
                artifacts=[legacy_art],
                version=version,
                full_version=full_version,
                min_system_version=args.min_system_version.strip(),
                release_notes_url=release_notes_url,
                emit_hardware_requirements=False,
            )
            target_file = legacy_dir / filename
            target_file.write_text(legacy_xml, encoding="utf-8")
            print(f"Wrote legacy Conveyor migration feed: {target_file}")

    if args.metadata_out:
        meta_path = Path(args.metadata_out)
        meta_path.parent.mkdir(parents=True, exist_ok=True)
        meta_path.write_text(format_metadata_properties(version, revision), encoding="utf-8")
        print(f"Wrote metadata.properties: {meta_path}")

    if args.desktop_json_out:
        dj_path = Path(args.desktop_json_out)
        dj_path.parent.mkdir(parents=True, exist_ok=True)
        dj_path.write_text(format_desktop_json(version, revision), encoding="utf-8")
        print(f"Wrote desktop.json: {dj_path}")

    if args.checksum_out:
        checksum_inputs = [a.path for a in artifacts] + [Path(p) for p in args.checksum_extra]
        write_checksum_file(checksum_inputs, Path(args.checksum_out))
        print(f"Wrote checksum.txt: {args.checksum_out} ({len(checksum_inputs)} file(s))")

    return 0


def cmd_verify(args: argparse.Namespace) -> int:
    pub = parse_public_key_bytes(args.public_key)
    artifacts_dir = Path(args.artifacts_dir)
    verified = verify_appcast_file(
        appcast_path=Path(args.appcast),
        public_key=pub,
        artifacts_dir=artifacts_dir,
        expected_version=args.version,
        expected_full_version=args.full_version,
        allow_http=args.allow_http,
        allow_x86_64_only=args.allow_x86_64_only,
    )
    print(f"Verified {args.appcast}: OK ({', '.join(verified)})")

    if args.legacy_rss_dir:
        legacy_dir = Path(args.legacy_rss_dir)
        legacy_pub = (
            parse_public_key_bytes(args.legacy_public_key) if args.legacy_public_key else pub
        )
        found_legacy = 0
        for name in ("appcast-aarch64.rss", "appcast-amd64.rss"):
            feed_path = legacy_dir / name
            if feed_path.is_file():
                files = verify_appcast_file(
                    appcast_path=feed_path,
                    public_key=legacy_pub,
                    artifacts_dir=artifacts_dir,
                    expected_version=args.version,
                    expected_full_version=args.full_version,
                    allow_http=args.allow_http,
                    allow_x86_64_only=True,
                )
                print(f"Verified legacy feed {feed_path}: OK ({', '.join(files)})")
                found_legacy += 1
        if found_legacy == 0:
            raise FileNotFoundError(
                f"No legacy appcast-{{aarch64,amd64}}.rss files found in {legacy_dir}."
            )

    if args.metadata:
        meta_text = Path(args.metadata).read_text(encoding="utf-8")
        vals: dict[str, str] = {}
        for line in meta_text.splitlines():
            if "=" in line and not line.strip().startswith("#"):
                k, v = line.split("=", 1)
                vals[k.strip()] = v.strip()
        if "app.version" not in vals or "app.revision" not in vals:
            raise ValueError(f"{args.metadata} missing app.version or app.revision.")
        if args.version and vals["app.version"] != args.version:
            raise ValueError(
                f"{args.metadata} app.version '{vals['app.version']}' != expected '{args.version}'."
            )
        if args.full_version and f"{vals['app.version']}.{vals['app.revision']}" != args.full_version:
            raise ValueError(
                f"{args.metadata} full version '{vals['app.version']}.{vals['app.revision']}' "
                f"!= expected '{args.full_version}'."
            )
        print(f"Verified metadata.properties: OK ({vals['app.version']}.{vals['app.revision']})")

    if args.desktop_json:
        dj = json.loads(Path(args.desktop_json).read_text(encoding="utf-8"))
        if "version" not in dj or "revision" not in dj:
            raise ValueError(f"{args.desktop_json} missing version or revision.")
        if args.version and dj["version"] != args.version:
            raise ValueError(
                f"{args.desktop_json} version '{dj['version']}' != expected '{args.version}'."
            )
        if args.full_version and f"{dj['version']}.{dj['revision']}" != args.full_version:
            raise ValueError(
                f"{args.desktop_json} full version '{dj['version']}.{dj['revision']}' "
                f"!= expected '{args.full_version}'."
            )
        print(f"Verified desktop.json: OK ({dj['version']}.{dj['revision']})")

    if args.checksum:
        count = verify_checksum_file(Path(args.checksum), artifacts_dir)
        print(f"Verified checksum.txt: OK ({count} file(s))")

    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Generate, sign, and verify Sparkle 2 macOS appcast feeds and release metadata."
    )
    sub = parser.add_subparsers(dest="command", required=True)

    p_keygen = sub.add_parser("keygen", help="Generate a Sparkle 2 Ed25519 keypair.")
    p_keygen.add_argument("--private-out", required=True, help="Output file for Base64 32-byte private seed.")
    p_keygen.add_argument("--public-out", required=True, help="Output file for Base64 SUPublicEDKey.")
    p_keygen.set_defaults(func=cmd_keygen)

    p_pub = sub.add_parser("pubkey", help="Derive Base64 SUPublicEDKey from a private key (32/64/96-byte or PEM).")
    p_pub.add_argument("--private-key", required=True, help="Private key file, inline Base64/PEM, or '-' for stdin.")
    p_pub.set_defaults(func=cmd_pubkey)

    p_sign = sub.add_parser("sign", help="Compute Sparkle 2 sparkle:edSignature and length for an archive.")
    p_sign.add_argument("--archive", required=True, help="Path to .zip or .dmg update archive.")
    p_sign.add_argument("--private-key", required=True, help="Private key file, inline Base64/PEM, or '-' for stdin.")
    p_sign.add_argument("-p", "--print-only-signature", action="store_true", help="Print only the Base64 signature.")
    p_sign.set_defaults(func=cmd_sign)

    p_gen = sub.add_parser("generate", help="Sign archives and emit Sparkle 2 appcast + release metadata.")
    p_gen.add_argument("--version", required=True, help="SemVer version (e.g. 3.0.0).")
    p_gen.add_argument("--revision", help="Canonical decimal revision 0..65535 without leading zeros.")
    p_gen.add_argument("--full-version", help="Explicit 4-part CFBundleVersion (e.g. 3.0.0.1).")
    p_gen.add_argument("--cargo-toml", help="Optional Cargo.toml path to enforce workspace version alignment.")
    p_gen.add_argument("--base-url", required=True, help="Public HTTPS base URL hosting the release archives.")
    p_gen.add_argument("--allow-http", action="store_true", help="Allow http:// URLs (for local testing only).")
    p_gen.add_argument(
        "--allow-x86-64-only",
        action="store_true",
        help="Explicitly allow writing an x86_64-only archive into shared appcast-macos.xml.",
    )
    p_gen.add_argument("--min-system-version", default="14.0", help="Sparkle minimumSystemVersion (default: 14.0).")
    p_gen.add_argument("--release-notes-url", help="Override sparkle:releaseNotesLink URL.")
    p_gen.add_argument("--archive", action="append", required=True, help="Archive file (.zip/.dmg); repeatable.")
    p_gen.add_argument("--private-key", required=True, help="Ed25519 private key file, inline string, or '-' for stdin.")
    p_gen.add_argument("--output", required=True, help="Output path for appcast XML.")
    p_gen.add_argument("--legacy-rss-dir", help="Optional directory to also emit legacy Conveyor appcast-{aarch64,amd64}.rss.")
    p_gen.add_argument("--legacy-private-key", help="Optional separate Ed25519 key (32/64/96-byte) for legacy Conveyor RSS migration feeds.")
    p_gen.add_argument("--metadata-out", help="Optional output path for metadata.properties.")
    p_gen.add_argument("--desktop-json-out", help="Optional output path for desktop.json.")
    p_gen.add_argument("--checksum-out", help="Optional output path for SHA-256 checksum.txt.")
    p_gen.add_argument("--checksum-extra", action="append", default=[], help="Extra files to include in checksum.txt (e.g. .dmg).")
    p_gen.set_defaults(func=cmd_generate)

    p_ver = sub.add_parser("verify", help="Verify appcast XML, Ed25519 signatures, metadata, and checksums.")
    p_ver.add_argument("--appcast", required=True, help="Path to appcast XML.")
    p_ver.add_argument("--public-key", required=True, help="Base64 SUPublicEDKey string or file path.")
    p_ver.add_argument("--artifacts-dir", required=True, help="Directory containing the referenced archive files.")
    p_ver.add_argument("--version", help="Expected sparkle:shortVersionString.")
    p_ver.add_argument("--full-version", help="Expected sparkle:version.")
    p_ver.add_argument("--allow-http", action="store_true", help="Allow http:// enclosure URLs (local testing only).")
    p_ver.add_argument(
        "--allow-x86-64-only",
        action="store_true",
        help="Allow verifying an x86_64-only archive inside shared appcast-macos.xml.",
    )
    p_ver.add_argument("--legacy-rss-dir", help="Optional directory containing legacy appcast-{aarch64,amd64}.rss to verify.")
    p_ver.add_argument("--legacy-public-key", help="Optional separate public key for legacy RSS feeds.")
    p_ver.add_argument("--metadata", help="Optional metadata.properties to verify.")
    p_ver.add_argument("--desktop-json", help="Optional desktop.json to verify.")
    p_ver.add_argument("--checksum", help="Optional checksum.txt to verify.")
    p_ver.set_defaults(func=cmd_verify)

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
