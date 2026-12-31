#!/usr/bin/env python3
"""Unit tests for CrossPaste size anti-regression gates, dataset seeding, and runtime perf tools."""

from __future__ import annotations

import contextlib
import io
import json
import sqlite3
import sys
import tempfile
import unittest
from pathlib import Path

PERF_DIR = Path(__file__).resolve().parent
if str(PERF_DIR) not in sys.path:
    sys.path.insert(0, str(PERF_DIR))

import binary_size_report as bsr  # noqa: E402
import runtime_benchmark as rb  # noqa: E402
import seed_history as sh  # noqa: E402

MIB = 1024 * 1024
KIB = 1024


class ArtifactNormalizationTests(unittest.TestCase):
    def test_normalize_release_package_keys_across_versions(self) -> None:
        cases = {
            "CrossPaste-3.0.1-macos-arm64.dmg": "macos-arm64-dmg",
            "CrossPaste-3.2.0-macos-universal.zip": "macos-universal-zip",
            "crosspaste_3.0.1-1_arm64.deb": "linux-arm64-deb",
            "crosspaste_3.1.0-42_amd64.deb": "linux-x86_64-deb",
            "crosspaste-3.0.1-1.aarch64.rpm": "linux-arm64-rpm",
            "crosspaste-3.0.1-1.x86_64.rpm": "linux-x86_64-rpm",
            "crosspaste-3.0.1-linux-arm64.AppImage": "linux-arm64-appimage",
            "crosspaste-3.0.1-linux-x86_64.tar.gz": "linux-x86_64-tar.gz",
            "CrossPaste-3.0.1-windows-x64-setup.exe": "windows-x64-setup",
            "crosspaste-3.0.1-1-windows-amd64.zip": "windows-x64-zip",
            "crosspaste-3.0.1-store.x64.msix": "windows-x64-msix",
            "crosspaste-3.0.1-store.msixbundle": "windows-store-msixbundle",
            "/tmp/target/release/crosspaste": "crosspaste",
            "/tmp/target/release/libcrosspaste_ffi.dylib": "libcrosspaste_ffi.dylib",
        }
        for raw, expected in cases.items():
            self.assertEqual(bsr.normalize_artifact_key(raw), expected, raw)

    def test_archive_vs_native_classification(self) -> None:
        self.assertTrue(bsr.is_archive_artifact(Path("CrossPaste-3.0.1-macos-arm64.dmg")))
        self.assertTrue(bsr.is_archive_artifact(Path("CrossPaste-3.0.1-windows-x64-setup.exe")))
        self.assertFalse(bsr.is_native_inspectable_binary(Path("libcrosspaste_ffi.a")))
        self.assertTrue(bsr.is_native_inspectable_binary(Path("crosspaste")))
        self.assertTrue(bsr.is_native_inspectable_binary(Path("libcrosspaste_ffi.dylib")))
        self.assertTrue(bsr.is_native_inspectable_binary(Path("CrossPaste.exe")))


