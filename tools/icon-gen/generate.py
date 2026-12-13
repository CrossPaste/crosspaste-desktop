#!/usr/bin/env python3
"""Generate platform icon catalogs and normalized SVG assets for macOS, Windows, and Linux.

Single source of truth:
    assets/icons/manifest.toml
    assets/icons/material/*.svg
    assets/icons/custom/*.svg

Generated outputs:
    apps/macos/Sources/CrossPasteCore/Theme/Icons/CrossPasteIcons.swift
    apps/windows/src/CrossPaste.Windows/Icons/CrossPasteIcons.g.cs
    apps/linux/src/icons.rs
    apps/linux/data/icons/hicolor/scalable/actions/cp-*.svg

Usage:
    python3 tools/icon-gen/generate.py          # regenerate all outputs
    python3 tools/icon-gen/generate.py --check  # fail if any generated file is out of date
"""

from __future__ import annotations

import argparse
import dataclasses
import math
import re
import sys
import tomllib
import xml.etree.ElementTree as ET
from pathlib import Path
from typing import Iterable

REPO_ROOT = Path(__file__).resolve().parents[2]
ICONS_ROOT = REPO_ROOT / "assets" / "icons"
MANIFEST_PATH = ICONS_ROOT / "manifest.toml"
MATERIAL_DIR = ICONS_ROOT / "material"

MACOS_OUT = (
    REPO_ROOT
    / "apps"
    / "macos"
    / "Sources"
    / "CrossPasteCore"
    / "Theme"
    / "Icons"
    / "CrossPasteIcons.swift"
)
WINDOWS_OUT = (
    REPO_ROOT
    / "apps"
    / "windows"
    / "src"
    / "CrossPaste.Windows"
    / "Icons"
    / "CrossPasteIcons.g.cs"
)
LINUX_RS_OUT = REPO_ROOT / "apps" / "linux" / "src" / "icons.rs"
LINUX_ICONS_DIR = (
    REPO_ROOT / "apps" / "linux" / "data" / "icons" / "hicolor" / "scalable" / "actions"
)

VIEWBOX_SIZE = 24.0

# Swift reserved keywords that need backticks if ever used as enum cases.
SWIFT_KEYWORDS = {
    "associatedtype", "class", "deinit", "enum", "extension", "fileprivate",
    "func", "import", "init", "inout", "internal", "let", "open", "operator",
    "private", "precedencegroup", "protocol", "public", "rethrows", "static",
    "struct", "subscript", "typealias", "var", "break", "case", "catch",
    "continue", "default", "defer", "do", "else", "fallthrough", "for",
    "guard", "if", "in", "repeat", "return", "throw", "switch", "where",
    "while", "as", "false", "is", "nil", "self", "Self", "super", "throws",
    "true", "try",
}


@dataclasses.dataclass(frozen=True)
class NormalizedIcon:
    icon_id: str
    mode: str  # "monochrome_fill", "monochrome_stroke", "multicolor"
    fill_layers: tuple[tuple[str, float, str], ...]  # ((fill_rule, fill_opacity, path_data), ...)
    stroke_path: str | None
    stroke_width: float
    source_rel_path: str
    raw_svg: str


def to_pascal_case(snake: str) -> str:
    return "".join(part.capitalize() for part in snake.split("_") if part)


def to_camel_case(snake: str) -> str:
    parts = [part for part in snake.split("_") if part]
    if not parts:
        return snake
    return parts[0].lower() + "".join(p.capitalize() for p in parts[1:])


def to_kebab_case(snake: str) -> str:
    return snake.replace("_", "-")


def swift_identifier(snake: str) -> str:
    ident = to_camel_case(snake)
    if ident in SWIFT_KEYWORDS:
        return f"`{ident}`"
    return ident


def fmt_num(value: float) -> str:
    if abs(value) < 1e-6:
        return "0"
    rounded = round(value, 3)
    if abs(rounded - round(rounded)) < 1e-6:
        return str(int(round(rounded)))
    text = f"{rounded:.3f}".rstrip("0").rstrip(".")
    return "0" if text == "-0" else text


def strip_ns(tag: str) -> str:
    if "}" in tag:
        return tag.split("}", 1)[1]
    return tag


def parse_length(raw: str | None) -> float | None:
    if not raw:
        return None
    m = re.match(r"^\s*([+-]?(?:\d+\.?\d*|\.\d+))", raw)
    return float(m.group(1)) if m else None


