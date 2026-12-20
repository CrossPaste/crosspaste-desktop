#!/usr/bin/env python3
"""Unit tests for tools/icon-gen/generate.py and sync_material.py."""

from __future__ import annotations

import importlib.util
import sys
import unittest
from pathlib import Path

TOOL_DIR = Path(__file__).resolve().parent


def _load_module(name: str, filename: str):
    spec = importlib.util.spec_from_file_location(name, TOOL_DIR / filename)
    assert spec is not None and spec.loader is not None
    mod = importlib.util.module_from_spec(spec)
    sys.modules[name] = mod
    spec.loader.exec_module(mod)
    return mod


gen = _load_module("icon_generate", "generate.py")
sync = _load_module("icon_sync", "sync_material.py")


class IconGeneratorTests(unittest.TestCase):
    def test_material_negative_viewbox_normalization(self) -> None:
        svg = (
            '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 -960 960 960">'
            '<path d="M240-240h480v-480H240v480Z"/>'
            "</svg>"
        )
        icon = gen.normalize_monochrome_svg("box", svg, "material/box.svg")
        self.assertEqual(icon.mode, "monochrome_fill")
        self.assertEqual(icon.fill_layers, (("nonzero", 1.0, "M6 18 H18 V6 H6 V18 Z"),))

    def test_non_square_viewbox_centers_preserving_aspect_ratio(self) -> None:
        svg = (
            '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 12 24">'
            '<path d="M0 0 H12 V24 H0 Z"/>'
            "</svg>"
        )
        icon = gen.normalize_monochrome_svg("tall", svg, "custom/tall.svg")
        self.assertEqual(icon.fill_layers, (("nonzero", 1.0, "M6 0 H18 V24 H6 Z"),))

    def test_compact_arc_flags_without_spaces(self) -> None:
        svg = (
            '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" '
            'fill="none" stroke="currentColor" stroke-width="2">'
            '<path d="M9 9a3 3 0 015.5 1"/>'
            "</svg>"
        )
        icon = gen.normalize_monochrome_svg("arc", svg, "custom/arc.svg")
        self.assertEqual(icon.mode, "monochrome_stroke")
        self.assertEqual(icon.stroke_width, 2.0)
        self.assertEqual(icon.stroke_path, "M9 9 A3 3 0 0 1 14.5 10")

    def test_basic_shapes_converted_to_paths(self) -> None:
        svg = (
            '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" '
            'fill="none" stroke="currentColor" stroke-width="2">'
            '<circle cx="12" cy="12" r="10"/>'
            '<line x1="12" y1="8" x2="12" y2="16"/>'
            "</svg>"
        )
        icon = gen.normalize_monochrome_svg("combo", svg, "custom/combo.svg")
        self.assertEqual(icon.mode, "monochrome_stroke")
        self.assertIn("A10 10 0 1 0 22 12", icon.stroke_path or "")
        self.assertIn("M12 8 L12 16", icon.stroke_path or "")

    def test_fill_rule_preservation_and_mixed_rule_grouping(self) -> None:
        even_odd_svg = (
            '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">'
            '<path fill-rule="evenodd" d="M2 2h20v20H2Z M8 8h8v8H8Z"/>'
            "</svg>"
        )
        icon = gen.normalize_monochrome_svg("eo", even_odd_svg, "custom/eo.svg")
        self.assertEqual(len(icon.fill_layers), 1)
        self.assertEqual(icon.fill_layers[0][0], "evenodd")

        mixed_svg = (
            '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">'
            '<path fill-rule="evenodd" d="M2 2h8v8H2Z"/>'
            '<path fill-rule="nonzero" d="M12 12h8v8h-8Z"/>'
            "</svg>"
        )
        mixed = gen.normalize_monochrome_svg("mixed", mixed_svg, "custom/mixed.svg")
        self.assertEqual([rule for rule, _, _ in mixed.fill_layers], ["evenodd", "nonzero"])

    def test_fill_opacity_preservation_and_layer_splitting(self) -> None:
        svg = (
            '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24">'
            '<path fill-opacity="0.55" d="M2 2h8v8H2Z"/>'
            '<path fill-rule="evenodd" d="M12 12h8v8h-8Z"/>'
            "</svg>"
        )
        icon = gen.normalize_monochrome_svg("duo", svg, "custom/duo.svg")
        self.assertEqual(
            [(rule, opacity) for rule, opacity, _ in icon.fill_layers],
            [("nonzero", 0.55), ("evenodd", 1.0)],
        )

    def test_generated_platform_fill_rules_match_source(self) -> None:
        swift_text = gen.MACOS_OUT.read_text(encoding="utf-8")
        self.assertRegex(swift_text, r"case \.deviceIpad:.*evenOdd: true")
        self.assertRegex(swift_text, r"case \.deviceIphone:.*evenOdd: true")
        self.assertRegex(swift_text, r"case \.deviceIphoneDuo:.*evenOdd: false, opacity: 0\.55.*evenOdd: true")
        self.assertRegex(swift_text, r"case \.deviceHarmony:.*evenOdd: true.*evenOdd: false")
        self.assertRegex(swift_text, r"case \.linkOff:.*evenOdd: false")
        self.assertRegex(swift_text, r"case \.power:.*evenOdd: false")

        cs_text = gen.WINDOWS_OUT.read_text(encoding="utf-8")
        self.assertRegex(cs_text, r'CrossPasteIcon\.DeviceIpad => new\("device_ipad", CrossPasteIconMode\.MonochromeFill, new\[\] \{ "F0 ')
        self.assertRegex(cs_text, r'CrossPasteIcon\.DeviceIphoneDuo => new\("device_iphone_duo", CrossPasteIconMode\.MonochromeFill, new\[\] \{ "F1 .*", "F0 .*" \}, null, 0\.0, null, new double\[\] \{ 0\.55, 1 \}\)')
        self.assertRegex(cs_text, r'CrossPasteIcon\.DeviceHarmony => new\("device_harmony", CrossPasteIconMode\.MonochromeFill, new\[\] \{ "F0 .*", "F1 ')
        self.assertRegex(cs_text, r'CrossPasteIcon\.LinkOff => new\("link_off", CrossPasteIconMode\.MonochromeFill, new\[\] \{ "F1 ')
        self.assertRegex(cs_text, r'CrossPasteIcon\.Power => new\("power", CrossPasteIconMode\.MonochromeFill, new\[\] \{ "F1 ')

        ipad_linux = (gen.LINUX_ICONS_DIR / "cp-device-ipad-symbolic.svg").read_text(encoding="utf-8")
        self.assertIn('fill-rule="evenodd"', ipad_linux)
        duo_linux = (gen.LINUX_ICONS_DIR / "cp-device-iphone-duo-symbolic.svg").read_text(encoding="utf-8")
        self.assertIn('fill-opacity="0.55"', duo_linux)
        self.assertIn('fill-rule="evenodd"', duo_linux)
        harmony_linux = (gen.LINUX_ICONS_DIR / "cp-device-harmony-symbolic.svg").read_text(encoding="utf-8")
        self.assertIn('fill-rule="evenodd"', harmony_linux)
        self.assertIn('fill-rule="nonzero"', harmony_linux)
        power_linux = (gen.LINUX_ICONS_DIR / "cp-power-symbolic.svg").read_text(encoding="utf-8")
        self.assertIn('fill-rule="nonzero"', power_linux)
        mail_linux = (gen.LINUX_ICONS_DIR / "cp-custom-mail-symbolic.svg").read_text(encoding="utf-8")
        self.assertIn('fill="none" style="fill:none !important" stroke="#000000"', mail_linux)

    def test_manifest_and_generated_outputs_are_in_sync(self) -> None:
        self.assertEqual(sync.main(["--verify"]), 0)
        self.assertEqual(gen.main(["--check"]), 0)


if __name__ == "__main__":
    unittest.main()