class BaselineDiffGateTests(unittest.TestCase):
    @staticmethod
    def _report(items: list[tuple[str, int, int | None]]) -> dict:
        return {
            "platform": "darwin",
            "binaries": [
                {
                    "path": path,
                    "artifact_key": bsr.normalize_artifact_key(path),
                    "raw_bytes": raw,
                    "stripped_bytes": stripped,
                    "gzip6_bytes": None,
                }
                for path, raw, stripped in items
            ],
        }

    def test_noise_below_floor_never_fails(self) -> None:
        base = self._report([("crosspaste", 2 * MIB, 1700 * KIB)])
        cur = self._report([("crosspaste", 2 * MIB, 1750 * KIB)])  # +50 KiB < 64 KiB floor
        res = bsr.evaluate_baseline_diff(
            cur, base, max_pct_increase=1.0, max_bytes_increase=100 * KIB, min_delta_bytes=64 * KIB
        )
        self.assertTrue(res["passed"])
        self.assertEqual(res["rows"][0]["status"], "PASS")

    def test_thin_cli_percentage_regression_caught_even_under_1mib(self) -> None:
        base = self._report([("crosspaste", 2 * MIB, int(1.64 * MIB))])
        cur = self._report([("crosspaste", 3 * MIB, int(2.05 * MIB))])  # +420 KiB (+25%)
        res = bsr.evaluate_baseline_diff(
            cur, base, max_pct_increase=5.0, max_bytes_increase=1 * MIB, threshold_mode="any"
        )
        self.assertFalse(res["passed"])
        self.assertEqual(res["rows"][0]["status"], "FAIL")

    def test_large_installer_absolute_mib_regression_caught_under_5pct(self) -> None:
        base = self._report([("CrossPaste-3.0.1-windows-x64-setup.exe", 42 * MIB, None)])
        cur = self._report([("CrossPaste-3.0.2-windows-x64-setup.exe", int(43.5 * MIB), None)])
        res = bsr.evaluate_baseline_diff(
            cur, base, max_pct_increase=5.0, max_bytes_increase=1 * MIB, threshold_mode="any"
        )
        self.assertFalse(res["passed"])
        self.assertEqual(res["rows"][0]["artifact"], "windows-x64-setup")
        self.assertEqual(res["rows"][0]["status"], "FAIL")

    def test_threshold_mode_both_requires_pct_and_abs(self) -> None:
        base = self._report([("CrossPaste-3.0.1-windows-x64-setup.exe", 42 * MIB, None)])
        cur = self._report([("CrossPaste-3.0.2-windows-x64-setup.exe", int(43.5 * MIB), None)])  # +3.57%, +1.5 MiB
        res = bsr.evaluate_baseline_diff(
            cur, base, max_pct_increase=5.0, max_bytes_increase=1 * MIB, threshold_mode="both"
        )
        self.assertTrue(res["passed"])
        self.assertEqual(res["rows"][0]["status"], "WARN")

    def test_require_all_baseline_flags_missing_artifacts(self) -> None:
        base = self._report([
            ("crosspaste", 2 * MIB, int(1.64 * MIB)),
            ("CrossPaste-3.0.1-macos-arm64.dmg", 11 * MIB, None),
        ])
        cur = self._report([("crosspaste", 2 * MIB, int(1.64 * MIB))])
        res = bsr.evaluate_baseline_diff(cur, base, require_all_baseline=True)
        self.assertFalse(res["passed"])
        self.assertTrue(any("macos-arm64-dmg" in msg for msg in res["failures"]))


