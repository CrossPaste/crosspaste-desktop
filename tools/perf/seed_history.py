#!/usr/bin/env python3
"""Generate deterministic isolated CrossPaste v9 user-data directories for performance benchmarks.

Dependency-free Python 3 script that creates valid `.metadata`, `config.json` (v2),
`data/crosspaste.db` (schema v9 with FTS5 triggers/indexes matching `crates/crosspaste-storage`),
and real synthetic PNG images under `images/<appInstanceId>/<yyyy-MM-dd>/<id>/` so macOS,
Linux, and Windows GUI shells can be benchmarked reproducibly on both empty and large histories.
"""

from __future__ import annotations

import argparse
import binascii
import datetime
import hashlib
import json
import sqlite3
import struct
import sys
import zlib
from pathlib import Path
from typing import Any

DEFAULT_APP_INSTANCE_ID = "perf-bench-00000000-0000-0000-0000-000000000001"
SCHEMA_VERSION = 9
BENCHMARK_SENTINEL_FILE = ".crosspaste-perf-seed.json"
BENCHMARK_SENTINEL_TOOL = "crosspaste-perf-seed"

# Verbatim schema matching `crates/crosspaste-storage/src/schema.rs` (v8 prefix + v9 mTLS table).
SCHEMA_STATEMENTS: tuple[str, ...] = (
    """CREATE TABLE IF NOT EXISTS PasteDataEntity (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    appInstanceId TEXT NOT NULL,
    favorite INTEGER NOT NULL,
    pasteAppearItem TEXT,
    pasteCollection TEXT NOT NULL,
    pasteType INTEGER NOT NULL DEFAULT -1,
    source TEXT,
    size INTEGER NOT NULL,
    hash TEXT NOT NULL,
    createTime INTEGER NOT NULL,
    pasteSearchContent TEXT,
    pasteState INTEGER NOT NULL DEFAULT 0,
    remote INTEGER NOT NULL
)""",
    """CREATE TABLE IF NOT EXISTS PastePullCursorEntity (
    appInstanceId TEXT PRIMARY KEY NOT NULL,
    maxCreateTime INTEGER NOT NULL
)""",
    """CREATE TABLE IF NOT EXISTS PasteRemoteCursorEntity (
    appInstanceId TEXT PRIMARY KEY NOT NULL,
    remotePasteId INTEGER NOT NULL
)""",
    """CREATE TABLE IF NOT EXISTS PastePendingReceiveEntity (
    appInstanceId TEXT NOT NULL,
    remotePasteId INTEGER NOT NULL,
    localPasteId INTEGER,
    PRIMARY KEY (appInstanceId, remotePasteId)
)""",
    """CREATE TABLE IF NOT EXISTS PasteTaskEntity (
    taskId INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    pasteDataId INTEGER,
    taskType INTEGER NOT NULL,
    status INTEGER NOT NULL,
    createTime INTEGER NOT NULL,
    modifyTime INTEGER NOT NULL,
    extraInfo TEXT NOT NULL
)""",
    """CREATE TABLE IF NOT EXISTS PluginStateEntity (
    id TEXT PRIMARY KEY NOT NULL,
    version TEXT NOT NULL,
    enabled INTEGER NOT NULL DEFAULT 0,
    source TEXT NOT NULL,
    installedAt INTEGER NOT NULL
)""",
    """CREATE TABLE IF NOT EXISTS CryptPublicKey (
    appInstanceId TEXT PRIMARY KEY NOT NULL,
    serialized BLOB NOT NULL
)""",
    """CREATE TABLE IF NOT EXISTS SyncRuntimeInfoEntity (
    appInstanceId TEXT PRIMARY KEY NOT NULL,
    appVersion TEXT NOT NULL,
    userName TEXT NOT NULL,
    deviceId TEXT NOT NULL,
    deviceName TEXT NOT NULL,
    platformName TEXT NOT NULL,
    platformArch TEXT NOT NULL,
    platformBitMode INTEGER NOT NULL,
    platformVersion TEXT NOT NULL,
    hostInfo TEXT NOT NULL,
    port INTEGER NOT NULL,
    noteName TEXT,
    connectNetworkPrefixLength INTEGER,
    connectHostAddress TEXT,
    connectState INTEGER NOT NULL,
    allowSend INTEGER NOT NULL DEFAULT 1,
    allowReceive INTEGER NOT NULL DEFAULT 1,
    createTime INTEGER NOT NULL,
    modifyTime INTEGER NOT NULL
)""",
    """CREATE TABLE IF NOT EXISTS TagEntity (
    id INTEGER PRIMARY KEY AUTOINCREMENT NOT NULL,
    name TEXT NOT NULL,
    color INTEGER NOT NULL,
    sortOrder INTEGER NOT NULL DEFAULT 0
)""",
    """CREATE TABLE IF NOT EXISTS PasteTagEntity (
    pasteId INTEGER NOT NULL,
    tagId INTEGER NOT NULL,
    PRIMARY KEY (pasteId, tagId),
    FOREIGN KEY (pasteId) REFERENCES PasteDataEntity(id) ON DELETE CASCADE,
    FOREIGN KEY (tagId) REFERENCES TagEntity(id) ON DELETE CASCADE
)""",
    """CREATE TRIGGER IF NOT EXISTS PasteDataEntityAI AFTER INSERT ON PasteDataEntity BEGIN
    INSERT INTO PasteDataEntityFts(rowid, pasteSearchContent)
    VALUES (new.id, new.pasteSearchContent);
END""",
    """CREATE TRIGGER IF NOT EXISTS PasteData_AD AFTER DELETE ON PasteDataEntity BEGIN
    INSERT INTO PasteDataEntityFts(PasteDataEntityFts, rowid, pasteSearchContent)
    VALUES('delete', old.id, old.pasteSearchContent);
END""",
    """CREATE TRIGGER IF NOT EXISTS PasteData_AU AFTER UPDATE OF pasteSearchContent ON PasteDataEntity
WHEN old.pasteSearchContent IS NOT new.pasteSearchContent BEGIN
    INSERT INTO PasteDataEntityFts(PasteDataEntityFts, rowid, pasteSearchContent)
    VALUES('delete', old.id, old.pasteSearchContent);
    INSERT INTO PasteDataEntityFts(rowid, pasteSearchContent)
    VALUES (new.id, new.pasteSearchContent);
END""",
    "CREATE INDEX IF NOT EXISTS IdxPasteDataInstanceStateId ON PasteDataEntity(appInstanceId, pasteState, id)",
    "CREATE INDEX IF NOT EXISTS IdxPasteDataStateCreateTime ON PasteDataEntity(pasteState, createTime)",
    "CREATE INDEX IF NOT EXISTS IdxPasteDataFavorite ON PasteDataEntity(favorite) WHERE pasteState != -1",
    "CREATE INDEX IF NOT EXISTS IdxPasteDataHashType ON PasteDataEntity(hash, pasteType) WHERE pasteState != -1",
    "CREATE INDEX IF NOT EXISTS IdxPasteDataInstancePasteId ON PasteDataEntity(appInstanceId) WHERE pasteState != -1",
    "CREATE INDEX IF NOT EXISTS IdxPasteDataType ON PasteDataEntity(pasteType) WHERE pasteState != -1",
    "CREATE INDEX IF NOT EXISTS IdxPasteDataActiveCreateTime ON PasteDataEntity(createTime, id) WHERE pasteState != -1",
    "CREATE INDEX IF NOT EXISTS IdxPasteTagTagId ON PasteTagEntity(tagId)",
    """CREATE VIRTUAL TABLE IF NOT EXISTS PasteDataEntityFts USING fts5(
    pasteSearchContent,
    content=PasteDataEntity,
    content_rowid=id
)""",
    """CREATE TABLE IF NOT EXISTS PeerTransportSecurity (
    appInstanceId TEXT PRIMARY KEY NOT NULL,
    pinnedSpkiSha256 BLOB,
    minTransportVersion INTEGER NOT NULL DEFAULT 3,
    updatedAt INTEGER NOT NULL
)""",
    "CREATE UNIQUE INDEX IF NOT EXISTS IdxPeerTransportSpki ON PeerTransportSecurity(pinnedSpkiSha256) WHERE pinnedSpkiSha256 IS NOT NULL",
)