def parse_viewbox(svg_elem: ET.Element) -> tuple[float, float, float, float]:
    vb = svg_elem.attrib.get("viewBox")
    if vb:
        parts = [float(x) for x in re.split(r"[\s,]+", vb.strip()) if x]
        if len(parts) == 4:
            return parts[0], parts[1], parts[2], parts[3]
    w = parse_length(svg_elem.attrib.get("width")) or VIEWBOX_SIZE
    h = parse_length(svg_elem.attrib.get("height")) or VIEWBOX_SIZE
    return 0.0, 0.0, w, h


_NUMBER_RE = re.compile(r"[+-]?(?:\d+\.?\d*|\.\d+)(?:[eE][+-]?\d+)?")
_CMD_RE = re.compile(r"[MmLlHhVvCcSsQqTtAaZz]")


def _consume_number(d: str, pos: int) -> tuple[float, int]:
    while pos < len(d) and d[pos] in " \t\r\n,":
        pos += 1
    m = _NUMBER_RE.match(d, pos)
    if not m:
        raise ValueError(f"Expected number at index {pos} in path: {d!r}")
    return float(m.group(0)), m.end()


def _consume_flag(d: str, pos: int) -> tuple[int, int]:
    while pos < len(d) and d[pos] in " \t\r\n,":
        pos += 1
    if pos >= len(d) or d[pos] not in ("0", "1"):
        raise ValueError(f"Expected arc flag (0 or 1) at index {pos} in path: {d!r}")
    return int(d[pos]), pos + 1


def _has_next_number(d: str, pos: int) -> bool:
    while pos < len(d) and d[pos] in " \t\r\n,":
        pos += 1
    if pos >= len(d):
        return False
    return _NUMBER_RE.match(d, pos) is not None