class BudgetAndDependencyGuardTests(unittest.TestCase):
    def test_budget_gate_detects_warn_and_fail_ceilings(self) -> None:
        budget = {
            "profiles": {
                "test-prof": {
                    "crosspaste": {
                        "metric": "stripped_bytes",
                        "baseline_bytes": int(1.64 * MIB),
                        "warn_bytes": 2 * MIB,
                        "max_bytes": int(2.5 * MIB),
                    },
                    "macos-arm64-dmg": {
                        "metric": "raw_bytes",
                        "baseline_bytes": 11 * MIB,
                        "warn_bytes": 12 * MIB,
                        "max_bytes": 13 * MIB,
                    },
                }
            }
        }
        report = {
            "binaries": [
                {
                    "path": "target/release/crosspaste",
                    "artifact_key": "crosspaste",
                    "raw_bytes": 4 * MIB,
                    "stripped_bytes": int(2.2 * MIB),
                },
                {
                    "path": "dist/CrossPaste-3.0.2-macos-arm64.dmg",
                    "artifact_key": "macos-arm64-dmg",
                    "raw_bytes": int(13.5 * MIB),
                    "stripped_bytes": None,
                },
            ]
        }
        res = bsr.evaluate_budget(report, budget, profile="test-prof", check_symbols=False)
        self.assertFalse(res["passed"])
        statuses = {row["artifact"]: row["status"] for row in res["rows"]}
        self.assertEqual(statuses["crosspaste"], "WARN")
        self.assertEqual(statuses["macos-arm64-dmg"], "FAIL")

        md = bsr.format_gate_table(res, markdown=True)
        self.assertIn("| `crosspaste` |", md)
        self.assertIn("**FAIL**", md)

    def test_scan_symbol_violations_catches_relinked_crates_and_mangled_rust_paths(self) -> None:
        budget = json.loads((PERF_DIR / "size_budgets.json").read_text(encoding="utf-8"))
        thin_patterns = budget["profiles"]["linux-arm64"]["crosspaste"]["forbidden_symbol_patterns"]
        fake_nm = "\n".join([
            "0000000100001000 T _crosspaste_cli_main",
            "0000000100002000 T __ZN14crosspaste_app7startup17h1234E",
            "0000000100003000 T _BrotliDecoderDecompress",
            "0000000100004000 R __ZN13icu_segmenter4lstm10MODEL_DATAE",
            "0000000100005000 R _RNvNtCsAb12_13icu_segmenter4lstm6WEIGHT",
        ])
        violations = bsr.scan_symbol_violations(
            fake_nm,
            forbidden_crates=["crosspaste_app", "brotli", "zopfli"],
            forbidden_patterns=thin_patterns,
        )
        self.assertTrue(any("crosspaste_app" in v for v in violations))
        self.assertTrue(any("brotli" in v for v in violations))
        self.assertTrue(any("icu_segmenter::lstm" in v for v in violations), violations)
        self.assertTrue(any("crosspaste_app::" in v for v in violations), violations)

        # Clean mangled symbols (including unrelated prefixes) must not false-positive.
        clean_nm = "\n".join([
            "0000000100001000 T __ZN23crosspaste_cli_protocol3api4initE",
            "0000000100002000 R __ZN13icu_segmenter10dictionary4THAI17h0000E",
        ])
        clean_violations = bsr.scan_symbol_violations(
            clean_nm,
            forbidden_crates=[],
            forbidden_patterns=thin_patterns,
        )
        self.assertEqual(clean_violations, [])

    def test_dependency_guards_detect_thin_cli_leak_lstm_and_rlib(self) -> None:
        guards = json.loads((PERF_DIR / "size_budgets.json").read_text(encoding="utf-8"))[
            "dependency_guards"
        ]
        # Clean synthetic metadata
        clean_ws = {
            "packages": [
                {"id": "p-app", "name": "crosspaste-app", "targets": [{"kind": ["lib"], "crate_types": ["lib"]}]},
                {"id": "p-core", "name": "crosspaste-core", "targets": [{"kind": ["lib"], "crate_types": ["lib"]}]},
                {"id": "p-ffi", "name": "crosspaste-ffi", "targets": [{"kind": ["staticlib", "cdylib"], "crate_types": ["staticlib", "cdylib"]}]},
                {"id": "p-icu", "name": "icu_segmenter", "targets": []},
                {"id": "p-req", "name": "reqwest", "targets": []},
            ],
            "resolve": {
                "nodes": [
                    {"id": "p-app", "features": [], "deps": [{"pkg": "p-core", "dep_kinds": [{"kind": None}]}, {"pkg": "p-req", "dep_kinds": [{"kind": None}]}]},
                    {"id": "p-core", "features": [], "deps": [{"pkg": "p-icu", "dep_kinds": [{"kind": None}]}]},
                    {"id": "p-ffi", "features": [], "deps": [{"pkg": "p-app", "dep_kinds": [{"kind": None}]}]},
                    {"id": "p-icu", "features": ["compiled_data"], "deps": []},
                    {"id": "p-req", "features": ["gzip", "deflate"], "deps": []},
                ]
            },
        }
        clean_thin = {
            "packages": [
                {"id": "p-cli", "name": "crosspaste-cli", "targets": []},
                {"id": "p-proto", "name": "crosspaste-cli-protocol", "targets": []},
            ],
            "resolve": {
                "nodes": [
                    {"id": "p-cli", "features": [], "deps": [{"pkg": "p-proto", "dep_kinds": [{"kind": None}]}]},
                    {"id": "p-proto", "features": [], "deps": []},
                ]
            },
        }
        ok = bsr.evaluate_dependency_guards(clean_ws, clean_thin, guards)
        self.assertTrue(ok["passed"], ok)

        # Introduce 3 regressions: thin CLI links crosspaste-app, icu_segmenter enables lstm, ffi adds rlib
        bad_ws = json.loads(json.dumps(clean_ws))
        bad_ws["packages"][2]["targets"][0]["crate_types"].append("rlib")
        bad_ws["resolve"]["nodes"][3]["features"].append("lstm")
        bad_thin = json.loads(json.dumps(clean_thin))
        bad_thin["packages"].append({"id": "p-app", "name": "crosspaste-app", "targets": []})
        bad_thin["resolve"]["nodes"][0]["deps"].append({"pkg": "p-app", "dep_kinds": [{"kind": None}]})
        bad_thin["resolve"]["nodes"].append({"id": "p-app", "features": [], "deps": []})

        bad = bsr.evaluate_dependency_guards(bad_ws, bad_thin, guards)
        self.assertFalse(bad["passed"])
        self.assertEqual(len(bad["failures"]), 3)

    def test_cli_offline_baseline_exit_codes_and_warn_only(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)
            base_path = tmp_path / "base.json"
            cur_path = tmp_path / "cur.json"
            base_path.write_text(
                json.dumps({"binaries": [{"path": "crosspaste", "raw_bytes": 2 * MIB, "stripped_bytes": int(1.6 * MIB)}]}),
                encoding="utf-8",
            )
            cur_path.write_text(
                json.dumps({"binaries": [{"path": "crosspaste", "raw_bytes": 4 * MIB, "stripped_bytes": int(2.5 * MIB)}]}),
                encoding="utf-8",
            )
            with contextlib.redirect_stdout(io.StringIO()):
                rc_fail = bsr.main(["--input", str(cur_path), "--baseline", str(base_path), "--json"])
                rc_warn = bsr.main(["--input", str(cur_path), "--baseline", str(base_path), "--warn-only", "--json"])
            self.assertEqual(rc_fail, 2)
            self.assertEqual(rc_warn, 0)

    def test_checked_in_size_budgets_json_is_valid(self) -> None:
        doc = json.loads((PERF_DIR / "size_budgets.json").read_text(encoding="utf-8"))
        self.assertEqual(doc["schema_version"], 1)
        for profile in ("macos-arm64", "linux-arm64", "linux-x86_64", "windows-x64"):
            self.assertIn(profile, doc["profiles"])
            for key, rule in doc["profiles"][profile].items():
                self.assertLessEqual(rule["baseline_bytes"], rule["warn_bytes"], f"{profile}:{key}")
                self.assertLessEqual(rule["warn_bytes"], rule["max_bytes"], f"{profile}:{key}")


