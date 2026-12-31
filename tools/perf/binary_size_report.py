#!/usr/bin/env python3
"""Measure release binary sizes, section/crate breakdown, and CLI startup latency.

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


def format_mb(num_bytes: int) -> str:
    return f"{num_bytes / (1024 * 1024):.2f} MB"


def format_kb(num_bytes: int) -> str:
    return f"{num_bytes / 1024:.1f} KB"


def gzip_size(path: Path) -> int:
    with path.open("rb") as fh:
        return len(gzip.compress(fh.read(), compresslevel=6))


def stripped_sizes(path: Path) -> tuple[int | None, int | None]:
    strip_bin = shutil.which("strip")
    if not strip_bin:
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
    if sys.platform != "darwin" or not size_bin:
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
    if not sys.platform.startswith("linux") or not size_bin:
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


def estimate_crate_sizes(path: Path, top_n: int = 12) -> dict[str, list[tuple[str, int]]]:
    nm_bin = shutil.which("nm")
    if not nm_bin:
        return {}
    cmd = [nm_bin, "-n", "-U", str(path)] if sys.platform == "darwin" else [nm_bin, "-n", "-S", "--defined-only", str(path)]
    proc = subprocess.run(cmd, capture_output=True, text=True, errors="ignore", check=False)
    if proc.returncode != 0:
        return {}

    text_totals: dict[str, int] = defaultdict(int)
    data_totals: dict[str, int] = defaultdict(int)

    if sys.platform == "darwin":
        syms: list[tuple[int, str, str]] = []
        for line in proc.stdout.splitlines():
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
        for line in proc.stdout.splitlines():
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


def inspect_binary(path: Path, include_symbols: bool) -> dict[str, Any]:
    raw_bytes = path.stat().st_size
    stripped_bytes, stripped_gz_bytes = stripped_sizes(path)
    gz_bytes = stripped_gz_bytes if stripped_gz_bytes is not None else gzip_size(path)
    sections = (
        parse_macho_sections(path)
        if sys.platform == "darwin"
        else parse_elf_sections(path)
    )
    entry: dict[str, Any] = {
        "path": str(path),
        "raw_bytes": raw_bytes,
        "stripped_bytes": stripped_bytes,
        "gzip6_bytes": gz_bytes,
        "sections": sections,
    }
    if include_symbols:
        entry["top_crates"] = estimate_crate_sizes(path)
    return entry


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


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Report release binary sizes, section breakdown, and CLI startup latency."
    )
    parser.add_argument(
        "paths",
        nargs="*",
        type=Path,
        help="Binary files to inspect (defaults to built artifacts in target/release/).",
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
        "--json",
        action="store_true",
        help="Emit machine-readable JSON output.",
    )
    args = parser.parse_args(argv)

    repo_root = Path(__file__).resolve().parents[2]
    targets = args.paths if args.paths else default_targets(repo_root)
    missing = [p for p in targets if not p.is_file()]
    if missing:
        for path in missing:
            print(f"error: file not found: {path}", file=sys.stderr)
        return 1
    if not targets and args.bench_cli is None:
        print(
            "error: no release artifacts found in target/release/; pass file paths or build with --release first",
            file=sys.stderr,
        )
        return 1

    report: dict[str, Any] = {
        "platform": sys.platform,
        "binaries": [inspect_binary(path, args.symbols) for path in targets],
    }
    if args.bench_cli is not None:
        if not args.bench_cli.is_file():
            print(f"error: CLI binary not found: {args.bench_cli}", file=sys.stderr)
            return 1
        try:
            report["cli_startup"] = benchmark_cli(args.bench_cli, max(1, args.iterations))
        except (OSError, RuntimeError) as exc:
            print(f"error: {exc}", file=sys.stderr)
            return 1

    if args.json:
        print(json.dumps(report, indent=2))
        return 0

    for item in report["binaries"]:
        raw_str = format_mb(item["raw_bytes"])
        strip_str = (
            format_mb(item["stripped_bytes"])
            if item["stripped_bytes"] is not None
            else "n/a"
        )
        gz_str = format_mb(item["gzip6_bytes"])
        print(f"{item['path']}")
        print(f"  raw={raw_str}  stripped={strip_str}  gzip6={gz_str}")
        secs = item["sections"]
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

    return 0


if __name__ == "__main__":
    raise SystemExit(main())