TEXT_TEMPLATES: tuple[str, ...] = (
    "CrossPaste runtime benchmark note #{idx}: synchronizing clipboard history across macOS, Windows, and Linux with native UI shells. perf_token_{bucket}",
    "fn compute_window(offset: f64, stride: f64) -> usize {{\n    // Item #{idx} code snippet (perf_code_{bucket})\n    ((offset / stride).floor().max(0.0)) as usize\n}}",
    "性能基准测试条目 #{idx}：用于验证千条级剪贴板历史在虚拟化横向列表滚动与全文检索下的内存占用与帧率稳定性。关键词 perf_cn_{bucket}",
    "{{\"id\": {idx}, \"service\": \"crosspaste-sync\", \"status\": \"ok\", \"latency_ms\": {lat}, \"tag\": \"perf_json_{bucket}\"}}",
    "Release checklist #{idx}:\n- Verify cold startup latency and tray readiness\n- Inspect 30s idle RSS and private footprint\n- Measure 1000+ card scroll p95/p99 frame time (perf_alpha)",
)

URL_DOMAINS: tuple[str, ...] = (
    "https://crosspaste.com/docs/guide/item-{idx}",
    "https://github.com/CrossPaste/crosspaste-desktop/issues/{idx}",
    "https://developer.apple.com/documentation/appkit/nsscrollview?ref={idx}",
    "https://docs.gtk.org/gtk4/class.ScrolledWindow.html#bench-{idx}",
    "https://learn.microsoft.com/windows/apps/winui/winui3/?bench={idx}",
)

