#!/usr/bin/env python3
"""Measure release binary/package sizes, section/crate breakdown, CLI startup latency,
and run anti-regression size budgets & Cargo dependency bloat gates.

Dependency-free Python 3 script for comparing CrossPaste release artifacts before and after
size or performance changes across macOS, Linux, and Windows builds.
"""

from __future__ import annotations

import argparse
import gzip
import json
import os
import re
import shutil
import statistics
import subprocess
import sys
import tempfile
import time
from collections import defaultdict
from pathlib import Path
from typing import Any

ARCHIVE_SUFFIXES = (
    ".dmg",
    ".zip",
    ".deb",
    ".rpm",
    ".appimage",
    ".tar.gz",
    ".tgz",
    ".tar.xz",
    ".tar.zst",
    ".msix",
    ".msixbundle",
    ".msi",
    ".cab",
    ".pkg",
)

STATIC_ARCHIVE_SUFFIXES = (".a", ".lib", ".rlib")

DEFAULT_MIN_DELTA_BYTES = 64 * 1024
DEFAULT_WARN_PCT = 3.0
DEFAULT_FAIL_PCT = 5.0
DEFAULT_WARN_BYTES = 512 * 1024
DEFAULT_FAIL_BYTES = 1024 * 1024


def format_mb(num_bytes: int) -> str:
    return f"{num_bytes / (1024 * 1024):.2f} MB"


def format_mib(num_bytes: int) -> str:
    return f"{num_bytes / (1024 * 1024):.2f} MiB"


def format_kb(num_bytes: int) -> str:
    return f"{num_bytes / 1024:.1f} KB"


def format_signed_mib(delta_bytes: int) -> str:
    sign = "+" if delta_bytes > 0 else ""
    return f"{sign}{delta_bytes / (1024 * 1024):.2f} MiB"


def is_archive_artifact(path: Path) -> bool:
    name = path.name.lower()
    if any(name.endswith(suffix) for suffix in ARCHIVE_SUFFIXES):
        return True
    if name.endswith("-setup.exe"):
        return True
    return False


def is_native_inspectable_binary(path: Path) -> bool:
    if is_archive_artifact(path):
        return False
    name = path.name.lower()
    if any(name.endswith(suffix) for suffix in STATIC_ARCHIVE_SUFFIXES):
        return False
    return True


def normalize_artifact_key(path_or_name: str | Path) -> str:
    """Map versioned release package names and binaries to stable budget/baseline keys."""
    name = Path(path_or_name).name
    lower = name.lower()

    # macOS installers / archives: CrossPaste-3.0.1-macos-{arm64|x86_64|universal}.{dmg|zip}
    mac_match = re.match(
        r"^crosspaste-[^-]+-macos-(arm64|x86_64|universal)\.(dmg|zip)$",
        lower,
    )
    if mac_match:
        return f"macos-{mac_match.group(1)}-{mac_match.group(2)}"

    # Linux DEB: crosspaste_3.0.1-1_{amd64|arm64}.deb
    deb_match = re.match(r"^crosspaste_[^_]+_(amd64|arm64)\.deb$", lower)
    if deb_match:
        arch = "x86_64" if deb_match.group(1) == "amd64" else "arm64"
        return f"linux-{arch}-deb"

    # Linux RPM: crosspaste-3.0.1-1.{x86_64|aarch64}.rpm
    rpm_match = re.match(r"^crosspaste-.+\.(x86_64|aarch64)\.rpm$", lower)
    if rpm_match:
        arch = "arm64" if rpm_match.group(1) == "aarch64" else "x86_64"
        return f"linux-{arch}-rpm"

    # Linux AppImage: crosspaste-3.0.1-linux-{x86_64|arm64}.AppImage
    appimage_match = re.match(
        r"^crosspaste-.+-linux-(x86_64|arm64|aarch64|amd64)\.appimage$",
        lower,
    )
    if appimage_match:
        raw_arch = appimage_match.group(1)
        arch = "arm64" if raw_arch in ("arm64", "aarch64") else "x86_64"
        return f"linux-{arch}-appimage"

    # Linux portable tarball: crosspaste-3.0.1-linux-{x86_64|arm64}.tar.gz
    tar_match = re.match(
        r"^crosspaste-.+-linux-(x86_64|arm64|aarch64|amd64)\.tar\.gz$",
        lower,
    )
    if tar_match:
        raw_arch = tar_match.group(1)
        arch = "arm64" if raw_arch in ("arm64", "aarch64") else "x86_64"
        return f"linux-{arch}-tar.gz"

    # Windows Inno Setup installer: CrossPaste-3.0.1-windows-{x64|arm64}-setup.exe
    win_setup = re.match(r"^crosspaste-.+-windows-(x64|arm64)-setup\.exe$", lower)
    if win_setup:
        return f"windows-{win_setup.group(1)}-setup"

    # Windows portable ZIP: crosspaste-3.0.1-1-windows-{amd64|arm64}.zip
    win_zip = re.match(r"^crosspaste-.+-windows-(amd64|x64|arm64)\.zip$", lower)
    if win_zip:
        arch = "x64" if win_zip.group(1) in ("amd64", "x64") else "arm64"
        return f"windows-{arch}-zip"

    # Windows Store MSIX / bundle
    win_msix = re.match(r"^crosspaste-.+-store\.(x64|arm64)\.msix$", lower)
    if win_msix:
        return f"windows-{win_msix.group(1)}-msix"
    if re.match(r"^crosspaste-.+-store\.msixbundle$", lower):
        return "windows-store-msixbundle"

    if lower == "crosspaste-thin":
        return "crosspaste"

    return name


def gzip_size(path: Path) -> int:
    with path.open("rb") as fh:
        return len(gzip.compress(fh.read(), compresslevel=6))