def transform_path_data(
    d: str, scale: float, offset_x: float, offset_y: float
) -> str:
    """Convert any SVG 1.1 path data string into absolute commands scaled/translated to 0..24."""

    def tx(x: float) -> str:
        return fmt_num(x * scale + offset_x)

    def ty(y: float) -> str:
        return fmt_num(y * scale + offset_y)

    def ts(v: float) -> str:
        return fmt_num(abs(v) * scale)

    out: list[str] = []
    pos = 0
    length = len(d)
    cx = 0.0
    cy = 0.0
    sx = 0.0
    sy = 0.0
    cmd: str | None = None

    while pos < length:
        while pos < length and d[pos] in " \t\r\n,":
            pos += 1
        if pos >= length:
            break

        m = _CMD_RE.match(d, pos)
        if m:
            cmd = m.group(0)
            pos = m.end()
        elif cmd is None:
            raise ValueError(f"Path must start with a command: {d!r}")

        if cmd in ("Z", "z"):
            out.append("Z")
            cx, cy = sx, sy
            cmd = None
            continue

        is_rel = cmd.islower()
        upper = cmd.upper()

        if upper == "M":
            first = True
            while True:
                x, pos = _consume_number(d, pos)
                y, pos = _consume_number(d, pos)
                if is_rel:
                    x += cx
                    y += cy
                cx, cy = x, y
                if first:
                    sx, sy = cx, cy
                    out.append(f"M{tx(cx)} {ty(cy)}")
                    first = False
                else:
                    out.append(f"L{tx(cx)} {ty(cy)}")
                if not _has_next_number(d, pos):
                    break
            cmd = "l" if is_rel else "L"
        elif upper == "L":
            while True:
                x, pos = _consume_number(d, pos)
                y, pos = _consume_number(d, pos)
                if is_rel:
                    x += cx
                    y += cy
                cx, cy = x, y
                out.append(f"L{tx(cx)} {ty(cy)}")
                if not _has_next_number(d, pos):
                    break
        elif upper == "H":
            while True:
                x, pos = _consume_number(d, pos)
                if is_rel:
                    x += cx
                cx = x
                out.append(f"H{tx(cx)}")
                if not _has_next_number(d, pos):
                    break
        elif upper == "V":
            while True:
                y, pos = _consume_number(d, pos)
                if is_rel:
                    y += cy
                cy = y
                out.append(f"V{ty(cy)}")
                if not _has_next_number(d, pos):
                    break
        elif upper == "C":
            while True:
                x1, pos = _consume_number(d, pos)
                y1, pos = _consume_number(d, pos)
                x2, pos = _consume_number(d, pos)
                y2, pos = _consume_number(d, pos)
                x, pos = _consume_number(d, pos)
                y, pos = _consume_number(d, pos)
                if is_rel:
                    x1 += cx
                    y1 += cy
                    x2 += cx
                    y2 += cy
                    x += cx
                    y += cy
                cx, cy = x, y
                out.append(
                    f"C{tx(x1)} {ty(y1)} {tx(x2)} {ty(y2)} {tx(cx)} {ty(cy)}"
                )
                if not _has_next_number(d, pos):
                    break
        elif upper == "S":
            while True:
                x2, pos = _consume_number(d, pos)
                y2, pos = _consume_number(d, pos)
                x, pos = _consume_number(d, pos)
                y, pos = _consume_number(d, pos)
                if is_rel:
                    x2 += cx
                    y2 += cy
                    x += cx
                    y += cy
                cx, cy = x, y
                out.append(f"S{tx(x2)} {ty(y2)} {tx(cx)} {ty(cy)}")
                if not _has_next_number(d, pos):
                    break
        elif upper == "Q":
            while True:
                x1, pos = _consume_number(d, pos)
                y1, pos = _consume_number(d, pos)
                x, pos = _consume_number(d, pos)
                y, pos = _consume_number(d, pos)
                if is_rel:
                    x1 += cx
                    y1 += cy
                    x += cx
                    y += cy
                cx, cy = x, y
                out.append(f"Q{tx(x1)} {ty(y1)} {tx(cx)} {ty(cy)}")
                if not _has_next_number(d, pos):
                    break
        elif upper == "T":
            while True:
                x, pos = _consume_number(d, pos)
                y, pos = _consume_number(d, pos)
                if is_rel:
                    x += cx
                    y += cy
                cx, cy = x, y
                out.append(f"T{tx(cx)} {ty(cy)}")
                if not _has_next_number(d, pos):
                    break
        elif upper == "A":
            while True:
                rx, pos = _consume_number(d, pos)
                ry, pos = _consume_number(d, pos)
                rot, pos = _consume_number(d, pos)
                large_arc, pos = _consume_flag(d, pos)
                sweep, pos = _consume_flag(d, pos)
                x, pos = _consume_number(d, pos)
                y, pos = _consume_number(d, pos)
                if is_rel:
                    x += cx
                    y += cy
                cx, cy = x, y
                out.append(
                    f"A{ts(rx)} {ts(ry)} {fmt_num(rot)} {large_arc} {sweep} {tx(cx)} {ty(cy)}"
                )
                if not _has_next_number(d, pos):
                    break
        else:
            raise ValueError(f"Unsupported SVG path command {cmd!r} in {d!r}")

    return " ".join(out)


def shape_element_to_path(elem: ET.Element) -> str | None:
    tag = strip_ns(elem.tag)
    if tag == "path":
        d = elem.attrib.get("d", "").strip()
        return d or None
    if tag == "line":
        x1 = float(elem.attrib.get("x1", "0"))
        y1 = float(elem.attrib.get("y1", "0"))
        x2 = float(elem.attrib.get("x2", "0"))
        y2 = float(elem.attrib.get("y2", "0"))
        return f"M{x1} {y1} L{x2} {y2}"
    if tag == "rect":
        x = float(elem.attrib.get("x", "0"))
        y = float(elem.attrib.get("y", "0"))
        w = float(elem.attrib.get("width", "0"))
        h = float(elem.attrib.get("height", "0"))
        rx_raw = elem.attrib.get("rx")
        ry_raw = elem.attrib.get("ry")
        rx = float(rx_raw) if rx_raw is not None else (float(ry_raw) if ry_raw is not None else 0.0)
        ry = float(ry_raw) if ry_raw is not None else rx
        rx = min(rx, w / 2.0)
        ry = min(ry, h / 2.0)
        if rx <= 0 and ry <= 0:
            return f"M{x} {y} H{x + w} V{y + h} H{x} Z"
        return (
            f"M{x + rx} {y} "
            f"H{x + w - rx} "
            f"A{rx} {ry} 0 0 1 {x + w} {y + ry} "
            f"V{y + h - ry} "
            f"A{rx} {ry} 0 0 1 {x + w - rx} {y + h} "
            f"H{x + rx} "
            f"A{rx} {ry} 0 0 1 {x} {y + h - ry} "
            f"V{y + ry} "
            f"A{rx} {ry} 0 0 1 {x + rx} {y} Z"
        )
    if tag == "circle":
        cx = float(elem.attrib.get("cx", "0"))
        cy = float(elem.attrib.get("cy", "0"))
        r = float(elem.attrib.get("r", "0"))
        return (
            f"M{cx - r} {cy} "
            f"A{r} {r} 0 1 0 {cx + r} {cy} "
            f"A{r} {r} 0 1 0 {cx - r} {cy} Z"
        )
    if tag in ("polyline", "polygon"):
        raw_pts = elem.attrib.get("points", "").strip()
        nums = [float(x) for x in re.split(r"[\s,]+", raw_pts) if x]
        if len(nums) < 4 or len(nums) % 2 != 0:
            return None
        segs = [f"M{nums[0]} {nums[1]}"]
        for i in range(2, len(nums), 2):
            segs.append(f"L{nums[i]} {nums[i + 1]}")
        if tag == "polygon":
            segs.append("Z")
        return " ".join(segs)
    return None