COLOR_PALETTE: tuple[int, ...] = (
    -14575885,  # 0xFF2196F3
    -11751600,  # 0xFF4CAF50
    -26624,     # 0xFFFF9800
    -6543440,   # 0xFF9C27B0
    -16738680,  # 0xFF009688
    -769226,    # 0xFFF44336
    -12627531,  # 0xFF3F51B5
    -16728876,  # 0xFF00BCD4
)

DEFAULT_TAGS: tuple[tuple[str, int], ...] = (
    ("Work", 4280391411),
    ("Code", 4283215696),
    ("Design", 4288423856),
    ("Perf", 4294940672),
)


def _png_chunk(chunk_type: bytes, data: bytes) -> bytes:
    crc = binascii.crc32(chunk_type + data) & 0xFFFFFFFF
    return struct.pack(">I", len(data)) + chunk_type + data + struct.pack(">I", crc)


def generate_synthetic_png(seed: int, width: int = 480, height: int = 300) -> bytes:
    """Create a valid RGB PNG with deterministic geometric color bands (stdlib-only)."""
    r_base = (seed * 53 + 40) % 210
    g_base = (seed * 97 + 60) % 210
    b_base = (seed * 151 + 80) % 210
    stripe_h = max(12, height // 6)
    band_w = max(24, width // 8)

    rows = bytearray()
    for y in range(height):
        rows.append(0)  # PNG filter type 0 (None)
        row_shift = (y // stripe_h) * 23
        r_row = (r_base + row_shift) & 0xFF
        g_row = (g_base + (y * 120 // max(height, 1))) & 0xFF
        b_row = (b_base + row_shift // 2) & 0xFF
        for x in range(width):
            if ((x // band_w) + (y // stripe_h)) % 2 == 0:
                rows.extend((r_row, g_row, b_row))
            else:
                rows.extend(((r_row + 45) & 0xFF, (g_row + 25) & 0xFF, (b_row + 60) & 0xFF))

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    idat = zlib.compress(bytes(rows), level=6)
    return (
        b"\x89PNG\r\n\x1a\n"
        + _png_chunk(b"IHDR", ihdr)
        + _png_chunk(b"IDAT", idat)
        + _png_chunk(b"IEND", b"")
    )


def _sha256_hex(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def _local_ymd(timestamp_ms: int) -> str:
    dt = datetime.datetime.fromtimestamp(timestamp_ms / 1000.0)
    return dt.strftime("%Y-%m-%d")


def build_benchmark_config(
    *,
    enable_search_animation: bool = False,
    enable_discovery: bool = False,
    enable_debug_mode: bool = False,
    enable_pasteboard_listening: bool = False,
) -> dict[str, Any]:
    return {
        "schemaVersion": 2,
        "general": {
            "language": "en",
            "enableAutoStartUp": False,
            "autoDownloadUpdate": False,
            "enableDebugMode": enable_debug_mode,
            "enableSoundEffect": False,
            "enableUrlPreview": False,
            "showTutorial": False,
            "ocrLanguage": "",
        },
        "appearance": {
            "themeMode": "light",
            "font": "",
        },
        "pasteboard": {
            "listening": enable_pasteboard_listening,
            "primaryTypeOnly": True,
            "skipPreLaunchContent": True,
        },
        "sync": {
            "port": 0,
            "enableDiscovery": enable_discovery,
            "enableEncryptSync": False,
            "enableClipboardRelay": False,
            "enableAutoPastePull": False,
            "enableAutoPullWriteClipboard": False,
        },
        "storage": {
            "useDefaultPath": True,
            "customPath": "",
            "expirationCleanup": {
                "enabled": False,
            },
            "thresholdCleanup": {
                "enabled": False,
            },
        },
        "desktop": {
            "searchWindowHeight": 332,
            "enableSearchWindowAnimation": enable_search_animation,
            "showPastePanelButton": False,
            "pastePanelButtonSize": "normal",
        },
    }


def is_verified_benchmark_dir(target_dir: Path) -> bool:
    """Return True if `target_dir` carries a valid benchmark sentinel created by `seed_history.py`."""
    if not target_dir.exists() or target_dir.is_symlink() or not target_dir.is_dir():
        return False
    sentinel_path = target_dir / BENCHMARK_SENTINEL_FILE
    if not sentinel_path.is_file() or sentinel_path.is_symlink():
        return False
    try:
        payload = json.loads(sentinel_path.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return False
    return (
        isinstance(payload, dict)
        and payload.get("tool") == BENCHMARK_SENTINEL_TOOL
        and payload.get("schema_version") == 1
    )


def assert_safe_benchmark_dir(target_dir: Path) -> None:
    """Refuse to overwrite or delete any non-empty directory that is not a verified benchmark dir."""
    if target_dir.is_symlink():
        raise ValueError(f"refusing to seed symlink target directory: {target_dir}")
    if not target_dir.exists():
        return
    if not target_dir.is_dir():
        raise ValueError(f"target path exists and is not a directory: {target_dir}")
    has_entries = any(target_dir.iterdir())
    if not has_entries:
        return
    if is_verified_benchmark_dir(target_dir):
        return
    raise ValueError(
        f"refusing to overwrite non-empty directory '{target_dir}' without benchmark sentinel "
        f"'{BENCHMARK_SENTINEL_FILE}'; pass a new/empty directory to avoid deleting real user data"
    )


def seed_user_data_dir(
    target_dir: Path,
    *,
    count: int = 3000,
    image_ratio: float = 0.12,
    image_width: int = 480,
    image_height: int = 300,
    app_instance_id: str = DEFAULT_APP_INSTANCE_ID,
    enable_search_animation: bool = False,
    enable_debug_mode: bool = False,
    enable_pasteboard_listening: bool = False,
) -> dict[str, Any]:
    """Create a complete isolated CrossPaste user-data directory populated with `count` items."""
    target_dir = Path(target_dir)
    assert_safe_benchmark_dir(target_dir)
    data_dir = target_dir / "data"
    images_root = target_dir / "images"
    logs_dir = target_dir / "logs"
    data_dir.mkdir(parents=True, exist_ok=True)
    images_root.mkdir(parents=True, exist_ok=True)
    logs_dir.mkdir(parents=True, exist_ok=True)

    (target_dir / BENCHMARK_SENTINEL_FILE).write_text(
        json.dumps(
            {
                "schema_version": 1,
                "tool": BENCHMARK_SENTINEL_TOOL,
                "app_instance_id": app_instance_id,
            },
            indent=2,
        )
        + "\n",
        encoding="utf-8",
    )

    (target_dir / ".metadata").write_text(
        json.dumps({"appInstanceId": app_instance_id}, indent=2) + "\n",
        encoding="utf-8",
    )
    (target_dir / "config.json").write_text(
        json.dumps(
            build_benchmark_config(
                enable_search_animation=enable_search_animation,
                enable_debug_mode=enable_debug_mode,
                enable_pasteboard_listening=enable_pasteboard_listening,
            ),
            indent=2,
        )
        + "\n",
        encoding="utf-8",
    )

    db_path = data_dir / "crosspaste.db"
    if db_path.exists():
        db_path.unlink()

    conn = sqlite3.connect(str(db_path))
    try:
        conn.execute("PRAGMA journal_mode = WAL")
        conn.execute("PRAGMA synchronous = NORMAL")
        for stmt in SCHEMA_STATEMENTS:
            conn.execute(stmt)
        conn.execute(f"PRAGMA user_version = {SCHEMA_VERSION}")

        # Seed tags
        tag_ids: list[int] = []
        for sort_order, (tag_name, tag_color) in enumerate(DEFAULT_TAGS, start=1):
            cur = conn.execute(
                "INSERT INTO TagEntity(name, color, sortOrder) VALUES (?, ?, ?)",
                (tag_name, tag_color, sort_order),
            )
            tag_ids.append(int(cur.lastrowid))

        # Pre-generate a small pool of distinct synthetic PNG buffers (32 visual variants) and
        # materialize each image item into its own managed path with unique hash so ImageCache /
        # MediaCache cannot deduplicate across cards by path or content hash.
        png_variants = [
            generate_synthetic_png(seed=i + 1, width=image_width, height=image_height)
            for i in range(min(32, max(1, int(count * image_ratio) + 1)))
        ]

        now_ms = int(datetime.datetime.now().timestamp() * 1000)
        image_interval = max(1, int(round(1.0 / image_ratio))) if image_ratio > 0 else 0
        counts_by_type = {"text": 0, "image": 0, "url": 0, "color": 0}
        total_image_bytes = 0

        with conn:
            for idx in range(1, count + 1):
                # Ascending IDs with newest items having the largest createTime (matches real usage).
                create_time = now_ms - (count - idx) * 15_000
                bucket = idx % 20
                is_image = image_interval > 0 and (idx % image_interval == 0)

                if is_image:
                    paste_type = 4
                    counts_by_type["image"] += 1
                    date_str = _local_ymd(create_time)
                    file_name = f"bench_{idx:05d}.png"
                    rel_path = f"{app_instance_id}/{date_str}/{idx}/{file_name}"
                    out_file = images_root / app_instance_id / date_str / str(idx) / file_name
                    out_file.parent.mkdir(parents=True, exist_ok=True)
                    # Append a tiny PNG comment-free trailing tag? Keep valid PNG by varying
                    # an ancillary `tEXt` chunk before IEND so every image has a unique hash
                    # while remaining 100% PNG-spec valid.
                    base_png = png_variants[idx % len(png_variants)]
                    text_chunk = _png_chunk(b"tEXt", f"CrossPasteBench\x00item-{idx}".encode("ascii"))
                    # Splice `tEXt` immediately before the final 12-byte IEND chunk.
                    png_bytes = base_png[:-12] + text_chunk + base_png[-12:]
                    out_file.write_bytes(png_bytes)
                    item_size = len(png_bytes)
                    total_image_bytes += item_size
                    item_hash = _sha256_hex(png_bytes)
                    item_obj = {
                        "type": 4,
                        "identifiers": "public.png",
                        "count": 1,
                        "hash": item_hash,
                        "size": item_size,
                        "relativePathList": [rel_path],
                        "fileInfoTreeMap": {
                            file_name: {
                                "type": "file",
                                "size": item_size,
                                "hash": item_hash,
                            }
                        },
                    }
                    search_content = f"{file_name} image benchmark perf_img_{bucket}"
                    source = "CrossPasteBench"
                elif idx % 13 == 0:
                    paste_type = 6
                    counts_by_type["color"] += 1
                    argb = COLOR_PALETTE[idx % len(COLOR_PALETTE)]
                    item_size = 8
                    item_hash = str(argb)
                    item_obj = {
                        "type": 6,
                        "identifiers": "Unicode String",
                        "hash": item_hash,
                        "size": item_size,
                        "color": argb,
                    }
                    search_content = f"#{argb & 0xFFFFFF:06x} color perf_color_{bucket}"
                    source = "CrossPasteBench"
                elif idx % 9 == 0:
                    paste_type = 1
                    counts_by_type["url"] += 1
                    url = URL_DOMAINS[idx % len(URL_DOMAINS)].format(idx=idx)
                    item_bytes = url.encode("utf-8")
                    item_size = len(item_bytes)
                    item_hash = _sha256_hex(item_bytes)
                    item_obj = {
                        "type": 1,
                        "identifiers": "application/x-java-url,Unicode String",
                        "hash": item_hash,
                        "size": item_size,
                        "url": url,
                        "extraInfo": {
                            "title": f"CrossPaste Bench Link #{idx}",
                        },
                    }
                    search_content = f"{url} CrossPaste Bench Link perf_url_{bucket}"
                    source = "Browser"
                else:
                    paste_type = 0
                    counts_by_type["text"] += 1
                    tpl = TEXT_TEMPLATES[idx % len(TEXT_TEMPLATES)]
                    text = tpl.format(idx=idx, bucket=bucket, lat=(idx % 47) + 3)
                    item_bytes = text.encode("utf-8")
                    item_size = len(item_bytes)
                    item_hash = _sha256_hex(item_bytes)
                    item_obj = {
                        "type": 0,
                        "identifiers": "Unicode String",
                        "hash": item_hash,
                        "size": item_size,
                        "text": text,
                    }
                    search_content = text
                    source = "Editor" if idx % 2 == 0 else "Terminal"

                appear_json = json.dumps(item_obj, ensure_ascii=False, separators=(",", ":"))
                collection_json = json.dumps([appear_json], ensure_ascii=False, separators=(",", ":"))

                conn.execute(
                    """INSERT INTO PasteDataEntity(
                        id, appInstanceId, favorite, pasteAppearItem, pasteCollection,
                        pasteType, source, size, hash, createTime, pasteSearchContent,
                        pasteState, remote
                    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)""",
                    (
                        idx,
                        app_instance_id,
                        1 if idx % 25 == 0 else 0,
                        appear_json,
                        collection_json,
                        paste_type,
                        source,
                        item_size,
                        item_hash,
                        create_time,
                        search_content,
                        1,  # PasteState::LOADED
                        0,
                    ),
                )

                if tag_ids and idx % 10 == 0:
                    conn.execute(
                        "INSERT INTO PasteTagEntity(pasteId, tagId) VALUES (?, ?)",
                        (idx, tag_ids[idx % len(tag_ids)]),
                    )

        conn.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    finally:
        conn.close()

    db_bytes = db_path.stat().st_size if db_path.is_file() else 0
    return {
        "user_data_dir": str(target_dir),
        "app_instance_id": app_instance_id,
        "count": count,
        "counts_by_type": counts_by_type,
        "db_bytes": db_bytes,
        "total_image_bytes": total_image_bytes,
    }


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Seed an isolated CrossPaste v9 user-data directory for runtime benchmarks."
    )
    parser.add_argument(
        "output_dir",
        type=Path,
        help="Target directory to populate as CROSSPASTE_USER_DATA_DIR.",
    )
    parser.add_argument(
        "--count",
        type=int,
        default=3000,
        help="Number of clipboard history items to seed (default: 3000; pass 0 for empty history).",
    )
    parser.add_argument(
        "--image-ratio",
        type=float,
        default=0.12,
        help="Fraction of items generated as real PNG image pastes (default: 0.12).",
    )
    parser.add_argument(
        "--image-width",
        type=int,
        default=480,
        help="Synthetic PNG width in pixels (default: 480).",
    )
    parser.add_argument(
        "--image-height",
        type=int,
        default=300,
        help="Synthetic PNG height in pixels (default: 300).",
    )
    parser.add_argument(
        "--app-instance-id",
        type=str,
        default=DEFAULT_APP_INSTANCE_ID,
        help="Deterministic appInstanceId written to .metadata.",
    )
    parser.add_argument(
        "--enable-pasteboard-listening",
        action="store_true",
        help="Enable live OS clipboard monitoring in the seeded config (disabled by default for deterministic benchmarks).",
    )
    parser.add_argument(
        "--json",
        action="store_true",
        help="Emit machine-readable JSON summary.",
    )
    args = parser.parse_args(argv)

    try:
        summary = seed_user_data_dir(
            args.output_dir,
            count=max(0, args.count),
            image_ratio=max(0.0, min(1.0, args.image_ratio)),
            image_width=max(32, args.image_width),
            image_height=max(32, args.image_height),
            app_instance_id=args.app_instance_id,
            enable_pasteboard_listening=args.enable_pasteboard_listening,
        )
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    if args.json:
        print(json.dumps(summary, indent=2))
    else:
        print(
            f"Seeded {summary['count']} items into {summary['user_data_dir']} "
            f"(db={summary['db_bytes'] / (1024 * 1024):.2f} MiB, "
            f"images={summary['counts_by_type']['image']} / "
            f"{summary['total_image_bytes'] / (1024 * 1024):.2f} MiB)"
        )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