def stripped_sizes(path: Path) -> tuple[int | None, int | None]:
    strip_bin = shutil.which("strip")
    if not strip_bin or not is_native_inspectable_binary(path):
        return None, None
    with tempfile.NamedTemporaryFile(prefix="cp-strip-", delete=False) as tmp:
        tmp_path = Path(tmp.name)
    try:
        shutil.copy2(path, tmp_path)
        if sys.platform == "darwin":
            flags = ["-x"] if path.suffix == ".dylib" else []
        else:
            flags = ["--strip-unneeded"] if path.suffix == ".so" else ["--strip-all"]
        proc = subprocess.run(
            [strip_bin, *flags, str(tmp_path)],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=False,
        )
        if proc.returncode != 0:
            return None, None
        return tmp_path.stat().st_size, gzip_size(tmp_path)
    finally:
        tmp_path.unlink(missing_ok=True)


def parse_macho_sections(path: Path) -> dict[str, int]:
    size_bin = shutil.which("size")
    if sys.platform != "darwin" or not size_bin or not is_native_inspectable_binary(path):
        return {}
    proc = subprocess.run(
        [size_bin, "-m", str(path)],
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        return {}
    sections: dict[str, int] = {}
    current_segment = ""
    for line in proc.stdout.splitlines():
        seg_match = re.match(r"^Segment\s+(\S+):\s+(\d+)", line)
        if seg_match:
            current_segment = seg_match.group(1)
            sections[f"segment:{current_segment}"] = int(seg_match.group(2))
            continue
        sec_match = re.match(r"^\s+Section\s+(\S+):\s+(\d+)", line)
        if sec_match and current_segment:
            sections[f"{current_segment},{sec_match.group(1)}"] = int(sec_match.group(2))
    return sections


def parse_elf_sections(path: Path) -> dict[str, int]:
    size_bin = shutil.which("size")
    if not sys.platform.startswith("linux") or not size_bin or not is_native_inspectable_binary(path):
        return {}
    proc = subprocess.run(
        [size_bin, "-A", str(path)],
        capture_output=True,
        text=True,
        check=False,
    )
    if proc.returncode != 0:
        return {}
    sections: dict[str, int] = {}
    for line in proc.stdout.splitlines():
        parts = line.split()
        if len(parts) >= 2 and parts[0].startswith(".") and parts[1].isdigit():
            sections[parts[0]] = int(parts[1])
    return sections


def classify_symbol(name: str) -> str:
    lower = name.lower()
    if "uniffi" in lower:
        return "uniffi"
    if "sqlite3" in lower:
        return "libsqlite3"
    if any(
        prefix in name
        for prefix in (
            "aws_lc",
            "_CRYPTO_",
            "_EVP_",
            "_EC_",
            "_BN_",
            "_SHA",
            "_AES_",
            "_RSA_",
            "_X509_",
            "_fiat_",
        )
    ):
        return "aws-lc-sys"
    if "webp" in lower or name.startswith(("_VP8", "VP8")):
        return "libwebp"
    for crate in (
        "crosspaste_ui_core",
        "crosspaste_ffi",
        "crosspaste_app",
        "crosspaste_cli_protocol",
        "crosspaste_cli",
        "crosspaste_core",
        "crosspaste_storage",
        "crosspaste_mcp",
        "crosspaste_plugin",
        "crosspaste_crypto",
        "crosspaste_platform",
    ):
        if crate in name:
            return crate
    if "icu_" in name:
        return "icu4x"
    if "fluent" in name:
        return "fluent"
    if "brotli" in lower:
        return "brotli"
    if "zopfli" in lower:
        return "zopfli"
    if any(tok in name for tok in ("html5ever", "markup5ever", "web_atoms")):
        return "html5ever"
    if any(tok in name for tok in ("scraper", "selectors", "cssparser")):
        return "scraper"
    for crate in (
        "mdns_sd",
        "rustls",
        "reqwest",
        "hyper",
        "tokio",
        "axum",
        "clap",
        "serde",
        "encoding_rs",
        "zlib",
        "flate2",
    ):
        if crate in name:
            return crate
    return "other/std/anon"


def collect_nm_output(path: Path) -> str:
    nm_bin = shutil.which("nm")
    if not nm_bin or not is_native_inspectable_binary(path):
        return ""
    cmd = (
        [nm_bin, "-n", "-U", str(path)]
        if sys.platform == "darwin"
        else [nm_bin, "-n", "-S", "--defined-only", str(path)]
    )
    proc = subprocess.run(cmd, capture_output=True, text=True, errors="ignore", check=False)
    return proc.stdout if proc.returncode == 0 else ""


def estimate_crate_sizes(
    path: Path,
    top_n: int = 12,
    nm_stdout: str | None = None,
) -> dict[str, list[tuple[str, int]]]:
    raw = nm_stdout if nm_stdout is not None else collect_nm_output(path)
    if not raw:
        return {}

    text_totals: dict[str, int] = defaultdict(int)
    data_totals: dict[str, int] = defaultdict(int)

    if sys.platform == "darwin":
        syms: list[tuple[int, str, str]] = []
        for line in raw.splitlines():
            parts = line.split(None, 2)
            if len(parts) < 3:
                continue
            try:
                addr = int(parts[0], 16)
            except ValueError:
                continue
            syms.append((addr, parts[1], parts[2]))
        syms.sort(key=lambda item: item[0])
        for idx in range(len(syms) - 1):
            addr, stype, name = syms[idx]
            size = syms[idx + 1][0] - addr
            if size <= 0 or size > 20_000_000:
                continue
            cat = classify_symbol(name)
            if stype in ("T", "t"):
                text_totals[cat] += size
            else:
                data_totals[cat] += size
    else:
        for line in raw.splitlines():
            parts = line.split(None, 3)
            if len(parts) < 4:
                continue
            try:
                size = int(parts[1], 16)
            except ValueError:
                continue
            stype, name = parts[2], parts[3]
            cat = classify_symbol(name)
            if stype in ("T", "t"):
                text_totals[cat] += size
            else:
                data_totals[cat] += size

    return {
        "text": sorted(text_totals.items(), key=lambda kv: -kv[1])[:top_n],
        "data": sorted(data_totals.items(), key=lambda kv: -kv[1])[:top_n],
    }


def _compile_mangled_rust_path_regex(pattern: str) -> re.Pattern[str] | None:
    """Compile a regex matching a `::`-delimited Rust path in both legacy (`_ZN`) and v0 (`_R`) mangled symbols."""
    if "::" not in pattern:
        return None
    segments = [seg for seg in pattern.split("::") if seg]
    if not segments:
        return None
    # In legacy Itanium/Rust mangling (`__ZN13icu_segmenter4lstm...E`) and Rust v0 mangling
    # (`_RNvNtCs..._13icu_segmenter4lstm...`), each path segment appears length-prefixed as
    # `<len><ident>` (optionally separated by a Rust v0 disambiguator `s<base62>_`).
    encoded_parts = [f"{len(seg)}{re.escape(seg)}" for seg in segments]
    joined = r"(?:s[0-9A-Za-z]+_)?".join(encoded_parts)
    if pattern.endswith("::"):
        joined += r"(?:s[0-9A-Za-z]+_)?\d+[A-Za-z_]"
    return re.compile(rf"(?<!\d){joined}")


def symbol_matches_pattern(sym_name: str, pattern: str) -> bool:
    """Match `pattern` against raw, demangled, or Itanium/Rust-v0 mangled symbol names."""
    if not pattern:
        return False
    if pattern.lower() in sym_name.lower():
        return True
    mangled_re = _compile_mangled_rust_path_regex(pattern)
    if mangled_re is not None and mangled_re.search(sym_name) is not None:
        return True
    return False


def scan_symbol_violations(
    nm_stdout: str,
    forbidden_crates: list[str],
    forbidden_patterns: list[str],
) -> list[str]:
    if not nm_stdout or (not forbidden_crates and not forbidden_patterns):
        return []
    found_crates: set[str] = set()
    found_patterns: set[str] = set()
    crate_set = set(forbidden_crates)
    compiled_patterns = [
        (p, p.lower(), _compile_mangled_rust_path_regex(p))
        for p in forbidden_patterns
    ]

    for line in nm_stdout.splitlines():
        parts = line.split()
        if not parts:
            continue
        sym_name = parts[-1]
        if crate_set:
            cat = classify_symbol(sym_name)
            if cat in crate_set:
                found_crates.add(cat)
        if compiled_patterns:
            sym_lower = sym_name.lower()
            for orig, pat_lower, mangled_re in compiled_patterns:
                if pat_lower in sym_lower or (
                    mangled_re is not None and mangled_re.search(sym_name) is not None
                ):
                    found_patterns.add(orig)

    violations: list[str] = []
    for crate in sorted(found_crates):
        violations.append(f"forbidden crate symbols present: {crate}")
    for pat in sorted(found_patterns):
        violations.append(f"forbidden symbol pattern matched: {pat}")
    return violations


def benchmark_cli(path: Path, iterations: int) -> dict[str, dict[str, float]]:
    resolved = Path(os.path.abspath(path))
    results: dict[str, dict[str, float]] = {}
    for label, args in (("--help", ["--help"]), ("version", ["version"])):
        samples: list[float] = []
        for _ in range(iterations):
            t0 = time.perf_counter()
            proc = subprocess.run(
                [str(resolved), *args],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
                check=False,
            )
            elapsed_ms = (time.perf_counter() - t0) * 1000.0
            if proc.returncode != 0:
                raise RuntimeError(
                    f"CLI benchmark command failed ({resolved} {' '.join(args)}): "
                    f"exit code {proc.returncode}"
                )
            samples.append(elapsed_ms)
        samples_sorted = sorted(samples)
        results[label] = {
            "min_ms": round(samples_sorted[0], 2),
            "median_ms": round(statistics.median(samples_sorted), 2),
            "max_ms": round(samples_sorted[-1], 2),
        }
    return results


def inspect_binary(path: Path, include_symbols: bool, skip_gzip_archives: bool = True) -> dict[str, Any]:
    raw_bytes = path.stat().st_size
    archive = is_archive_artifact(path)
    stripped_bytes, stripped_gz_bytes = stripped_sizes(path)
    if archive and skip_gzip_archives:
        gz_bytes: int | None = None
    else:
        gz_bytes = stripped_gz_bytes if stripped_gz_bytes is not None else gzip_size(path)
    sections = (
        parse_macho_sections(path)
        if sys.platform == "darwin"
        else parse_elf_sections(path)
    )
    entry: dict[str, Any] = {
        "path": str(path),
        "artifact_key": normalize_artifact_key(path),
        "is_archive": archive,
        "raw_bytes": raw_bytes,
        "stripped_bytes": stripped_bytes,
        "gzip6_bytes": gz_bytes,
        "sections": sections,
    }
    if include_symbols and is_native_inspectable_binary(path):
        nm_out = collect_nm_output(path)
        entry["top_crates"] = estimate_crate_sizes(path, nm_stdout=nm_out)
    return entry


def resolve_metric_value(entry: dict[str, Any], metric: str = "auto") -> tuple[str, int]:
    if metric == "raw" or metric == "raw_bytes":
        return "raw_bytes", int(entry["raw_bytes"])
    if metric == "stripped" or metric == "stripped_bytes":
        if entry.get("stripped_bytes") is not None:
            return "stripped_bytes", int(entry["stripped_bytes"])
        return "raw_bytes", int(entry["raw_bytes"])
    if metric == "gzip6" or metric == "gzip6_bytes":
        if entry.get("gzip6_bytes") is not None:
            return "gzip6_bytes", int(entry["gzip6_bytes"])
        return "raw_bytes", int(entry["raw_bytes"])
    # auto: prefer stripped_bytes for native binaries, raw_bytes for archives/static libs
    if entry.get("stripped_bytes") is not None:
        return "stripped_bytes", int(entry["stripped_bytes"])
    return "raw_bytes", int(entry["raw_bytes"])


def evaluate_baseline_diff(
    current_report: dict[str, Any],
    baseline_report: dict[str, Any],
    *,
    metric: str = "auto",
    max_pct_increase: float = DEFAULT_FAIL_PCT,
    max_bytes_increase: int = DEFAULT_FAIL_BYTES,
    warn_pct_increase: float | None = None,
    warn_bytes_increase: int | None = None,
    min_delta_bytes: int = DEFAULT_MIN_DELTA_BYTES,
    threshold_mode: str = "any",
    require_all_baseline: bool = False,
) -> dict[str, Any]:
    """Compare current binary report against a baseline report and flag regressions.

    Noise below `min_delta_bytes` is never flagged. Above the noise floor:
    - `threshold_mode == "any"`: triggers if `delta_pct > pct` OR `delta_bytes > abs_bytes`.
    - `threshold_mode == "both"`: triggers only if `delta_pct > pct` AND `delta_bytes > abs_bytes`.
    """
    eff_warn_pct = (max_pct_increase * 0.6) if warn_pct_increase is None else warn_pct_increase
    eff_warn_bytes = (
        int(max_bytes_increase * 0.6) if warn_bytes_increase is None else warn_bytes_increase
    )

    def _entry_key(entry: dict[str, Any]) -> str:
        return entry.get("artifact_key") or normalize_artifact_key(entry["path"])

    baseline_by_key = {_entry_key(item): item for item in baseline_report.get("binaries", [])}
    current_by_key = {_entry_key(item): item for item in current_report.get("binaries", [])}

    rows: list[dict[str, Any]] = []
    failures: list[str] = []
    warnings: list[str] = []

    def _exceeds(delta_b: int, delta_p: float, max_b: int, max_p: float) -> bool:
        if delta_b <= min_delta_bytes:
            return False
        hit_pct = delta_p > max_p
        hit_abs = delta_b > max_b
        if threshold_mode == "both":
            return hit_pct and hit_abs
        return hit_pct or hit_abs

    for key, cur_item in current_by_key.items():
        base_item = baseline_by_key.get(key)
        if base_item is None:
            m_name, cur_val = resolve_metric_value(cur_item, metric)
            rows.append(
                {
                    "artifact": key,
                    "metric": m_name,
                    "baseline_bytes": None,
                    "current_bytes": cur_val,
                    "delta_bytes": None,
                    "delta_pct": None,
                    "status": "NEW",
                    "reasons": ["no baseline entry"],
                }
            )
            continue

        # Pick consistent metric across baseline & current.
        if metric == "auto":
            if base_item.get("stripped_bytes") is not None and cur_item.get("stripped_bytes") is not None:
                chosen_metric = "stripped_bytes"
            else:
                chosen_metric = "raw_bytes"
        else:
            chosen_metric = metric

        m_name, base_val = resolve_metric_value(base_item, chosen_metric)
        _, cur_val = resolve_metric_value(cur_item, m_name)
        delta_b = cur_val - base_val
        delta_p = ((delta_b / base_val) * 100.0) if base_val > 0 else (100.0 if delta_b > 0 else 0.0)

        reasons: list[str] = []
        status = "PASS"
        if _exceeds(delta_b, delta_p, max_bytes_increase, max_pct_increase):
            status = "FAIL"
            reasons.append(
                f"grew by {format_signed_mib(delta_b)} ({delta_p:+.2f}%) "
                f"exceeding fail limit (+{max_pct_increase:.1f}% / +{format_mib(max_bytes_increase)})"
            )
            failures.append(f"{key}: {reasons[-1]}")
        elif _exceeds(delta_b, delta_p, eff_warn_bytes, eff_warn_pct):
            status = "WARN"
            reasons.append(
                f"grew by {format_signed_mib(delta_b)} ({delta_p:+.2f}%) "
                f"exceeding warn limit (+{eff_warn_pct:.1f}% / +{format_mib(eff_warn_bytes)})"
            )
            warnings.append(f"{key}: {reasons[-1]}")

        rows.append(
            {
                "artifact": key,
                "metric": m_name,
                "baseline_bytes": base_val,
                "current_bytes": cur_val,
                "delta_bytes": delta_b,
                "delta_pct": round(delta_p, 2),
                "status": status,
                "reasons": reasons,
            }
        )

    for key in sorted(baseline_by_key.keys() - current_by_key.keys()):
        if require_all_baseline:
            msg = f"missing expected baseline artifact: {key}"
            failures.append(msg)
            rows.append(
                {
                    "artifact": key,
                    "metric": metric,
                    "baseline_bytes": baseline_by_key[key].get("raw_bytes"),
                    "current_bytes": None,
                    "delta_bytes": None,
                    "delta_pct": None,
                    "status": "FAIL",
                    "reasons": [msg],
                }
            )

    return {
        "mode": "baseline",
        "passed": len(failures) == 0,
        "failures": failures,
        "warnings": warnings,
        "rows": rows,
    }


def evaluate_budget(
    current_report: dict[str, Any],
    budget_doc: dict[str, Any],
    *,
    profile: str,
    check_symbols: bool = True,
) -> dict[str, Any]:
    """Evaluate current report against per-artifact size ceilings and symbol guards."""
    profiles = budget_doc.get("profiles", {})
    if profile not in profiles:
        available = ", ".join(sorted(profiles.keys()))
        raise ValueError(f"unknown budget profile '{profile}' (available: {available})")

    profile_rules: dict[str, dict[str, Any]] = profiles[profile]
    rows: list[dict[str, Any]] = []
    failures: list[str] = []
    warnings: list[str] = []

    for item in current_report.get("binaries", []):
        key = item.get("artifact_key") or normalize_artifact_key(item["path"])
        rule = profile_rules.get(key)
        if rule is None:
            m_name, cur_val = resolve_metric_value(item, "auto")
            rows.append(
                {
                    "artifact": key,
                    "metric": m_name,
                    "baseline_bytes": None,
                    "current_bytes": cur_val,
                    "delta_bytes": None,
                    "delta_pct": None,
                    "warn_bytes": None,
                    "max_bytes": None,
                    "status": "UNTRACKED",
                    "reasons": [],
                }
            )
            continue

        metric = rule.get("metric", "auto")
        m_name, cur_val = resolve_metric_value(item, metric)
        base_val = rule.get("baseline_bytes")
        warn_bytes = rule.get("warn_bytes")
        max_bytes = rule.get("max_bytes")
        delta_b = (cur_val - base_val) if isinstance(base_val, int) else None
        delta_p = (
            round((delta_b / base_val) * 100.0, 2)
            if delta_b is not None and base_val and base_val > 0
            else None
        )

        reasons: list[str] = []
        status = "PASS"

        if isinstance(max_bytes, int) and cur_val > max_bytes:
            status = "FAIL"
            msg = f"{m_name} {format_mib(cur_val)} exceeds max budget {format_mib(max_bytes)}"
            reasons.append(msg)
            failures.append(f"{key}: {msg}")
        elif isinstance(warn_bytes, int) and cur_val > warn_bytes:
            status = "WARN"
            msg = f"{m_name} {format_mib(cur_val)} exceeds warn threshold {format_mib(warn_bytes)}"
            reasons.append(msg)
            warnings.append(f"{key}: {msg}")

        forbidden_crates = list(rule.get("forbidden_crates") or [])
        forbidden_patterns = list(rule.get("forbidden_symbol_patterns") or [])
        if check_symbols and (forbidden_crates or forbidden_patterns):
            bin_path = Path(item["path"])
            if bin_path.is_file() and is_native_inspectable_binary(bin_path):
                nm_out = collect_nm_output(bin_path)
                sym_violations = scan_symbol_violations(nm_out, forbidden_crates, forbidden_patterns)
                if sym_violations:
                    status = "FAIL"
                    reasons.extend(sym_violations)
                    for violation in sym_violations:
                        failures.append(f"{key}: {violation}")

        rows.append(
            {
                "artifact": key,
                "metric": m_name,
                "baseline_bytes": base_val,
                "current_bytes": cur_val,
                "delta_bytes": delta_b,
                "delta_pct": delta_p,
                "warn_bytes": warn_bytes,
                "max_bytes": max_bytes,
                "status": status,
                "reasons": reasons,
            }
        )

    return {
        "mode": "budget",
        "profile": profile,
        "passed": len(failures) == 0,
        "failures": failures,
        "warnings": warnings,
        "rows": rows,
    }


def _collect_reachable_packages(
    metadata: dict[str, Any],
    root_package_names: list[str],
    *,
    normal_deps_only: bool = True,
) -> tuple[dict[str, set[str]], dict[str, dict[str, Any]]]:
    """Return `(pkg_name -> enabled_features, pkg_name -> package_obj)` reachable from roots."""
    pkgs_by_id = {pkg["id"]: pkg for pkg in metadata.get("packages", [])}
    resolve = metadata.get("resolve") or {}
    nodes_by_id = {node["id"]: node for node in resolve.get("nodes", [])}

    queue: list[str] = [
        pkg["id"]
        for pkg in metadata.get("packages", [])
        if pkg["name"] in set(root_package_names)
    ]
    visited: set[str] = set()
    features_by_name: dict[str, set[str]] = defaultdict(set)
    pkg_obj_by_name: dict[str, dict[str, Any]] = {}

    while queue:
        pid = queue.pop()
        if pid in visited:
            continue
        visited.add(pid)
        pkg = pkgs_by_id.get(pid)
        node = nodes_by_id.get(pid)
        if pkg is None or node is None:
            continue
        name = pkg["name"]
        pkg_obj_by_name[name] = pkg
        feats = features_by_name[name]
        for feat in node.get("features", []):
            feats.add(feat)

        for dep in node.get("deps", []):
            if normal_deps_only:
                dep_kinds = dep.get("dep_kinds") or []
                # `kind: null` means normal dependency; skip dev-only (`dev`) dependencies.
                if dep_kinds and not any(dk.get("kind") in (None, "build") for dk in dep_kinds):
                    continue
            dep_pid = dep.get("pkg")
            if dep_pid and dep_pid not in visited:
                queue.append(dep_pid)

    return features_by_name, pkg_obj_by_name


def evaluate_dependency_guards(
    workspace_metadata: dict[str, Any],
    thin_cli_metadata: dict[str, Any] | None,
    guards: dict[str, Any],
) -> dict[str, Any]:
    """Pure evaluator for Cargo dependency bloat and thin-CLI isolation rules."""
    failures: list[str] = []
    checks: list[dict[str, Any]] = []

    # 1) Thin CLI isolation (--no-default-features)
    thin_rule = guards.get("thin_cli")
    if thin_rule and thin_cli_metadata is not None:
        root_pkg = thin_rule["package"]
        forbidden = set(thin_rule.get("forbidden_packages", []))
        reachable, _ = _collect_reachable_packages(
            thin_cli_metadata,
            [root_pkg],
            normal_deps_only=True,
        )
        if root_pkg not in reachable:
            msg = f"thin CLI root package '{root_pkg}' not found in cargo metadata"
            failures.append(msg)
            checks.append({"name": "thin_cli_isolation", "status": "FAIL", "detail": msg})
        else:
            leaked = sorted(forbidden.intersection(reachable.keys()))
            if leaked:
                msg = (
                    f"thin CLI ({root_pkg} --no-default-features) transitively links forbidden "
                    f"packages: {', '.join(leaked)}"
                )
                failures.append(msg)
                checks.append({"name": "thin_cli_isolation", "status": "FAIL", "detail": msg})
            else:
                checks.append(
                    {
                        "name": "thin_cli_isolation",
                        "status": "PASS",
                        "detail": f"{len(reachable)} reachable packages; 0 forbidden crates linked",
                    }
                )

    # 2) Workspace bloat packages & forbidden Cargo features
    bloat_rule = guards.get("workspace_bloat")
    if bloat_rule:
        roots = list(bloat_rule.get("packages", []))
        reachable_feats, _ = _collect_reachable_packages(
            workspace_metadata,
            roots,
            normal_deps_only=True,
        )
        missing_roots = sorted(set(roots) - set(reachable_feats.keys()))
        forbidden_pkgs = set(bloat_rule.get("forbidden_packages", []))
        leaked_pkgs = sorted(forbidden_pkgs.intersection(reachable_feats.keys()))
        if missing_roots and not reachable_feats:
            msg = f"none of workspace_bloat root packages found in metadata: {', '.join(missing_roots)}"
            failures.append(msg)
            checks.append({"name": "workspace_forbidden_packages", "status": "FAIL", "detail": msg})
        elif leaked_pkgs:
            msg = f"workspace desktop graph pulls forbidden heavy packages: {', '.join(leaked_pkgs)}"
            failures.append(msg)
            checks.append({"name": "workspace_forbidden_packages", "status": "FAIL", "detail": msg})
        else:
            checks.append(
                {
                    "name": "workspace_forbidden_packages",
                    "status": "PASS",
                    "detail": f"none of {len(forbidden_pkgs)} forbidden bloat packages present",
                }
            )

        feat_violations: list[str] = []
        for pkg_name, bad_feats in (bloat_rule.get("forbidden_features") or {}).items():
            enabled = reachable_feats.get(pkg_name, set())
            hit = sorted(set(bad_feats).intersection(enabled))
            if hit:
                feat_violations.append(f"{pkg_name} enables forbidden feature(s): {', '.join(hit)}")
        if feat_violations:
            for msg in feat_violations:
                failures.append(msg)
            checks.append(
                {
                    "name": "workspace_forbidden_features",
                    "status": "FAIL",
                    "detail": "; ".join(feat_violations),
                }
            )
        else:
            checks.append(
                {
                    "name": "workspace_forbidden_features",
                    "status": "PASS",
                    "detail": "all guarded crate features stay pruned (no LSTM/brotli/zopfli)",
                }
            )

    # 3) FFI crate-type LTO guardrail
    ffi_rule = guards.get("ffi_crate_types")
    if ffi_rule:
        target_pkg = ffi_rule["package"]
        forbidden_types = set(ffi_rule.get("forbidden_crate_types", []))
        pkg_match = next(
            (p for p in workspace_metadata.get("packages", []) if p["name"] == target_pkg),
            None,
        )
        bad_found: list[str] = []
        if pkg_match is not None:
            for target in pkg_match.get("targets", []):
                if "lib" in target.get("kind", []) or "cdylib" in target.get("kind", []) or "staticlib" in target.get("kind", []):
                    for ct in target.get("crate_types", []):
                        if ct in forbidden_types:
                            bad_found.append(ct)
        if bad_found:
            msg = (
                f"{target_pkg} declares forbidden crate-type(s) {sorted(set(bad_found))} "
                "(breaks Cargo release LTO)"
            )
            failures.append(msg)
            checks.append({"name": "ffi_lto_crate_types", "status": "FAIL", "detail": msg})
        else:
            checks.append(
                {
                    "name": "ffi_lto_crate_types",
                    "status": "PASS",
                    "detail": f"{target_pkg} omits rlib/lib so release LTO remains active",
                }
            )

    return {
        "mode": "dependency_guards",
        "passed": len(failures) == 0,
        "failures": failures,
        "checks": checks,
    }


def run_cargo_dependency_guards(repo_root: Path, budget_doc: dict[str, Any]) -> dict[str, Any]:
    guards = budget_doc.get("dependency_guards") or {}
    workspace_raw = subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1"],
        cwd=repo_root,
        text=True,
    )
    workspace_meta = json.loads(workspace_raw)

    thin_meta: dict[str, Any] | None = None
    thin_rule = guards.get("thin_cli")
    if thin_rule:
        manifest_path = repo_root / thin_rule.get("manifest_path", "crates/crosspaste-cli/Cargo.toml")
        cmd = [
            "cargo",
            "metadata",
            "--format-version",
            "1",
            "--manifest-path",
            str(manifest_path),
        ]
        if thin_rule.get("no_default_features", True):
            cmd.append("--no-default-features")
        thin_raw = subprocess.check_output(cmd, cwd=repo_root, text=True)
        thin_meta = json.loads(thin_raw)

    return evaluate_dependency_guards(workspace_meta, thin_meta, guards)