def extract_fill_rule(elem: ET.Element, inherited: str) -> str:
    attr = elem.attrib.get("fill-rule", "").strip().lower()
    if attr in ("evenodd", "nonzero"):
        return attr
    style = elem.attrib.get("style", "")
    if style:
        m = re.search(r"fill-rule\s*:\s*(evenodd|nonzero)", style, re.IGNORECASE)
        if m:
            return m.group(1).lower()
    return inherited


def _parse_opacity_value(raw: str | None) -> float | None:
    if not raw:
        return None
    raw = raw.strip()
    try:
        val = float(raw[:-1]) / 100.0 if raw.endswith("%") else float(raw)
    except ValueError:
        return None
    return max(0.0, min(1.0, val))


def _normalize_opacity(value: float) -> float:
    rounded = round(max(0.0, min(1.0, value)), 3)
    return 1.0 if abs(rounded - 1.0) < 1e-6 else rounded


def extract_fill_opacity(elem: ET.Element, inherited: float) -> float:
    opacity = inherited
    elem_opacity = _parse_opacity_value(elem.attrib.get("opacity"))
    fill_opacity = _parse_opacity_value(elem.attrib.get("fill-opacity"))
    style = elem.attrib.get("style", "")
    if style:
        m_op = re.search(r"(?:^|;)\s*opacity\s*:\s*([0-9.]+%?)", style, re.IGNORECASE)
        if m_op:
            parsed = _parse_opacity_value(m_op.group(1))
            if parsed is not None:
                elem_opacity = parsed
        m_fo = re.search(r"(?:^|;)\s*fill-opacity\s*:\s*([0-9.]+%?)", style, re.IGNORECASE)
        if m_fo:
            parsed = _parse_opacity_value(m_fo.group(1))
            if parsed is not None:
                fill_opacity = parsed
    if elem_opacity is not None:
        opacity *= elem_opacity
    if fill_opacity is not None:
        opacity *= fill_opacity
    return _normalize_opacity(opacity)


def iter_shape_elements(
    elem: ET.Element,
    inherited_fill_rule: str = "nonzero",
    inherited_fill_opacity: float = 1.0,
) -> Iterable[tuple[ET.Element, str, float]]:
    current_rule = extract_fill_rule(elem, inherited_fill_rule)
    current_opacity = extract_fill_opacity(elem, inherited_fill_opacity)
    for child in elem:
        tag = strip_ns(child.tag)
        if tag in ("defs", "title", "desc", "metadata"):
            continue
        if tag == "g":
            yield from iter_shape_elements(child, current_rule, current_opacity)
        else:
            yield (
                child,
                extract_fill_rule(child, current_rule),
                extract_fill_opacity(child, current_opacity),
            )