class SeedHistoryAndRuntimeBenchTests(unittest.TestCase):
    def test_seed_history_empty_and_mixed_with_valid_pngs_and_fts5(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            tmp_path = Path(tmp)

            empty_dir = tmp_path / "empty"
            empty_info = sh.seed_user_data_dir(empty_dir, count=0)
            self.assertEqual(empty_info["count"], 0)
            conn = sqlite3.connect(str(empty_dir / "data" / "crosspaste.db"))
            self.assertEqual(conn.execute("PRAGMA user_version").fetchone()[0], 9)
            self.assertEqual(conn.execute("SELECT COUNT(*) FROM PasteDataEntity").fetchone()[0], 0)
            conn.close()

            mixed_dir = tmp_path / "mixed"
            info = sh.seed_user_data_dir(mixed_dir, count=60, image_ratio=0.15, image_width=96, image_height=64)
            self.assertEqual(info["count"], 60)
            self.assertGreater(info["counts_by_type"]["image"], 0)
            self.assertGreater(info["counts_by_type"]["text"], 0)
            self.assertGreater(info["counts_by_type"]["url"], 0)
            self.assertGreater(info["counts_by_type"]["color"], 0)

            conn = sqlite3.connect(str(mixed_dir / "data" / "crosspaste.db"))
            fts_hits = conn.execute(
                "SELECT COUNT(*) FROM PasteDataEntityFts WHERE PasteDataEntityFts MATCH 'perf_alpha'"
            ).fetchone()[0]
            self.assertGreater(fts_hits, 0)

            # Verify every image paste points to a real, spec-valid PNG file on disk
            img_rows = conn.execute(
                "SELECT pasteAppearItem FROM PasteDataEntity WHERE pasteType = 4"
            ).fetchall()
            conn.close()
            self.assertEqual(len(img_rows), info["counts_by_type"]["image"])
            for (raw_item,) in img_rows:
                item = json.loads(raw_item)
                rel = item["relativePathList"][0]
                img_file = mixed_dir / "images" / rel
                self.assertTrue(img_file.is_file(), f"missing image file {img_file}")
                data = img_file.read_bytes()
                self.assertTrue(data.startswith(b"\x89PNG\r\n\x1a\n"))
                self.assertTrue(data.endswith(b"IEND\xaeB`\x82"))

    def test_seed_refuses_non_empty_user_directory_without_sentinel(self) -> None:
        with tempfile.TemporaryDirectory() as tmp:
            user_dir = Path(tmp) / "real-user-data"
            (user_dir / "data").mkdir(parents=True)
            (user_dir / ".metadata").write_text('{"appInstanceId": "real-device-id"}\n', encoding="utf-8")
            db_path = user_dir / "data" / "crosspaste.db"
            conn = sqlite3.connect(str(db_path))
            conn.execute("CREATE TABLE UserSentinel (id INTEGER PRIMARY KEY)")
            conn.execute("INSERT INTO UserSentinel VALUES (42)")
            conn.commit()
            conn.close()

            with self.assertRaises(ValueError):
                sh.seed_user_data_dir(user_dir, count=10)

            # Verify existing user identity and SQLite data remain completely untouched.
            self.assertIn("real-device-id", (user_dir / ".metadata").read_text(encoding="utf-8"))
            conn = sqlite3.connect(str(db_path))
            self.assertEqual(conn.execute("SELECT id FROM UserSentinel").fetchone()[0], 42)
            conn.close()

            # A verified benchmark directory (with sentinel) can be safely re-seeded.
            bench_dir = Path(tmp) / "bench-dir"
            sh.seed_user_data_dir(bench_dir, count=5)
            self.assertTrue(sh.is_verified_benchmark_dir(bench_dir))
            sh.seed_user_data_dir(bench_dir, count=8)
            conn = sqlite3.connect(str(bench_dir / "data" / "crosspaste.db"))
            self.assertEqual(conn.execute("SELECT COUNT(*) FROM PasteDataEntity").fetchone()[0], 8)
            conn.close()

    def test_benchmark_config_matches_v2_schema_and_disables_clipboard_listening(self) -> None:
        schema_path = PERF_DIR.parents[1] / "crates" / "crosspaste-app" / "schemas" / "config.v2.schema.json"
        schema = json.loads(schema_path.read_text(encoding="utf-8"))
        schema_props = schema["properties"]
        cfg = sh.build_benchmark_config()

        self.assertEqual(cfg["schemaVersion"], 2)
        self.assertFalse(cfg["pasteboard"]["listening"])
        self.assertIn("desktop", cfg)
        self.assertNotIn("window", cfg)
        self.assertFalse(cfg["desktop"]["enableSearchWindowAnimation"])

        for section, value in cfg.items():
            self.assertIn(section, schema_props, f"unknown top-level config key '{section}'")
            if isinstance(value, dict) and "properties" in schema_props[section]:
                sub_props = schema_props[section]["properties"]
                for sub_key in value:
                    self.assertIn(sub_key, sub_props, f"unknown key '{section}.{sub_key}'")

    def test_windows_memory_mapping_keeps_private_working_set_distinct_from_commit(self) -> None:
        ex2 = rb.build_windows_memory_sample(
            working_set_bytes=120 * MIB,
            peak_working_set_bytes=150 * MIB,
            private_commit_bytes=200 * MIB,
            private_working_set_bytes=65 * MIB,
        )
        self.assertEqual(ex2["rss_bytes"], 120 * MIB)
        self.assertEqual(ex2["private_footprint_bytes"], 65 * MIB)
        self.assertEqual(ex2["private_commit_bytes"], 200 * MIB)

        ex_fallback = rb.build_windows_memory_sample(
            working_set_bytes=120 * MIB,
            peak_working_set_bytes=150 * MIB,
            private_commit_bytes=200 * MIB,
            private_working_set_bytes=None,
        )
        self.assertIsNone(ex_fallback["private_footprint_bytes"])
        self.assertEqual(ex_fallback["private_commit_bytes"], 200 * MIB)
        summary = rb.summarize_memory_phase([ex_fallback])
        self.assertIsNone(summary["private_mib_median"])
        self.assertEqual(summary["private_commit_mib_median"], 200.0)

    def test_session_validation_and_regression_fail_on_errors_or_missing_metrics(self) -> None:
        broken_session = {
            "startup": {"service_ready_ms": 300.0, "tray_host_ready_ms": 320.0},
            "search_open": {"open_ms": 50.0},
            "scroll": None,
            "search_filter": None,
            "search_close": None,
            "scenario_errors": [{"event": "scenario_error", "message": "boom"}],
            "scenario_completed": False,
        }
        errs = rb.validate_session_completeness(
            broken_session,
            enable_perf_scenario=True,
            skip_open=False,
            scroll_cards=1000,
            query="perf_alpha",
            idle_ms=1000,
            premature_exit_code=None,
        )
        self.assertTrue(any("scenario_error" in e for e in errs))
        self.assertTrue(any("scroll_complete" in e for e in errs))
        self.assertTrue(any("search_filter_complete" in e for e in errs))
        self.assertTrue(any("search_closed" in e for e in errs))

        base = {
            "scenarios": {
                "large": {
                    "cold_startup": {"service_ready_ms": {"median": 300.0}},
                    "memory_phases": {
                        "idle": {"private_mib_median": 30.0},
                        "scroll": {"private_mib_peak": 70.0},
                    },
                    "scroll": {"avg_fps": 60.0},
                }
            }
        }
        incomplete_current = {
            "scenarios": {
                "large": {
                    "valid": False,
                    "validation_errors": ["missing scroll_complete"],
                    "cold_startup": {"service_ready_ms": {"median": 295.0}},
                    "memory_phases": {"idle": {"private_mib_median": 30.0}},
                    "scroll": None,
                }
            }
        }
        reg = rb.evaluate_runtime_regression(incomplete_current, base)
        self.assertFalse(reg["passed"])
        self.assertTrue(any("missing in current report" in f for f in reg["failures"]))

        # Invalid baseline (valid=False) and empty baseline must both be rejected.
        invalid_base_reg = rb.evaluate_runtime_regression(base, incomplete_current)
        self.assertFalse(invalid_base_reg["passed"])
        self.assertTrue(any("baseline scenario 'large' is invalid" in f for f in invalid_base_reg["failures"]))

        empty_base_reg = rb.evaluate_runtime_regression(base, {"scenarios": {}})
        self.assertFalse(empty_base_reg["passed"])
        self.assertTrue(any("no comparable metrics" in f for f in empty_base_reg["failures"]))

    def test_linux_proc_parsers_and_perf_event_parser(self) -> None:
        rollup = """55c8-7ffd ---p 00000000 00:00 0 [rollup]
Rss:               84200 kB
Pss:               51300 kB
Private_Clean:      4200 kB
Private_Dirty:     38800 kB
"""
        parsed = rb.parse_linux_smaps_rollup(rollup)
        assert parsed is not None
        self.assertEqual(parsed["rss_bytes"], 84200 * 1024)
        self.assertEqual(parsed["pss_bytes"], 51300 * 1024)
        self.assertEqual(parsed["private_footprint_bytes"], (4200 + 38800) * 1024)

        status = "Name:\tcrosspaste-linux\nVmHWM:\t90000 kB\nVmRSS:\t72000 kB\nRssAnon:\t40000 kB\n"
        st = rb.parse_linux_proc_status(status)
        assert st is not None
        self.assertEqual(st["rss_bytes"], 72000 * 1024)
        self.assertEqual(st["private_footprint_bytes"], 40000 * 1024)
        self.assertEqual(st["peak_rss_bytes"], 90000 * 1024)

        ev = rb.parse_perf_json_line('  CROSSPASTE_PERF_JSON:{"event":"scroll_complete","avg_fps":59.8}')
        self.assertEqual(ev, {"event": "scroll_complete", "avg_fps": 59.8})
        self.assertIsNone(rb.parse_perf_json_line("normal stderr log line"))

    def test_memory_phase_summary_and_runtime_regression_evaluator(self) -> None:
        samples = [
            {"rss_bytes": 40 * MIB, "private_footprint_bytes": 25 * MIB},
            {"rss_bytes": 42 * MIB, "private_footprint_bytes": 26 * MIB},
            {"rss_bytes": 48 * MIB, "private_footprint_bytes": 30 * MIB},
            {"rss_bytes": 41 * MIB, "private_footprint_bytes": 26 * MIB},
            {"rss_bytes": 41 * MIB, "private_footprint_bytes": 26 * MIB},
        ]
        summary = rb.summarize_memory_phase(samples)
        self.assertEqual(summary["rss_mib_peak"], 48.0)
        self.assertEqual(summary["private_mib_median"], 26.0)

        base = {
            "scenarios": {
                "large": {
                    "cold_startup": {"service_ready_ms": {"median": 300.0}},
                    "memory_phases": {
                        "idle": {"private_mib_median": 30.0},
                        "scroll": {"private_mib_peak": 70.0},
                    },
                    "scroll": {"avg_fps": 60.0},
                }
            }
        }
        regressed = {
            "scenarios": {
                "large": {
                    "cold_startup": {"service_ready_ms": {"median": 420.0}},  # +40% > 20%
                    "memory_phases": {
                        "idle": {"private_mib_median": 31.0},  # +3.3% ok
                        "scroll": {"private_mib_peak": 95.0},  # +35.7% > 15%
                    },
                    "scroll": {"avg_fps": 42.0},  # 70% < 85%
                }
            }
        }
        res = rb.evaluate_runtime_regression(regressed, base)
        self.assertFalse(res["passed"])
        self.assertEqual(len(res["failures"]), 3)


if __name__ == "__main__":
    unittest.main()