def format_gate_table(gate_result: dict[str, Any], markdown: bool = False) -> str:
    rows = gate_result.get("rows", [])
    if not rows:
        return ""
    lines: list[str] = []
    if markdown:
        lines.append("| Artifact | Metric | Baseline | Current | Delta | Budget | Status |")
        lines.append("|---|---|---:|---:|---:|---:|---|")
        for row in rows:
            base = format_mib(row["baseline_bytes"]) if row.get("baseline_bytes") is not None else "n/a"
            cur = format_mib(row["current_bytes"]) if row.get("current_bytes") is not None else "missing"
            if row.get("delta_bytes") is not None and row.get("delta_pct") is not None:
                delta = f"{format_signed_mib(row['delta_bytes'])} ({row['delta_pct']:+.2f}%)"
            else:
                delta = "n/a"
            budget = format_mib(row["max_bytes"]) if row.get("max_bytes") is not None else "n/a"
            lines.append(
                f"| `{row['artifact']}` | `{row['metric']}` | {base} | {cur} | {delta} | {budget} | **{row['status']}** |"
            )
    else:
        header = f"{'Artifact':<28s} {'Metric':<15s} {'Baseline':>10s} {'Current':>10s} {'Delta':>20s} {'Budget':>10s}  Status"
        lines.append(header)
        lines.append("-" * len(header))
        for row in rows:
            base = format_mib(row["baseline_bytes"]) if row.get("baseline_bytes") is not None else "n/a"
            cur = format_mib(row["current_bytes"]) if row.get("current_bytes") is not None else "missing"
            if row.get("delta_bytes") is not None and row.get("delta_pct") is not None:
                delta = f"{format_signed_mib(row['delta_bytes'])} ({row['delta_pct']:+.2f}%)"
            else:
                delta = "n/a"
            budget = format_mib(row["max_bytes"]) if row.get("max_bytes") is not None else "n/a"
            lines.append(
                f"{row['artifact']:<28s} {row['metric']:<15s} {base:>10s} {cur:>10s} {delta:>20s} {budget:>10s}  {row['status']}"
            )
            for reason in row.get("reasons", []):
                lines.append(f"    -> {reason}")
    return "\n".join(lines)