def normalize_monochrome_svg(icon_id: str, svg_text: str, rel_path: str) -> NormalizedIcon:
    root = ET.fromstring(svg_text)
    vb_x, vb_y, vb_w, vb_h = parse_viewbox(root)
    if vb_w <= 0 or vb_h <= 0:
        raise ValueError(f"Invalid viewBox for {icon_id}: {(vb_x, vb_y, vb_w, vb_h)}")

    scale = VIEWBOX_SIZE / max(vb_w, vb_h)
    offset_x = (VIEWBOX_SIZE - vb_w * scale) / 2.0 - vb_x * scale
    offset_y = (VIEWBOX_SIZE - vb_h * scale) / 2.0 - vb_y * scale

    root_fill = root.attrib.get("fill", "").strip().lower()
    root_stroke = root.attrib.get("stroke", "").strip().lower()
    is_stroke = root_fill == "none" and bool(root_stroke) and root_stroke != "none"
    stroke_width_raw = parse_length(root.attrib.get("stroke-width")) or 2.0

    stroke_parts: list[str] = []
    fill_groups: list[tuple[str, float, list[str]]] = []
    for elem, elem_fill_rule, elem_fill_opacity in iter_shape_elements(root):
        elem_fill = elem.attrib.get("fill", "").strip().lower()
        elem_stroke = elem.attrib.get("stroke", "").strip().lower()
        if elem_fill == "none" and not is_stroke and not elem_stroke:
            # Skip transparent bounding-box helper paths like <path fill="none" d="M0 0h24v24H0z"/>.
            continue
        if elem_fill == "none" and elem_stroke and elem_stroke != "none":
            is_stroke = True
            elem_sw = parse_length(elem.attrib.get("stroke-width"))
            if elem_sw is not None:
                stroke_width_raw = elem_sw

        raw_d = shape_element_to_path(elem)
        if raw_d:
            transformed = transform_path_data(raw_d, scale, offset_x, offset_y)
            if is_stroke:
                stroke_parts.append(transformed)
            else:
                if (
                    fill_groups
                    and fill_groups[-1][0] == elem_fill_rule
                    and abs(fill_groups[-1][1] - elem_fill_opacity) < 1e-6
                ):
                    fill_groups[-1][2].append(transformed)
                else:
                    fill_groups.append((elem_fill_rule, elem_fill_opacity, [transformed]))

    if is_stroke:
        if not stroke_parts:
            raise ValueError(f"No drawable vector paths found for monochrome icon '{icon_id}'")
        return NormalizedIcon(
            icon_id=icon_id,
            mode="monochrome_stroke",
            fill_layers=(),
            stroke_path=" ".join(stroke_parts),
            stroke_width=round(stroke_width_raw * scale, 3),
            source_rel_path=rel_path,
            raw_svg=svg_text.strip(),
        )

    if not fill_groups:
        raise ValueError(f"No drawable vector paths found for monochrome icon '{icon_id}'")

    fill_layers = tuple((rule, opacity, " ".join(parts)) for rule, opacity, parts in fill_groups)
    return NormalizedIcon(
        icon_id=icon_id,
        mode="monochrome_fill",
        fill_layers=fill_layers,
        stroke_path=None,
        stroke_width=0.0,
        source_rel_path=rel_path,
        raw_svg=svg_text.strip(),
    )


def load_icons() -> list[NormalizedIcon]:
    with MANIFEST_PATH.open("rb") as f:
        manifest = tomllib.load(f)

    icons_table = manifest.get("icons", {})
    results: list[NormalizedIcon] = []

    for icon_id in sorted(icons_table.keys()):
        entry = icons_table[icon_id]
        source = entry["source"]
        mode = entry.get("mode", "monochrome")

        if source == "material":
            fill = bool(entry.get("fill", False))
            fname = f"{entry['name']}_filled.svg" if fill else f"{entry['name']}.svg"
            svg_path = MATERIAL_DIR / fname
            rel_path = f"material/{fname}"
        elif source == "custom":
            rel_path = entry["file"]
            svg_path = ICONS_ROOT / rel_path
        else:
            raise ValueError(f"Unknown icon source '{source}' for '{icon_id}'")

        if not svg_path.exists():
            raise FileNotFoundError(
                f"Missing SVG for '{icon_id}': {svg_path.relative_to(REPO_ROOT)}. "
                f"Run 'python3 tools/icon-gen/sync_material.py' first."
            )

        svg_text = svg_path.read_text(encoding="utf-8")
        if mode == "monochrome":
            results.append(normalize_monochrome_svg(icon_id, svg_text, rel_path))
        elif mode == "multicolor":
            results.append(
                NormalizedIcon(
                    icon_id=icon_id,
                    mode="multicolor",
                    fill_layers=(),
                    stroke_path=None,
                    stroke_width=0.0,
                    source_rel_path=rel_path,
                    raw_svg=svg_text.strip(),
                )
            )
        else:
            raise ValueError(f"Unsupported mode '{mode}' for '{icon_id}'")

    return results


