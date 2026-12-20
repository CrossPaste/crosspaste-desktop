#!/usr/bin/env python3
"""Sync Material Symbols Rounded SVGs declared in assets/icons/manifest.toml.

Usage:
    python3 tools/icon-gen/sync_material.py           # download missing SVGs
    python3 tools/icon-gen/sync_material.py --force   # re-download all SVGs
    python3 tools/icon-gen/sync_material.py --verify  # verify all files exist and look valid
"""

from __future__ import annotations

import argparse
import concurrent.futures
import sys
import tomllib
import urllib.error
import urllib.request
from pathlib import Path

REPO_ROOT = Path(__file__).resolve().parents[2]
ICONS_ROOT = REPO_ROOT / "assets" / "icons"
MANIFEST_PATH = ICONS_ROOT / "manifest.toml"
MATERIAL_DIR = ICONS_ROOT / "material"


def load_manifest() -> dict:
    with MANIFEST_PATH.open("rb") as f:
        return tomllib.load(f)


def material_svg_filename(name: str, fill: bool) -> str:
    return f"{name}_filled.svg" if fill else f"{name}.svg"


def material_cdn_urls(ref: str, style: str, name: str, fill: bool) -> list[str]:
    fill_suffix = "_fill1" if fill else ""
    rel = f"symbols/web/{name}/materialsymbols{style}/{name}{fill_suffix}_24px.svg"
    return [
        f"https://raw.githubusercontent.com/google/material-design-icons/{ref}/{rel}",
        f"https://cdn.jsdelivr.net/gh/google/material-design-icons@{ref}/{rel}",
    ]


def download_one(
    icon_id: str,
    urls: list[str],
    dest: Path,
    force: bool,
) -> tuple[str, str]:
    if dest.exists() and not force:
        return icon_id, "cached"

    last_err: Exception | None = None
    data: bytes | None = None
    for url in urls:
        req = urllib.request.Request(
            url,
            headers={"User-Agent": "crosspaste-icon-sync/1.0"},
        )
        try:
            with urllib.request.urlopen(req, timeout=20) as resp:
                data = resp.read()
                break
        except urllib.error.URLError as exc:
            last_err = exc

    if data is None:
        raise RuntimeError(f"Failed to download {icon_id} from {urls[0]}: {last_err}")

    text = data.decode("utf-8").strip()
    if not text.startswith("<svg") or "</svg>" not in text:
        raise RuntimeError(f"Invalid SVG payload for {icon_id}")

    dest.parent.mkdir(parents=True, exist_ok=True)
    dest.write_text(text + "\n", encoding="utf-8")
    return icon_id, "downloaded"


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Sync Material Symbols SVGs from manifest.toml")
    parser.add_argument("--force", action="store_true", help="Re-download existing SVGs")
    parser.add_argument("--verify", action="store_true", help="Verify all declared SVG files exist locally")
    parser.add_argument("--workers", type=int, default=8, help="Parallel download worker count")
    args = parser.parse_args(argv)

    manifest = load_manifest()
    meta = manifest.get("meta", {})
    ref = meta.get("material_symbols_ref", "master")
    icons = manifest.get("icons", {})

    if args.verify:
        missing: list[str] = []
        for icon_id, entry in icons.items():
            source = entry["source"]
            if source == "material":
                path = MATERIAL_DIR / material_svg_filename(entry["name"], entry.get("fill", False))
            elif source == "custom":
                path = ICONS_ROOT / entry["file"]
            else:
                raise ValueError(f"Unknown source '{source}' for icon '{icon_id}'")
            if not path.exists():
                missing.append(f"{icon_id} -> {path.relative_to(REPO_ROOT)}")
        if missing:
            print("Missing icon SVG files:", file=sys.stderr)
            for item in missing:
                print(f"  - {item}", file=sys.stderr)
            return 1
        print(f"Verified {len(icons)} icons declared in {MANIFEST_PATH.relative_to(REPO_ROOT)}.")
        return 0

    tasks: list[tuple[str, list[str], Path]] = []
    for icon_id, entry in icons.items():
        if entry["source"] != "material":
            continue
        name = entry["name"]
        style = entry.get("style", "rounded")
        fill = bool(entry.get("fill", False))
        dest = MATERIAL_DIR / material_svg_filename(name, fill)
        urls = material_cdn_urls(ref, style, name, fill)
        tasks.append((icon_id, urls, dest))

    downloaded = 0
    cached = 0
    errors: list[str] = []
    with concurrent.futures.ThreadPoolExecutor(max_workers=args.workers) as pool:
        futures = {
            pool.submit(download_one, icon_id, urls, dest, args.force): icon_id
            for icon_id, urls, dest in tasks
        }
        for fut in concurrent.futures.as_completed(futures):
            try:
                _, status = fut.result()
                if status == "downloaded":
                    downloaded += 1
                else:
                    cached += 1
            except Exception as exc:  # noqa: BLE001
                errors.append(str(exc))

    if errors:
        for err in sorted(errors):
            print(f"ERROR: {err}", file=sys.stderr)
        return 1

    print(
        f"Material Symbols sync complete: {downloaded} downloaded, {cached} cached "
        f"(total {len(tasks)} material icons)."
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