def default_targets(repo_root: Path) -> list[Path]:
    release_dir = repo_root / "target" / "release"
    candidates = [
        release_dir / "libcrosspaste_ffi.dylib",
        release_dir / "libcrosspaste_ffi.so",
        release_dir / "crosspaste_ffi.dll",
        release_dir / "crosspaste",
        release_dir / "crosspaste.exe",
        release_dir / "crosspaste-linux",
    ]
    return [p for p in candidates if p.is_file()]


def default_budget_path() -> Path:
    return Path(__file__).resolve().parent / "size_budgets.json"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description=(
            "Report release binary/package sizes, section breakdown, CLI startup latency, "
            "and enforce size/dependency anti-regression gates."
        )
    )
    parser.add_argument(
        "paths",
        nargs="*",
        type=Path,
        help="Binary or package files to inspect (defaults to built artifacts in target/release/).",
    )
    parser.add_argument(
        "--input",
        type=Path,
        default=None,
        help="Load a previously generated binary_size_report --json file instead of scanning files.",
    )
    parser.add_argument(
        "--symbols",
        action="store_true",
        help="Estimate per-crate code/data breakdown via nm.",
    )
    parser.add_argument(
        "--bench-cli",
        type=Path,
        default=None,
        help="Measure CLI startup latency (--help and version) on the given executable.",
    )
    parser.add_argument(
        "--iterations",
        type=int,
        default=15,
        help="Number of CLI benchmark iterations (default: 15).",
    )
    parser.add_argument(
        "--baseline",
        type=Path,
        default=None,
        help="Compare inspected artifacts against a saved --json baseline report.",
    )
    parser.add_argument(
        "--budget",
        type=Path,
        default=None,
        help="Path to size_budgets.json (defaults to tools/perf/size_budgets.json when --profile or --check-deps is used).",
    )
    parser.add_argument(
        "--profile",
        type=str,
        default=None,
        help="Budget profile in size_budgets.json (e.g. macos-arm64, linux-arm64, linux-x86_64, windows-x64).",
    )
    parser.add_argument(
        "--check-deps",
        action="store_true",
        help="Verify Cargo dependency graph guards (thin CLI isolation, no LSTM/brotli/zopfli, FFI LTO crate-types).",
    )
    parser.add_argument(
        "--metric",
        choices=("auto", "raw", "stripped", "gzip6"),
        default="auto",
        help="Metric used for --baseline comparison (default: auto).",
    )
    parser.add_argument(
        "--max-pct-increase",
        type=float,
        default=DEFAULT_FAIL_PCT,
        help=f"Maximum allowed percent growth in --baseline mode (default: {DEFAULT_FAIL_PCT}%%).",
    )
    parser.add_argument(
        "--max-mib-increase",
        type=float,
        default=DEFAULT_FAIL_BYTES / (1024 * 1024),
        help="Maximum allowed absolute MiB growth in --baseline mode (default: 1.0 MiB).",
    )
    parser.add_argument(
        "--min-delta-kib",
        type=float,
        default=DEFAULT_MIN_DELTA_BYTES / 1024,
        help="Noise floor in KiB below which baseline increases are ignored (default: 64 KiB).",
    )
    parser.add_argument(
        "--threshold-mode",
        choices=("any", "both"),
        default="any",
        help="Whether --baseline fails if EITHER pct or MiB limit is exceeded ('any') or BOTH ('both').",
    )
    parser.add_argument(
        "--require-all-baseline",
        action="store_true",
        help="Fail --baseline comparison if any artifact from the baseline is missing.",
    )
    parser.add_argument(
        "--warn-only",
        action="store_true",
        help="Report gate failures as warnings without returning a non-zero exit code.",
    )
    parser.add_argument(
        "--markdown",
        action="store_true",
        help="Render gate comparison tables in GitHub-flavored Markdown.",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit machine-readable JSON output.",
    )
    args = parser.parse_args(argv)

    repo_root = Path(__file__).resolve().parents[2]
    report: dict[str, Any] = {
        "platform": sys.platform,
        "binaries": [],
    }

    want_artifacts = bool(args.paths) or args.input is not None or args.baseline is not None or args.profile is not None
    if not want_artifacts and not args.check_deps and args.bench_cli is None:
        want_artifacts = True

    if args.input is not None:
        if not args.input.is_file():
            print(f"error: input report not found: {args.input}", file=sys.stderr)
            return 1
        report = json.loads(args.input.read_text(encoding="utf-8"))
    elif want_artifacts:
        targets = args.paths if args.paths else default_targets(repo_root)
        missing = [p for p in targets if not p.is_file()]
        if missing:
            for path in missing:
                print(f"error: file not found: {path}", file=sys.stderr)
            return 1
        if not targets and args.bench_cli is None and not args.check_deps:
            print(
                "error: no release artifacts found in target/release/; pass file paths or build with --release first",
                file=sys.stderr,
            )
            return 1
        report["binaries"] = [inspect_binary(path, args.symbols) for path in targets]

    if args.bench_cli is not None:
        if not args.bench_cli.is_file():
            print(f"error: CLI binary not found: {args.bench_cli}", file=sys.stderr)
            return 1
        try:
            report["cli_startup"] = benchmark_cli(args.bench_cli, max(1, args.iterations))
        except (OSError, RuntimeError) as exc:
            print(f"error: {exc}", file=sys.stderr)
            return 1

    gate_failed = False

    if args.baseline is not None:
        if not args.baseline.is_file():
            print(f"error: baseline report not found: {args.baseline}", file=sys.stderr)
            return 1
        baseline_doc = json.loads(args.baseline.read_text(encoding="utf-8"))
        diff_res = evaluate_baseline_diff(
            report,
            baseline_doc,
            metric=args.metric,
            max_pct_increase=args.max_pct_increase,
            max_bytes_increase=int(args.max_mib_increase * 1024 * 1024),
            min_delta_bytes=int(args.min_delta_kib * 1024),
            threshold_mode=args.threshold_mode,
            require_all_baseline=args.require_all_baseline,
        )
        report["baseline_diff"] = diff_res
        if not diff_res["passed"]:
            gate_failed = True

    budget_doc: dict[str, Any] | None = None
    if args.profile is not None or args.check_deps:
        budget_path = args.budget if args.budget is not None else default_budget_path()
        if not budget_path.is_file():
            print(f"error: budget file not found: {budget_path}", file=sys.stderr)
            return 1
        budget_doc = json.loads(budget_path.read_text(encoding="utf-8"))

    if args.profile is not None and budget_doc is not None:
        try:
            budget_res = evaluate_budget(report, budget_doc, profile=args.profile)
        except ValueError as exc:
            print(f"error: {exc}", file=sys.stderr)
            return 1
        report["budget_gate"] = budget_res
        if not budget_res["passed"]:
            gate_failed = True

    if args.check_deps and budget_doc is not None:
        dep_res = run_cargo_dependency_guards(repo_root, budget_doc)
        report["dependency_guards"] = dep_res
        if not dep_res["passed"]:
            gate_failed = True

    if args.json:
        print(json.dumps(report, indent=2))
        return 0 if (not gate_failed or args.warn_only) else 2

    if not args.markdown:
        for item in report.get("binaries", []):
            raw_str = format_mb(item["raw_bytes"])
            strip_str = (
                format_mb(item["stripped_bytes"])
                if item.get("stripped_bytes") is not None
                else "n/a"
            )
            gz_str = (
                format_mb(item["gzip6_bytes"])
                if item.get("gzip6_bytes") is not None
                else "n/a"
            )
            print(f"{item['path']}")
            print(f"  raw={raw_str}  stripped={strip_str}  gzip6={gz_str}")
            secs = item.get("sections") or {}
            interesting = [
                "__TEXT,__text",
                "__TEXT,__const",
                "__TEXT,__eh_frame",
                "__TEXT,__gcc_except_tab",
                "__TEXT,__unwind_info",
                ".text",
                ".rodata",
                ".eh_frame",
            ]
            present = [f"{k}={format_mb(secs[k])}" for k in interesting if k in secs]
            if present:
                print(f"  sections: {'  '.join(present)}")
            if args.symbols and item.get("top_crates"):
                top_text = item["top_crates"].get("text", [])
                if top_text:
                    print("  top __text crates:")
                    for crate, size in top_text[:8]:
                        print(f"    {format_kb(size):>10s}  {crate}")

    if "cli_startup" in report and report["cli_startup"]:
        print("CLI startup latency:")
        for cmd_name, stats in report["cli_startup"].items():
            print(
                f"  {cmd_name:<10s} min={stats['min_ms']:.2f}ms  "
                f"median={stats['median_ms']:.2f}ms  max={stats['max_ms']:.2f}ms"
            )

    if "baseline_diff" in report:
        print("\nBaseline Size Comparison:")
        print(format_gate_table(report["baseline_diff"], markdown=args.markdown))

    if "budget_gate" in report:
        print(f"\nSize Budget Gate ({report['budget_gate']['profile']}):")
        print(format_gate_table(report["budget_gate"], markdown=args.markdown))

    if "dependency_guards" in report:
        print("\nCargo Dependency Bloat Guards:")
        for check in report["dependency_guards"]["checks"]:
            print(f"  [{check['status']}] {check['name']}: {check['detail']}")

    if gate_failed:
        label = "WARNING (--warn-only)" if args.warn_only else "FAILED"
        print(f"\nSize/dependency regression gate {label}.", file=sys.stderr)
        return 0 if args.warn_only else 2

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