def escape_swift_string(value: str) -> str:
    return (
        value.replace("\\", "\\\\")
        .replace('"', '\\"')
        .replace("\n", "\\n")
        .replace("\r", "")
    )


def escape_csharp_string(value: str) -> str:
    return (
        value.replace("\\", "\\\\")
        .replace('"', '\\"')
        .replace("\n", "\\n")
        .replace("\r", "")
    )


def generate_macos_swift(icons: list[NormalizedIcon]) -> str:
    lines: list[str] = [
        "// GENERATED FILE — DO NOT EDIT MANUALLY.",
        "// Source: assets/icons/manifest.toml",
        "// Regenerate: python3 tools/icon-gen/generate.py",
        "",
        "import CoreGraphics",
        "import Foundation",
        "",
        "public struct CrossPasteIconFillLayer: Equatable, Sendable {",
        "    public let pathData: String",
        "    public let evenOdd: Bool",
        "    public let opacity: Double",
        "",
        "    public init(pathData: String, evenOdd: Bool, opacity: Double = 1.0) {",
        "        self.pathData = pathData",
        "        self.evenOdd = evenOdd",
        "        self.opacity = opacity",
        "    }",
        "}",
        "",
        "public enum CrossPasteIconRenderMode: Equatable, Sendable {",
        "    case monochromeFill(layers: [CrossPasteIconFillLayer])",
        "    case monochromeStroke(pathData: String, strokeWidth: CGFloat)",
        "    case multicolor(svgMarkup: String)",
        "}",
        "",
        "public enum CrossPasteIcon: String, CaseIterable, Sendable {",
    ]

    for icon in icons:
        case_name = swift_identifier(icon.icon_id)
        lines.append(f'    case {case_name} = "{icon.icon_id}"')

    lines.extend(
        [
            "",
            "    public var renderMode: CrossPasteIconRenderMode {",
            "        switch self {",
        ]
    )

    for icon in icons:
        case_name = swift_identifier(icon.icon_id)
        if icon.mode == "monochrome_fill":
            layer_exprs = []
            for rule, opacity, d in icon.fill_layers:
                eo = "true" if rule == "evenodd" else "false"
                if abs(opacity - 1.0) < 1e-6:
                    layer_exprs.append(
                        f'CrossPasteIconFillLayer(pathData: "{escape_swift_string(d)}", evenOdd: {eo})'
                    )
                else:
                    layer_exprs.append(
                        f'CrossPasteIconFillLayer(pathData: "{escape_swift_string(d)}", evenOdd: {eo}, opacity: {fmt_num(opacity)})'
                    )
            lines.append(
                f'        case .{case_name}: return .monochromeFill(layers: [{", ".join(layer_exprs)}])'
            )
        elif icon.mode == "monochrome_stroke":
            escaped = escape_swift_string(icon.stroke_path or "")
            lines.append(
                f'        case .{case_name}: return .monochromeStroke(pathData: "{escaped}", strokeWidth: {fmt_num(icon.stroke_width)})'
            )
        else:
            escaped = escape_swift_string(icon.raw_svg)
            lines.append(
                f'        case .{case_name}: return .multicolor(svgMarkup: "{escaped}")'
            )

    lines.extend(
        [
            "        }",
            "    }",
            "}",
            "",
        ]
    )
    return "\n".join(lines)


def generate_windows_csharp(icons: list[NormalizedIcon]) -> str:
    lines: list[str] = [
        "// <auto-generated />",
        "// GENERATED FILE — DO NOT EDIT MANUALLY.",
        "// Source: assets/icons/manifest.toml",
        "// Regenerate: python3 tools/icon-gen/generate.py",
        "",
        "#nullable enable",
        "",
        "using System;",
        "",
        "namespace CrossPaste.Windows.Icons;",
        "",
        "public enum CrossPasteIconMode",
        "{",
        "    MonochromeFill,",
        "    MonochromeStroke,",
        "    Multicolor,",
        "}",
        "",
        "public readonly record struct CrossPasteIconSpec(",
        "    string Id,",
        "    CrossPasteIconMode Mode,",
        "    string[]? FillPaths,",
        "    string? StrokePath,",
        "    double StrokeWidth,",
        "    string? AssetRelativePath,",
        "    double[]? FillOpacities = null);",
        "",
        "public enum CrossPasteIcon",
        "{",
    ]

    for icon in icons:
        lines.append(f"    {to_pascal_case(icon.icon_id)},")

    lines.extend(
        [
            "}",
            "",
            "public static class CrossPasteIconCatalog",
            "{",
            "    public static CrossPasteIconSpec Get(CrossPasteIcon icon) => icon switch",
            "    {",
        ]
    )

    for icon in icons:
        enum_name = to_pascal_case(icon.icon_id)
        if icon.mode == "monochrome_fill":
            # WinUI Geometry path markup defaults to EvenOdd (F0); prefix every layer with F0/F1 explicitly.
            layer_literals = [
                f'"{escape_csharp_string(("F0 " if rule == "evenodd" else "F1 ") + d)}"'
                for rule, _opacity, d in icon.fill_layers
            ]
            has_opacity = any(abs(opacity - 1.0) >= 1e-6 for _rule, opacity, _d in icon.fill_layers)
            if has_opacity:
                opacity_literals = ", ".join(
                    fmt_num(opacity) for _rule, opacity, _d in icon.fill_layers
                )
                lines.append(
                    f'        CrossPasteIcon.{enum_name} => new("{icon.icon_id}", CrossPasteIconMode.MonochromeFill, new[] {{ {", ".join(layer_literals)} }}, null, 0.0, null, new double[] {{ {opacity_literals} }}),'
                )
            else:
                lines.append(
                    f'        CrossPasteIcon.{enum_name} => new("{icon.icon_id}", CrossPasteIconMode.MonochromeFill, new[] {{ {", ".join(layer_literals)} }}, null, 0.0, null),'
                )
        elif icon.mode == "monochrome_stroke":
            escaped = escape_csharp_string(icon.stroke_path or "")
            lines.append(
                f'        CrossPasteIcon.{enum_name} => new("{icon.icon_id}", CrossPasteIconMode.MonochromeStroke, null, "{escaped}", {fmt_num(icon.stroke_width)}, null),'
            )
        else:
            asset_file = Path(icon.source_rel_path).name
            lines.append(
                f'        CrossPasteIcon.{enum_name} => new("{icon.icon_id}", CrossPasteIconMode.Multicolor, null, null, 0.0, "Assets/Icons/{asset_file}"),'
            )

    lines.extend(
        [
            "        _ => throw new ArgumentOutOfRangeException(nameof(icon), icon, null),",
            "    };",
            "}",
            "",
        ]
    )
    return "\n".join(lines)


def linux_icon_name(icon: NormalizedIcon) -> str:
    kebab = to_kebab_case(icon.icon_id)
    if icon.mode in ("monochrome_fill", "monochrome_stroke"):
        return f"cp-{kebab}-symbolic"
    return f"cp-{kebab}"


def render_linux_svg(icon: NormalizedIcon) -> str:
    if icon.mode == "monochrome_fill":
        parts = []
        for rule, opacity, d in icon.fill_layers:
            opacity_attr = f' fill-opacity="{fmt_num(opacity)}"' if abs(opacity - 1.0) >= 1e-6 else ""
            parts.append(f'<path fill="#000000"{opacity_attr} fill-rule="{rule}" d="{d}"/>')
        paths = "".join(parts)
        return (
            f'<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24">'
            f"{paths}"
            f"</svg>\n"
        )
    if icon.mode == "monochrome_stroke":
        # GTK4 symbolic SVG loading injects a stylesheet with `fill: ... !important`,
        # which overrides the presentation attribute `fill="none"` and turns closed
        # stroked shapes (e.g. `cp-custom-mail-symbolic.svg`) into solid rectangles.
        # Inline `style="fill:none !important"` wins the CSS cascade while keeping
        # `stroke="#000000"` dynamically recolored by GTK4 symbolic icon tinting.
        return (
            f'<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24">'
            f'<path fill="none" style="fill:none !important" stroke="#000000" '
            f'stroke-width="{fmt_num(icon.stroke_width)}" '
            f'stroke-linecap="round" stroke-linejoin="round" d="{icon.stroke_path}"/>'
            f"</svg>\n"
        )
    return icon.raw_svg + "\n"


def generate_linux_rs(icons: list[NormalizedIcon]) -> str:
    lines: list[str] = [
        "// GENERATED FILE — DO NOT EDIT MANUALLY.",
        "// Source: assets/icons/manifest.toml",
        "// Regenerate: python3 tools/icon-gen/generate.py",
        "",
        "#[allow(dead_code)]",
        "#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]",
        "pub enum CrossPasteIcon {",
    ]

    for icon in icons:
        lines.append(f"    {to_pascal_case(icon.icon_id)},")

    lines.extend(
        [
            "}",
            "",
            "#[allow(dead_code)]",
            "impl CrossPasteIcon {",
            "    pub const ALL: &'static [CrossPasteIcon] = &[",
        ]
    )

    for icon in icons:
        lines.append(f"        Self::{to_pascal_case(icon.icon_id)},")

    lines.extend(
        [
            "    ];",
            "",
            "    pub const fn id(self) -> &'static str {",
            "        match self {",
        ]
    )

    for icon in icons:
        lines.append(f'            Self::{to_pascal_case(icon.icon_id)} => "{icon.icon_id}",')

    lines.extend(
        [
            "        }",
            "    }",
            "",
            "    pub const fn icon_name(self) -> &'static str {",
            "        match self {",
        ]
    )

    for icon in icons:
        lines.append(
            f'            Self::{to_pascal_case(icon.icon_id)} => "{linux_icon_name(icon)}",'
        )

    lines.extend(
        [
            "        }",
            "    }",
            "",
            "    pub const fn is_symbolic(self) -> bool {",
            "        match self {",
        ]
    )

    for icon in icons:
        sym = "true" if icon.mode != "multicolor" else "false"
        lines.append(f"            Self::{to_pascal_case(icon.icon_id)} => {sym},")

    lines.extend(
        [
            "        }",
            "    }",
            "",
            "    pub const fn svg_bytes(self) -> &'static [u8] {",
            "        match self {",
        ]
    )

    for icon in icons:
        fname = f"{linux_icon_name(icon)}.svg"
        variant = to_pascal_case(icon.icon_id)
        macro_call = f'include_bytes!("../data/icons/hicolor/scalable/actions/{fname}")'
        if len(f"                {macro_call}") <= 100:
            lines.append(f"            Self::{variant} => {{")
            lines.append(f"                {macro_call}")
            lines.append("            }")
        else:
            lines.append(f"            Self::{variant} => include_bytes!(")
            lines.append(f'                "../data/icons/hicolor/scalable/actions/{fname}"')
            lines.append("            ),")

    lines.extend(
        [
            "        }",
            "    }",
            "}",
            "",
        ]
    )
    return "\n".join(lines)


def write_or_check(expected_files: dict[Path, str], check: bool) -> int:
    drifted: list[str] = []

    # Check for stale Linux icon SVGs.
    if LINUX_ICONS_DIR.exists():
        expected_linux = {p for p in expected_files if p.parent == LINUX_ICONS_DIR}
        for existing in sorted(LINUX_ICONS_DIR.glob("cp-*.svg")):
            if existing not in expected_linux:
                if check:
                    drifted.append(f"stale file: {existing.relative_to(REPO_ROOT)}")
                else:
                    existing.unlink()

    for path, content in sorted(expected_files.items()):
        if check:
            if not path.exists() or path.read_text(encoding="utf-8") != content:
                drifted.append(str(path.relative_to(REPO_ROOT)))
        else:
            path.parent.mkdir(parents=True, exist_ok=True)
            if not path.exists() or path.read_text(encoding="utf-8") != content:
                path.write_text(content, encoding="utf-8")

    if check and drifted:
        print("Generated icon files are out of date:", file=sys.stderr)
        for item in drifted:
            print(f"  - {item}", file=sys.stderr)
        print("Run 'python3 tools/icon-gen/generate.py' to update them.", file=sys.stderr)
        return 1

    if check:
        print(f"All {len(expected_files)} generated icon outputs are up to date.")
    else:
        print(f"Generated {len(expected_files)} icon outputs successfully.")
    return 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="Generate cross-platform icon code and SVG assets")
    parser.add_argument(
        "--check",
        action="store_true",
        help="Verify generated files match current assets/icons without modifying them",
    )
    args = parser.parse_args(argv)

    icons = load_icons()
    expected: dict[Path, str] = {
        MACOS_OUT: generate_macos_swift(icons),
        WINDOWS_OUT: generate_windows_csharp(icons),
        LINUX_RS_OUT: generate_linux_rs(icons),
    }

    for icon in icons:
        svg_name = f"{linux_icon_name(icon)}.svg"
        expected[LINUX_ICONS_DIR / svg_name] = render_linux_svg(icon)

    return write_or_check(expected, check=args.check)


if __name__ == "__main__":
    raise SystemExit(main())
