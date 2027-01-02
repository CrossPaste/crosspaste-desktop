#!/usr/bin/env python3
"""Cross-platform runtime performance benchmark for CrossPaste Desktop (macOS, Linux, Windows).

Measures:
1. Cold startup latency:
   - Process spawn -> CLI endpoint file (`cli-endpoint.json`)
   - Process spawn -> `/cli/status` HTTP 200 readiness (service ready)
   - Process spawn -> GUI host/tray ready (`host_ready` perf event or `Host running` log)
   - First Search Window open -> first composited frame (`search_opened`)
2. Resident memory (RSS & Private Footprint / PSS / Private Working Set):
   - Empty history (0 items) & Large history (default 3,000 items with real PNG images)
   - Startup ready, 30s idle steady-state & peak, active Search Window, scroll peak,
     search filter, and post-close settled reclamation
3. Long-list horizontal scrolling (1,000+ cards):
   - Display-synced FPS, p50/p95/p99/max frame times, dropped frames (>20 ms / >33.34 ms),
     active/recycled virtualized card counts, and peak memory during scroll.

Zero external dependencies (Python 3 stdlib only).
"""

from __future__ import annotations

import argparse
import ctypes
import http.client
import json
import os
import platform
import shutil
import signal
import socket
import statistics
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path
from typing import Any

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))

from seed_history import (  # noqa: E402
    DEFAULT_APP_INSTANCE_ID,
    assert_safe_benchmark_dir,
    seed_user_data_dir,
)

PERF_JSON_PREFIX = "CROSSPASTE_PERF_JSON:"
MIB = 1024 * 1024


# ---------------------------------------------------------------------------
# Cross-platform process memory sampling (stdlib + ctypes / procfs)
# ---------------------------------------------------------------------------


if sys.platform == "darwin":

    class _RusageInfoV4(ctypes.Structure):
        _fields_ = [
            ("ri_uuid", ctypes.c_uint8 * 16),
            ("ri_user_time", ctypes.c_uint64),
            ("ri_system_time", ctypes.c_uint64),
            ("ri_pkg_idle_wkups", ctypes.c_uint64),
            ("ri_interrupt_wkups", ctypes.c_uint64),
            ("ri_pageins", ctypes.c_uint64),
            ("ri_wired_size", ctypes.c_uint64),
            ("ri_resident_size", ctypes.c_uint64),
            ("ri_phys_footprint", ctypes.c_uint64),
            ("ri_proc_start_abstime", ctypes.c_uint64),
            ("ri_proc_exit_abstime", ctypes.c_uint64),
            ("ri_child_user_time", ctypes.c_uint64),
            ("ri_child_system_time", ctypes.c_uint64),
            ("ri_child_pkg_idle_wkups", ctypes.c_uint64),
            ("ri_child_interrupt_wkups", ctypes.c_uint64),
            ("ri_child_pageins", ctypes.c_uint64),
            ("ri_child_elapsed_abstime", ctypes.c_uint64),
            ("ri_diskio_bytesread", ctypes.c_uint64),
            ("ri_diskio_byteswritten", ctypes.c_uint64),
            ("ri_cpu_time_qos_default", ctypes.c_uint64),
            ("ri_cpu_time_qos_maintenance", ctypes.c_uint64),
            ("ri_cpu_time_qos_background", ctypes.c_uint64),
            ("ri_cpu_time_qos_utility", ctypes.c_uint64),
            ("ri_cpu_time_qos_legacy", ctypes.c_uint64),
            ("ri_cpu_time_qos_user_initiated", ctypes.c_uint64),
            ("ri_cpu_time_qos_user_interactive", ctypes.c_uint64),
            ("ri_billed_system_time", ctypes.c_uint64),
            ("ri_serviced_system_time", ctypes.c_uint64),
            ("ri_logical_writes", ctypes.c_uint64),
            ("ri_lifetime_max_phys_footprint", ctypes.c_uint64),
            ("ri_instructions", ctypes.c_uint64),
            ("ri_cycles", ctypes.c_uint64),
            ("ri_billed_energy", ctypes.c_uint64),
            ("ri_serviced_energy", ctypes.c_uint64),
            ("ri_interval_max_phys_footprint", ctypes.c_uint64),
            ("ri_runnable_time", ctypes.c_uint64),
        ]

    _LIBSYSTEM = ctypes.CDLL("/usr/lib/libSystem.B.dylib")
    _LIBSYSTEM.proc_pid_rusage.argtypes = [ctypes.c_int, ctypes.c_int, ctypes.c_void_p]
    _LIBSYSTEM.proc_pid_rusage.restype = ctypes.c_int
    _RUSAGE_INFO_V4 = 4


elif sys.platform == "win32":

    class _ProcessMemoryCountersEx(ctypes.Structure):
        _fields_ = [
            ("cb", ctypes.c_uint32),
            ("PageFaultCount", ctypes.c_uint32),
            ("PeakWorkingSetSize", ctypes.c_size_t),
            ("WorkingSetSize", ctypes.c_size_t),
            ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
            ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
            ("PagefileUsage", ctypes.c_size_t),
            ("PeakPagefileUsage", ctypes.c_size_t),
            ("PrivateUsage", ctypes.c_size_t),
        ]

    class _ProcessMemoryCountersEx2(ctypes.Structure):
        _fields_ = [
            ("cb", ctypes.c_uint32),
            ("PageFaultCount", ctypes.c_uint32),
            ("PeakWorkingSetSize", ctypes.c_size_t),
            ("WorkingSetSize", ctypes.c_size_t),
            ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPagedPoolUsage", ctypes.c_size_t),
            ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
            ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
            ("PagefileUsage", ctypes.c_size_t),
            ("PeakPagefileUsage", ctypes.c_size_t),
            ("PrivateUsage", ctypes.c_size_t),
            ("PrivateWorkingSetSize", ctypes.c_size_t),
            ("SharedCommitUsage", ctypes.c_uint64),
        ]

    _KERNEL32 = ctypes.windll.kernel32  # type: ignore[attr-defined]
    _PSAPI = ctypes.windll.psapi  # type: ignore[attr-defined]
    _PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
    _PROCESS_VM_READ = 0x0010


def build_windows_memory_sample(
    *,
    working_set_bytes: int,
    peak_working_set_bytes: int,
    private_commit_bytes: int,
    private_working_set_bytes: int | None,
) -> dict[str, int | None]:
    """Map Win32 memory counters without conflating commit charge (`PrivateUsage`) with private RSS."""
    return {
        "rss_bytes": int(working_set_bytes),
        "private_footprint_bytes": (
            int(private_working_set_bytes) if private_working_set_bytes is not None else None
        ),
        "private_commit_bytes": int(private_commit_bytes),
        "peak_rss_bytes": int(peak_working_set_bytes),
    }


def parse_linux_smaps_rollup(text: str) -> dict[str, int] | None:
    """Parse `/proc/<pid>/smaps_rollup` into bytes (`rss_bytes`, `pss_bytes`, `private_footprint_bytes`)."""
    kv_kb: dict[str, int] = {}
    for line in text.splitlines():
        if ":" not in line:
            continue
        key, rest = line.split(":", 1)
        parts = rest.strip().split()
        if parts and parts[0].isdigit():
            kv_kb[key.strip()] = int(parts[0])
    if "Rss" not in kv_kb:
        return None
    rss_b = kv_kb["Rss"] * 1024
    pss_b = kv_kb.get("Pss", kv_kb["Rss"]) * 1024
    priv_clean = kv_kb.get("Private_Clean", 0)
    priv_dirty = kv_kb.get("Private_Dirty", 0)
    priv_huge = kv_kb.get("Private_Hugetlb", 0)
    private_b = (priv_clean + priv_dirty + priv_huge) * 1024
    return {
        "rss_bytes": rss_b,
        "pss_bytes": pss_b,
        "private_footprint_bytes": private_b if private_b > 0 else pss_b,
    }


def parse_linux_proc_status(text: str) -> dict[str, int] | None:
    """Fallback parser for `/proc/<pid>/status` (`VmRSS`, `RssAnon`, `VmHWM`)."""
    kv_kb: dict[str, int] = {}
    for line in text.splitlines():
        if ":" not in line:
            continue
        key, rest = line.split(":", 1)
        parts = rest.strip().split()
        if parts and parts[0].isdigit():
            kv_kb[key.strip()] = int(parts[0])
    if "VmRSS" not in kv_kb:
        return None
    rss_b = kv_kb["VmRSS"] * 1024
    anon_b = kv_kb.get("RssAnon", kv_kb["VmRSS"]) * 1024
    result = {
        "rss_bytes": rss_b,
        "private_footprint_bytes": anon_b,
    }
    if "VmHWM" in kv_kb:
        result["peak_rss_bytes"] = kv_kb["VmHWM"] * 1024
    return result


def sample_process_memory(pid: int) -> dict[str, int] | None:
    """Sample current resident and private memory footprint for `pid` in bytes."""
    if pid <= 0:
        return None

    if sys.platform == "darwin":
        info = _RusageInfoV4()
        rc = _LIBSYSTEM.proc_pid_rusage(pid, _RUSAGE_INFO_V4, ctypes.byref(info))
        if rc == 0:
            return {
                "rss_bytes": int(info.ri_resident_size),
                "private_footprint_bytes": int(info.ri_phys_footprint),
                "lifetime_max_footprint_bytes": int(info.ri_lifetime_max_phys_footprint),
            }
        return None

    if sys.platform.startswith("linux"):
        rollup_path = Path(f"/proc/{pid}/smaps_rollup")
        try:
            if rollup_path.is_file():
                parsed = parse_linux_smaps_rollup(rollup_path.read_text(encoding="utf-8"))
                if parsed is not None:
                    return parsed
        except OSError:
            pass
        status_path = Path(f"/proc/{pid}/status")
        try:
            if status_path.is_file():
                return parse_linux_proc_status(status_path.read_text(encoding="utf-8"))
        except OSError:
            return None
        return None

    if sys.platform == "win32":
        handle = _KERNEL32.OpenProcess(
            _PROCESS_QUERY_LIMITED_INFORMATION | _PROCESS_VM_READ,
            False,
            pid,
        )
        if not handle:
            return None
        try:
            counters_ex2 = _ProcessMemoryCountersEx2()
            counters_ex2.cb = ctypes.sizeof(counters_ex2)
            if _PSAPI.GetProcessMemoryInfo(handle, ctypes.byref(counters_ex2), counters_ex2.cb):
                return build_windows_memory_sample(
                    working_set_bytes=counters_ex2.WorkingSetSize,
                    peak_working_set_bytes=counters_ex2.PeakWorkingSetSize,
                    private_commit_bytes=counters_ex2.PrivateUsage,
                    private_working_set_bytes=counters_ex2.PrivateWorkingSetSize,
                )
            counters_ex = _ProcessMemoryCountersEx()
            counters_ex.cb = ctypes.sizeof(counters_ex)
            if _PSAPI.GetProcessMemoryInfo(handle, ctypes.byref(counters_ex), counters_ex.cb):
                return build_windows_memory_sample(
                    working_set_bytes=counters_ex.WorkingSetSize,
                    peak_working_set_bytes=counters_ex.PeakWorkingSetSize,
                    private_commit_bytes=counters_ex.PrivateUsage,
                    private_working_set_bytes=None,
                )
            return None
        finally:
            _KERNEL32.CloseHandle(handle)

    return None


# ---------------------------------------------------------------------------
# Cross-platform `/cli/status` HTTP probe (Unix domain socket + Windows TCP)
# ---------------------------------------------------------------------------


class _UnixHTTPConnection(http.client.HTTPConnection):
    def __init__(self, socket_path: str, timeout: float = 1.0) -> None:
        super().__init__("localhost", timeout=timeout)
        self._socket_path = socket_path

    def connect(self) -> None:
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(self.timeout)
        sock.connect(self._socket_path)
        self.sock = sock


def probe_cli_status(endpoint_file: Path, expected_pid: int | None = None, timeout: float = 1.0) -> dict[str, Any] | None:
    """Read `cli-endpoint.json` and call `GET /cli/status`; return parsed JSON on HTTP 200."""
    if not endpoint_file.is_file():
        return None
    try:
        endpoint = json.loads(endpoint_file.read_text(encoding="utf-8"))
    except (OSError, json.JSONDecodeError):
        return None

    if expected_pid is not None and endpoint.get("pid") != expected_pid:
        return None

    socket_path = str(endpoint.get("socketPath") or "").strip()
    if not socket_path:
        return None

    headers: dict[str, str] = {"Accept": "application/json"}
    auth_token = endpoint.get("authToken")
    if auth_token:
        headers["X-CrossPaste-Cli-Token"] = str(auth_token)

    conn: http.client.HTTPConnection | None = None
    try:
        if socket_path.startswith("tcp://"):
            host_port = socket_path[len("tcp://"):]
            host, port_str = host_port.rsplit(":", 1)
            conn = http.client.HTTPConnection(host, int(port_str), timeout=timeout)
        else:
            if not Path(socket_path).exists():
                return None
            conn = _UnixHTTPConnection(socket_path, timeout=timeout)
        conn.request("GET", "/cli/status", headers=headers)
        resp = conn.getresponse()
        body = resp.read()
        if resp.status != 200:
            return None
        return json.loads(body.decode("utf-8"))
    except (OSError, http.client.HTTPException, ValueError, json.JSONDecodeError):
        return None
    finally:
        if conn is not None:
            try:
                conn.close()
            except OSError:
                pass


# ---------------------------------------------------------------------------
# Perf event parsing and phase memory aggregation
# ---------------------------------------------------------------------------


def parse_perf_json_line(line: str) -> dict[str, Any] | None:
    idx = line.find(PERF_JSON_PREFIX)
    if idx < 0:
        return None
    raw = line[idx + len(PERF_JSON_PREFIX):].strip()
    if not raw:
        return None
    try:
        parsed = json.loads(raw)
        return parsed if isinstance(parsed, dict) else None
    except json.JSONDecodeError:
        return None


def summarize_memory_phase(samples: list[dict[str, Any]]) -> dict[str, Any]:
    if not samples:
        return {
            "sample_count": 0,
            "rss_mib_median": None,
            "rss_mib_end": None,
            "rss_mib_peak": None,
            "private_mib_median": None,
            "private_mib_end": None,
            "private_mib_peak": None,
        }
    rss_vals = [s["rss_bytes"] / MIB for s in samples if s.get("rss_bytes") is not None]
    priv_vals = [
        s["private_footprint_bytes"] / MIB
        for s in samples
        if s.get("private_footprint_bytes") is not None
    ]
    commit_vals = [
        s["private_commit_bytes"] / MIB
        for s in samples
        if s.get("private_commit_bytes") is not None
    ]
    pss_vals = [s["pss_bytes"] / MIB for s in samples if s.get("pss_bytes") is not None]
    # Use tail samples (last 5 samples or all if shorter) for steady-state median.
    tail_rss = rss_vals[-5:] if len(rss_vals) >= 5 else rss_vals
    tail_priv = priv_vals[-5:] if len(priv_vals) >= 5 else priv_vals
    summary: dict[str, Any] = {
        "sample_count": len(samples),
        "rss_mib_median": round(statistics.median(tail_rss), 2) if tail_rss else None,
        "rss_mib_end": round(rss_vals[-1], 2) if rss_vals else None,
        "rss_mib_peak": round(max(rss_vals), 2) if rss_vals else None,
        "private_mib_median": round(statistics.median(tail_priv), 2) if tail_priv else None,
        "private_mib_end": round(priv_vals[-1], 2) if priv_vals else None,
        "private_mib_peak": round(max(priv_vals), 2) if priv_vals else None,
    }
    if commit_vals:
        tail_commit = commit_vals[-5:] if len(commit_vals) >= 5 else commit_vals
        summary["private_commit_mib_median"] = round(statistics.median(tail_commit), 2)
        summary["private_commit_mib_peak"] = round(max(commit_vals), 2)
    if pss_vals:
        tail_pss = pss_vals[-5:] if len(pss_vals) >= 5 else pss_vals
        summary["pss_mib_median"] = round(statistics.median(tail_pss), 2)
        summary["pss_mib_peak"] = round(max(pss_vals), 2)
    return summary


def aggregate_numeric_samples(values: list[float]) -> dict[str, float] | None:
    if not values:
        return None
    ordered = sorted(values)
    p95_idx = min(len(ordered) - 1, int(round((len(ordered) - 1) * 0.95)))
    return {
        "runs": len(ordered),
        "min": round(ordered[0], 2),
        "median": round(statistics.median(ordered), 2),
        "p95": round(ordered[p95_idx], 2),
        "max": round(ordered[-1], 2),
    }


def validate_session_completeness(
    session: dict[str, Any],
    *,
    enable_perf_scenario: bool,
    skip_open: bool,
    scroll_cards: int,
    query: str,
    idle_ms: int,
    premature_exit_code: int | None = None,
) -> list[str]:
    """Validate that all requested benchmark phases completed cleanly with real measurements."""
    errors: list[str] = []
    if premature_exit_code is not None:
        errors.append(f"application exited prematurely with code {premature_exit_code}")

    scenario_errors = session.get("scenario_errors") or []
    for err in scenario_errors:
        msg = err.get("message") if isinstance(err, dict) else str(err)
        errors.append(f"in-app scenario_error: {msg}")

    startup = session.get("startup") or {}
    if startup.get("service_ready_ms") is None:
        errors.append("missing cold startup service_ready_ms")

    if enable_perf_scenario:
        if startup.get("tray_host_ready_ms") is None:
            errors.append("missing host_ready perf event")
        if not session.get("scenario_completed"):
            errors.append("perf scenario timed out before emitting scenario_complete")
        if not skip_open:
            if session.get("search_open") is None:
                errors.append("missing search_opened event")
            if scroll_cards > 0:
                scroll = session.get("scroll")
                if scroll is None:
                    errors.append("missing scroll_complete event for requested scroll_cards > 0")
                else:
                    if (scroll.get("frames") or 0) <= 0:
                        errors.append("scroll_complete recorded 0 frames")
                    if (scroll.get("cards_traversed") or 0) <= 0 or (scroll.get("distance_px") or 0) <= 0:
                        errors.append("scroll_complete recorded no horizontal scroll progress")
            if query and session.get("search_filter") is None:
                errors.append(f"missing search_filter_complete event for query '{query}'")
            if session.get("search_close") is None:
                errors.append("missing search_closed event")
    else:
        if idle_ms > 0 and not ((session.get("memory_phases") or {}).get("idle") or {}).get("sample_count"):
            errors.append("no idle memory samples collected in external-only mode")

    return errors


def evaluate_runtime_regression(
    current: dict[str, Any],
    baseline: dict[str, Any],
    *,
    max_startup_pct: float = 20.0,
    max_memory_pct: float = 15.0,
    min_fps_ratio: float = 0.85,
) -> dict[str, Any]:
    """Compare two runtime_benchmark JSON reports and fail on regressions or missing metrics."""
    failures: list[str] = []
    checks: list[dict[str, Any]] = []

    def _compare_upper(label: str, cur_v: float | None, base_v: float | None, max_pct: float) -> None:
        if base_v is None or base_v <= 0:
            return
        if cur_v is None:
            msg = f"{label}: missing in current report (baseline {base_v:.2f})"
            checks.append(
                {
                    "metric": label,
                    "baseline": round(base_v, 2),
                    "current": None,
                    "delta_pct": None,
                    "limit": f"+{max_pct:.1f}%",
                    "status": "FAIL",
                }
            )
            failures.append(msg)
            return
        delta_pct = ((cur_v - base_v) / base_v) * 100.0
        status = "FAIL" if delta_pct > max_pct else "PASS"
        entry = {
            "metric": label,
            "baseline": round(base_v, 2),
            "current": round(cur_v, 2),
            "delta_pct": round(delta_pct, 2),
            "limit": f"+{max_pct:.1f}%",
            "status": status,
        }
        checks.append(entry)
        if status == "FAIL":
            failures.append(f"{label}: {base_v:.2f} -> {cur_v:.2f} ({delta_pct:+.1f}% > +{max_pct:.1f}%)")

    def _compare_lower(label: str, cur_v: float | None, base_v: float | None, min_ratio: float) -> None:
        if base_v is None or base_v <= 0:
            return
        if cur_v is None:
            msg = f"{label}: missing in current report (baseline {base_v:.2f})"
            checks.append(
                {
                    "metric": label,
                    "baseline": round(base_v, 2),
                    "current": None,
                    "delta_pct": None,
                    "limit": f">={min_ratio * 100:.0f}%",
                    "status": "FAIL",
                }
            )
            failures.append(msg)
            return
        ratio = cur_v / base_v
        delta_pct = (ratio - 1.0) * 100.0
        status = "FAIL" if ratio < min_ratio else "PASS"
        entry = {
            "metric": label,
            "baseline": round(base_v, 2),
            "current": round(cur_v, 2),
            "delta_pct": round(delta_pct, 2),
            "limit": f">={min_ratio * 100:.0f}%",
            "status": status,
        }
        checks.append(entry)
        if status == "FAIL":
            failures.append(
                f"{label}: {base_v:.2f} -> {cur_v:.2f} ({delta_pct:+.1f}%, below {min_ratio * 100:.0f}% floor)"
            )

    base_scenarios = baseline.get("scenarios") or {}
    cur_scenarios = current.get("scenarios") or {}
    for scenario_key in ("empty", "large"):
        base_s = base_scenarios.get(scenario_key)
        if not base_s:
            continue
        if base_s.get("valid") is False:
            base_errs = base_s.get("validation_errors") or ["invalid baseline scenario"]
            failures.append(f"baseline scenario '{scenario_key}' is invalid: {'; '.join(base_errs)}")
            continue
        cur_s = cur_scenarios.get(scenario_key)
        if not cur_s:
            failures.append(f"scenario '{scenario_key}' missing from current report")
            continue
        if cur_s.get("valid") is False:
            val_errs = cur_s.get("validation_errors") or ["incomplete scenario"]
            failures.append(f"scenario '{scenario_key}' invalid: {'; '.join(val_errs)}")
        _compare_upper(
            f"{scenario_key}.cold_startup.service_ready_ms",
            (cur_s.get("cold_startup") or {}).get("service_ready_ms", {}).get("median"),
            (base_s.get("cold_startup") or {}).get("service_ready_ms", {}).get("median"),
            max_startup_pct,
        )
        _compare_upper(
            f"{scenario_key}.idle.private_mib_median",
            ((cur_s.get("memory_phases") or {}).get("idle") or {}).get("private_mib_median"),
            ((base_s.get("memory_phases") or {}).get("idle") or {}).get("private_mib_median"),
            max_memory_pct,
        )
        _compare_upper(
            f"{scenario_key}.scroll.private_mib_peak",
            ((cur_s.get("memory_phases") or {}).get("scroll") or {}).get("private_mib_peak"),
            ((base_s.get("memory_phases") or {}).get("scroll") or {}).get("private_mib_peak"),
            max_memory_pct,
        )
        _compare_lower(
            f"{scenario_key}.scroll.avg_fps",
            (cur_s.get("scroll") or {}).get("avg_fps"),
            (base_s.get("scroll") or {}).get("avg_fps"),
            min_fps_ratio,
        )

    if not checks and not failures:
        failures.append("no comparable metrics found between baseline and current report")

    return {
        "passed": len(failures) == 0,
        "failures": failures,
        "checks": checks,
    }


# ---------------------------------------------------------------------------
# Process execution and live measurement harness
# ---------------------------------------------------------------------------


def detect_default_app_binary(repo_root: Path) -> Path | None:
    if sys.platform == "darwin":
        candidates = [
            repo_root / "apps/macos/.build/release-arm64/CrossPaste.app/Contents/MacOS/CrossPaste",
            repo_root / "apps/macos/.build/release-universal/CrossPaste.app/Contents/MacOS/CrossPaste",
            repo_root / "apps/macos/.build/release/CrossPaste",
            repo_root / "apps/macos/.build/debug/CrossPaste",
        ]
    elif sys.platform.startswith("linux"):
        candidates = [
            repo_root / "target/release/crosspaste-linux",
            repo_root / "target-el9/release/crosspaste-linux",
            repo_root / "target/debug/crosspaste-linux",
            Path("/usr/lib/crosspaste/bin/crosspaste-linux"),
        ]
    elif sys.platform == "win32":
        candidates = [
            repo_root / "apps/windows/dist/nativeaot-win-x64/CrossPaste.exe",
            repo_root / "apps/windows/dist/selfcontained-win-x64/CrossPaste.exe",
        ]
    else:
        candidates = []
    return next((p for p in candidates if p.is_file()), None)


def _terminate_process(
    proc: subprocess.Popen[str],
    target_pid: int | None = None,
    timeout: float = 8.0,
) -> int | None:
    if proc.poll() is None:
        try:
            if sys.platform == "win32":
                proc.terminate()
            else:
                # Signal the actual app process first (important when wrapped by dbus-run-session)
                # so it runs graceful shutdown and releases app.lock cleanly.
                if target_pid and target_pid != proc.pid:
                    try:
                        os.kill(target_pid, signal.SIGTERM)
                    except OSError:
                        pass
                try:
                    os.killpg(proc.pid, signal.SIGTERM)
                except OSError:
                    proc.send_signal(signal.SIGTERM)
        except OSError:
            pass
        try:
            rc = proc.wait(timeout=timeout)
        except subprocess.TimeoutExpired:
            try:
                if sys.platform != "win32":
                    os.killpg(proc.pid, signal.SIGKILL)
                else:
                    proc.kill()
            except OSError:
                try:
                    proc.kill()
                except OSError:
                    pass
            try:
                rc = proc.wait(timeout=3.0)
            except subprocess.TimeoutExpired:
                rc = None
    else:
        rc = proc.returncode

    # Ensure wrapped child process (e.g. under dbus-run-session) has fully exited and released app.lock.
    if sys.platform != "win32" and target_pid and target_pid != proc.pid:
        deadline = time.perf_counter() + 4.0
        while time.perf_counter() < deadline:
            try:
                os.kill(target_pid, 0)
            except ProcessLookupError:
                break
            except OSError:
                break
            time.sleep(0.05)
        else:
            try:
                os.kill(target_pid, signal.SIGKILL)
            except OSError:
                pass
    return rc


class _SharedXvfbDisplay:
    """Manage a single Xvfb virtual display across all trials so Xvfb startup does not skew cold startup."""

    def __init__(self) -> None:
        self._proc: subprocess.Popen[bytes] | None = None
        self.display: str | None = None

    def start(self) -> str:
        xvfb_bin = shutil.which("Xvfb")
        if not xvfb_bin:
            raise RuntimeError("Xvfb binary not found in PATH; install xorg-x11-server-Xvfb / xvfb")
        for disp_num in range(88, 130):
            sock_path = Path(f"/tmp/.X11-unix/X{disp_num}")
            if sock_path.exists():
                continue
            display = f":{disp_num}"
            proc = subprocess.Popen(
                [xvfb_bin, display, "-screen", "0", "1920x1080x24", "-nolisten", "tcp"],
                stdout=subprocess.DEVNULL,
                stderr=subprocess.DEVNULL,
            )
            deadline = time.perf_counter() + 5.0
            while time.perf_counter() < deadline:
                if proc.poll() is not None:
                    break
                if sock_path.exists():
                    self._proc = proc
                    self.display = display
                    return display
                time.sleep(0.05)
            try:
                proc.terminate()
                proc.wait(timeout=2.0)
            except OSError:
                pass
        raise RuntimeError("failed to start shared Xvfb display")

    def stop(self) -> None:
        if self._proc is not None:
            try:
                self._proc.terminate()
                self._proc.wait(timeout=3.0)
            except (OSError, subprocess.TimeoutExpired):
                try:
                    self._proc.kill()
                except OSError:
                    pass
            self._proc = None


def _build_launch_command(
    app_binary: Path,
    *,
    use_xvfb_wrapper: bool,
    use_dbus_run_session: bool,
) -> tuple[list[str], bool]:
    """Return `(command, wrapped_child_pid)` where wrapped_child_pid means `cli-endpoint.json` pid is authoritative."""
    base_cmd = [str(app_binary), "--minimize"]
    if not sys.platform.startswith("linux"):
        return base_cmd, False

    cmd = list(base_cmd)
    wrapped = False
    if use_dbus_run_session and shutil.which("dbus-run-session"):
        cmd = ["dbus-run-session", "--", *cmd]
        wrapped = True
    if use_xvfb_wrapper and shutil.which("xvfb-run"):
        cmd = ["xvfb-run", "-a", "-s", "-screen 0 1920x1080x24", *cmd]
        wrapped = True
    return cmd, wrapped


def run_single_session(
    app_binary: Path,
    user_data_dir: Path,
    *,
    idle_ms: int,
    scroll_cards: int,
    step_px: float,
    max_scroll_ms: int,
    query: str,
    settle_ms: int,
    skip_open: bool,
    startup_timeout_s: float = 30.0,
    sample_interval_s: float = 0.5,
    use_xvfb: bool = False,
    xvfb_display: str | None = None,
    use_dbus_run_session: bool = False,
    enable_perf_scenario: bool = True,
) -> dict[str, Any]:
    endpoint_file = user_data_dir / "cli-endpoint.json"
    log_file = user_data_dir / "logs" / "crosspaste.log"
    endpoint_file.unlink(missing_ok=True)
    log_offset = log_file.stat().st_size if log_file.is_file() else 0

    env = os.environ.copy()
    env["CROSSPASTE_USER_DATA_DIR"] = str(user_data_dir)
    env["CROSSPASTE_DISABLE_AUTO_START_SYNC"] = "1"
    if xvfb_display:
        env["DISPLAY"] = xvfb_display
        env.pop("WAYLAND_DISPLAY", None)
        env["GDK_BACKEND"] = "x11"
    if enable_perf_scenario:
        scenario_parts = [
            f"idle_ms={idle_ms}",
            f"scroll_cards={scroll_cards}",
            f"step_px={step_px:g}",
            f"max_scroll_ms={max_scroll_ms}",
            f"settle_ms={settle_ms}",
            f"skip_open={1 if skip_open else 0}",
        ]
        if query:
            scenario_parts.append(f"query={query}")
        env["CROSSPASTE_PERF_SCENARIO"] = ",".join(scenario_parts)
    else:
        env.pop("CROSSPASTE_PERF_SCENARIO", None)

    cmd, wrapped = _build_launch_command(
        app_binary,
        use_xvfb_wrapper=use_xvfb and not xvfb_display,
        use_dbus_run_session=use_dbus_run_session,
    )

    events: dict[str, dict[str, Any]] = {}
    event_order: list[dict[str, Any]] = []
    scenario_errors: list[dict[str, Any]] = []
    phase_lock = threading.Lock()
    current_phase = ["startup"]
    stderr_tail: list[str] = []
    scenario_done = threading.Event()
    host_ready_wall_ms: list[float | None] = [None]
    premature_exit_code: int | None = None

    t0 = time.perf_counter()
    popen_kwargs: dict[str, Any] = {
        "env": env,
        "stdout": subprocess.DEVNULL,
        "stderr": subprocess.PIPE,
        "text": True,
        "encoding": "utf-8",
        "errors": "replace",
        "bufsize": 1,
    }
    if sys.platform != "win32":
        popen_kwargs["start_new_session"] = True
    proc = subprocess.Popen(cmd, **popen_kwargs)

    def _stderr_reader() -> None:
        assert proc.stderr is not None
        for raw_line in proc.stderr:
            line = raw_line.rstrip("\r\n")
            parsed = parse_perf_json_line(line)
            if parsed is not None:
                ev_name = str(parsed.get("event") or "")
                now_ms = round((time.perf_counter() - t0) * 1000.0, 2)
                parsed["wall_ms"] = now_ms
                with phase_lock:
                    events[ev_name] = parsed
                    event_order.append(parsed)
                    if ev_name == "host_ready":
                        host_ready_wall_ms[0] = now_ms
                        current_phase[0] = "idle"
                    elif ev_name == "idle_complete":
                        current_phase[0] = "search_open"
                    elif ev_name == "search_opened":
                        current_phase[0] = "scroll" if scroll_cards > 0 else "search_filter"
                    elif ev_name == "scroll_complete":
                        current_phase[0] = "search_filter" if query else "post_close"
                    elif ev_name == "search_closed":
                        current_phase[0] = "post_close"
                    elif ev_name == "scenario_error":
                        scenario_errors.append(parsed)
                    elif ev_name == "scenario_complete":
                        scenario_done.set()
            else:
                if line:
                    stderr_tail.append(line)
                    if len(stderr_tail) > 40:
                        stderr_tail.pop(0)

    reader_thread = threading.Thread(target=_stderr_reader, daemon=True)
    reader_thread.start()

    cli_endpoint_ms: float | None = None
    service_ready_ms: float | None = None
    log_host_ready_ms: float | None = None
    status_payload: dict[str, Any] | None = None
    target_pid: int = proc.pid

    samples_by_phase: dict[str, list[dict[str, Any]]] = {
        "startup": [],
        "idle": [],
        "search_open": [],
        "scroll": [],
        "search_filter": [],
        "post_close": [],
    }
    all_samples: list[dict[str, Any]] = []

    try:
        # Phase 1: fast-poll cold startup milestones (10 ms resolution)
        deadline = t0 + startup_timeout_s
        while time.perf_counter() < deadline:
            if proc.poll() is not None:
                raise RuntimeError(
                    f"Application exited prematurely during startup (code {proc.returncode}). "
                    f"stderr tail: {' | '.join(stderr_tail[-8:])}"
                )

            if cli_endpoint_ms is None and endpoint_file.is_file():
                try:
                    ep = json.loads(endpoint_file.read_text(encoding="utf-8"))
                    ep_pid = ep.get("pid")
                    if isinstance(ep_pid, int) and (wrapped or ep_pid == proc.pid):
                        target_pid = ep_pid
                        cli_endpoint_ms = round((time.perf_counter() - t0) * 1000.0, 2)
                except (OSError, json.JSONDecodeError):
                    pass

            if cli_endpoint_ms is not None and service_ready_ms is None:
                st = probe_cli_status(endpoint_file, expected_pid=target_pid, timeout=0.5)
                if st is not None:
                    status_payload = st
                    service_ready_ms = round((time.perf_counter() - t0) * 1000.0, 2)

            if log_host_ready_ms is None and log_file.is_file():
                try:
                    with log_file.open("r", encoding="utf-8", errors="replace") as fh:
                        fh.seek(log_offset)
                        chunk = fh.read()
                    if "Host running" in chunk:
                        log_host_ready_ms = round((time.perf_counter() - t0) * 1000.0, 2)
                except OSError:
                    pass

            with phase_lock:
                has_perf_ready = host_ready_wall_ms[0] is not None

            if service_ready_ms is not None and (has_perf_ready or (not enable_perf_scenario and log_host_ready_ms is not None)):
                break
            time.sleep(0.01)

        if service_ready_ms is None:
            raise TimeoutError(
                f"Timed out after {startup_timeout_s}s waiting for /cli/status readiness. "
                f"stderr tail: {' | '.join(stderr_tail[-8:])}"
            )

        # Record immediate startup memory sample
        mem_ready = sample_process_memory(target_pid)
        if mem_ready:
            mem_ready["elapsed_s"] = round(time.perf_counter() - t0, 2)
            samples_by_phase["startup"].append(mem_ready)
            all_samples.append(mem_ready)

        # Phase 2: sample memory continuously until perf scenario finishes (or idle_ms elapses)
        if enable_perf_scenario:
            total_budget_s = (idle_ms + max_scroll_ms + settle_ms) / 1000.0 + 25.0
            scenario_deadline = time.perf_counter() + total_budget_s
            while not scenario_done.is_set() and time.perf_counter() < scenario_deadline:
                polled = proc.poll()
                if polled is not None:
                    # Wait briefly for stderr reader to flush final lines before deciding premature exit.
                    reader_thread.join(timeout=1.0)
                    if not scenario_done.is_set():
                        premature_exit_code = polled
                    break
                mem = sample_process_memory(target_pid)
                if mem:
                    mem["elapsed_s"] = round(time.perf_counter() - t0, 2)
                    with phase_lock:
                        phase = current_phase[0]
                    samples_by_phase.setdefault(phase, []).append(mem)
                    all_samples.append(mem)
                scenario_done.wait(timeout=sample_interval_s)
        else:
            # External-only fallback mode (works on legacy binaries without CROSSPASTE_PERF_SCENARIO)
            idle_end = time.perf_counter() + (idle_ms / 1000.0)
            while time.perf_counter() < idle_end:
                polled = proc.poll()
                if polled is not None:
                    premature_exit_code = polled
                    break
                mem = sample_process_memory(target_pid)
                if mem:
                    mem["elapsed_s"] = round(time.perf_counter() - t0, 2)
                    samples_by_phase["idle"].append(mem)
                    all_samples.append(mem)
                time.sleep(sample_interval_s)

        exit_code = _terminate_process(proc, target_pid=target_pid)
        reader_thread.join(timeout=2.0)
    finally:
        if proc.poll() is None:
            _terminate_process(proc, target_pid=target_pid, timeout=3.0)

    tray_ready_ms = host_ready_wall_ms[0] if host_ready_wall_ms[0] is not None else log_host_ready_ms
    rss_samples = [s["rss_bytes"] for s in all_samples if s.get("rss_bytes") is not None]
    priv_samples = [
        s["private_footprint_bytes"]
        for s in all_samples
        if s.get("private_footprint_bytes") is not None
    ]
    peak_rss_mib = round(max(rss_samples) / MIB, 2) if rss_samples else None
    peak_priv_mib = round(max(priv_samples) / MIB, 2) if priv_samples else None
    lifetime_max_vals = [
        s["lifetime_max_footprint_bytes"]
        for s in all_samples
        if s.get("lifetime_max_footprint_bytes") is not None
    ]
    lifetime_max_mib = round(max(lifetime_max_vals) / MIB, 2) if lifetime_max_vals else None

    result: dict[str, Any] = {
        "pid": target_pid,
        "exit_code": exit_code,
        "startup": {
            "cli_endpoint_ms": cli_endpoint_ms,
            "service_ready_ms": service_ready_ms,
            "tray_host_ready_ms": tray_ready_ms,
            "log_host_ready_ms": log_host_ready_ms,
            "paste_count": status_payload.get("pasteCount") if status_payload else None,
            "app_version": status_payload.get("appVersion") if status_payload else None,
        },
        "search_open": events.get("search_opened"),
        "scroll": events.get("scroll_complete"),
        "search_filter": events.get("search_filter_complete"),
        "search_close": events.get("search_closed"),
        "scenario_errors": scenario_errors,
        "scenario_completed": scenario_done.is_set() and not scenario_errors and premature_exit_code is None,
        "memory_phases": {
            phase: summarize_memory_phase(samples)
            for phase, samples in samples_by_phase.items()
            if samples
        },
        "memory_overall": {
            "rss_mib_peak": peak_rss_mib,
            "private_mib_peak": peak_priv_mib,
            "lifetime_max_footprint_mib": lifetime_max_mib,
            "total_samples": len(all_samples),
        },
        "events": event_order,
    }
    validation_errors = validate_session_completeness(
        result,
        enable_perf_scenario=enable_perf_scenario,
        skip_open=skip_open,
        scroll_cards=scroll_cards,
        query=query,
        idle_ms=idle_ms,
        premature_exit_code=premature_exit_code,
    )
    result["valid"] = len(validation_errors) == 0
    result["validation_errors"] = validation_errors
    return result


def run_benchmark_scenario(
    name: str,
    app_binary: Path,
    work_dir: Path,
    *,
    item_count: int,
    image_ratio: float,
    startup_runs: int,
    idle_seconds: int,
    scroll_cards: int,
    step_px: float,
    max_scroll_ms: int,
    query: str,
    settle_seconds: int,
    use_xvfb: bool,
    xvfb_display: str | None,
    use_dbus_run_session: bool,
    enable_perf_scenario: bool,
    app_instance_id: str,
    enable_pasteboard_listening: bool = False,
) -> dict[str, Any]:
    scenario_dir = work_dir / f"data-{name}"
    if scenario_dir.exists():
        assert_safe_benchmark_dir(scenario_dir)
        shutil.rmtree(scenario_dir)

    seed_info = seed_user_data_dir(
        scenario_dir,
        count=item_count,
        image_ratio=image_ratio,
        app_instance_id=app_instance_id,
        enable_pasteboard_listening=enable_pasteboard_listening,
    )

    # 1) Cold startup iterations (quick launch -> ready -> clean shutdown)
    startup_trials: list[dict[str, Any]] = []
    startup_validation_errors: list[str] = []
    for run_idx in range(max(1, startup_runs)):
        trial = run_single_session(
            app_binary,
            scenario_dir,
            idle_ms=0,
            scroll_cards=0,
            step_px=step_px,
            max_scroll_ms=1000,
            query="",
            settle_ms=0,
            skip_open=True,
            use_xvfb=use_xvfb,
            xvfb_display=xvfb_display,
            use_dbus_run_session=use_dbus_run_session,
            enable_perf_scenario=enable_perf_scenario,
        )
        startup_trials.append(trial["startup"])
        for err in trial.get("validation_errors") or []:
            startup_validation_errors.append(f"startup trial #{run_idx + 1}: {err}")
        print(
            f"  [{name}] cold startup #{run_idx + 1}/{startup_runs}: "
            f"service_ready={trial['startup']['service_ready_ms']}ms  "
            f"tray_ready={trial['startup']['tray_host_ready_ms']}ms",
            file=sys.stderr,
        )

    cold_startup_summary = {
        "cli_endpoint_ms": aggregate_numeric_samples(
            [t["cli_endpoint_ms"] for t in startup_trials if t.get("cli_endpoint_ms") is not None]
        ),
        "service_ready_ms": aggregate_numeric_samples(
            [t["service_ready_ms"] for t in startup_trials if t.get("service_ready_ms") is not None]
        ),
        "tray_host_ready_ms": aggregate_numeric_samples(
            [t["tray_host_ready_ms"] for t in startup_trials if t.get("tray_host_ready_ms") is not None]
        ),
        "trials": startup_trials,
    }

    # 2) Full interactive session: idle 30s -> first Search Window open -> scroll -> search -> close -> settle
    print(
        f"  [{name}] running interactive session "
        f"(idle={idle_seconds}s, scroll_cards={scroll_cards}, settle={settle_seconds}s)...",
        file=sys.stderr,
    )
    session = run_single_session(
        app_binary,
        scenario_dir,
        idle_ms=idle_seconds * 1000,
        scroll_cards=scroll_cards,
        step_px=step_px,
        max_scroll_ms=max_scroll_ms,
        query=query,
        settle_ms=settle_seconds * 1000,
        skip_open=False,
        use_xvfb=use_xvfb,
        xvfb_display=xvfb_display,
        use_dbus_run_session=use_dbus_run_session,
        enable_perf_scenario=enable_perf_scenario,
    )

    combined_errors = [*startup_validation_errors, *session["validation_errors"]]
    return {
        "seed": seed_info,
        "cold_startup": cold_startup_summary,
        "search_open": session["search_open"],
        "scroll": session["scroll"],
        "search_filter": session["search_filter"],
        "search_close": session["search_close"],
        "memory_phases": session["memory_phases"],
        "memory_overall": session["memory_overall"],
        "scenario_errors": session["scenario_errors"],
        "scenario_completed": session["scenario_completed"],
        "valid": len(combined_errors) == 0,
        "validation_errors": combined_errors,
    }


def render_markdown_report(report: dict[str, Any]) -> str:
    env = report.get("environment", {})
    lines = [
        f"# CrossPaste Runtime Performance Report ({env.get('os', sys.platform)} / {env.get('arch', '')})",
        "",
        f"- **Binary**: `{env.get('app_binary', '')}`",
        f"- **Host**: `{env.get('platform', '')}` (`{env.get('cpu_count', '?')}` logical CPUs)",
        f"- **Recorded**: `{env.get('timestamp_utc', '')}`",
        f"- **Git Commit**: `{env.get('git_commit', 'unknown')}`",
        "",
        "## Cold Startup & First Search Window Open",
        "",
        "| Scenario | Items | CLI Endpoint (med) | Service Ready `/cli/status` (med / p95) | Tray/Host Ready (med) | First Search Open (`showPanel` / 1st frame) |",
        "|---|---:|---:|---:|---:|---:|",
    ]
    for name, sc in (report.get("scenarios") or {}).items():
        count = (sc.get("seed") or {}).get("count", 0)
        cs = sc.get("cold_startup") or {}
        ep = cs.get("cli_endpoint_ms") or {}
        sr = cs.get("service_ready_ms") or {}
        tr = cs.get("tray_host_ready_ms") or {}
        so = sc.get("search_open") or {}
        open_str = (
            f"{so.get('open_ms', 'n/a')} ms / {so.get('first_frame_ms', 'n/a')} ms"
            if so
            else "n/a"
        )
        lines.append(
            f"| `{name}` | {count} | {ep.get('median', 'n/a')} ms | "
            f"{sr.get('median', 'n/a')} ms / {sr.get('p95', 'n/a')} ms | "
            f"{tr.get('median', 'n/a')} ms | {open_str} |"
        )

    lines.extend(
        [
            "",
            "## Resident Memory (RSS & Private Footprint, MiB)",
            "",
            "| Scenario | Startup (RSS / Priv) | Idle 30s Steady (RSS / Priv) | Active Scroll Peak (RSS / Priv) | Post-Close Settled (RSS / Priv) | Overall Peak Priv |",
            "|---|---:|---:|---:|---:|---:|",
        ]
    )

    def _fmt_mem(phase: dict[str, Any] | None, use_peak: bool = False) -> str:
        if not phase:
            return "n/a"
        r = phase.get("rss_mib_peak" if use_peak else "rss_mib_median")
        p = phase.get("private_mib_peak" if use_peak else "private_mib_median")
        if r is None and p is None:
            return "n/a"
        return f"{r if r is not None else 'n/a'} / {p if p is not None else 'n/a'}"

    for name, sc in (report.get("scenarios") or {}).items():
        mp = sc.get("memory_phases") or {}
        mo = sc.get("memory_overall") or {}
        lines.append(
            f"| `{name}` | {_fmt_mem(mp.get('startup'))} | {_fmt_mem(mp.get('idle'))} | "
            f"{_fmt_mem(mp.get('scroll'), use_peak=True)} | {_fmt_mem(mp.get('post_close'))} | "
            f"{mo.get('private_mib_peak', 'n/a')} MiB |"
        )

    scroll_rows = [
        (name, sc.get("scroll"), sc.get("search_filter"))
        for name, sc in (report.get("scenarios") or {}).items()
        if sc.get("scroll")
    ]
    if scroll_rows:
        lines.extend(
            [
                "",
                "## Long-List Scrolling & Search Filter",
                "",
                "| Scenario | Cards Loaded / Traversed | Avg FPS | Frame p50 / p95 / p99 / max (ms) | Dropped >20ms / Severe >33ms | Active / Recycled Cells | Search Filter |",
                "|---|---:|---:|---:|---:|---:|---:|",
            ]
        )
        for name, s, sf in scroll_rows:
            assert s is not None
            sf_str = (
                f"{sf.get('filter_ms')} ms ({sf.get('matched_items')} hits)"
                if sf
                else "n/a"
            )
            lines.append(
                f"| `{name}` | {s.get('cards_loaded')} / {s.get('cards_traversed')} | "
                f"**{s.get('avg_fps')}** | "
                f"{s.get('p50_frame_ms')} / {s.get('p95_frame_ms')} / {s.get('p99_frame_ms')} / {s.get('max_frame_ms')} | "
                f"{s.get('dropped_frames_60hz')} / {s.get('severe_jank_frames')} | "
                f"{s.get('active_cells')} / {s.get('recycled_pool')} | {sf_str} |"
            )

    return "\n".join(lines) + "\n"


def _current_git_commit(repo_root: Path) -> str:
    try:
        return subprocess.check_output(
            ["git", "rev-parse", "--short", "HEAD"],
            cwd=repo_root,
            text=True,
            stderr=subprocess.DEVNULL,
        ).strip()
    except (OSError, subprocess.CalledProcessError):
        return "unknown"


def _cleanup_macos_benchmark_keychain(app_instance_id: str) -> None:
    if sys.platform != "darwin" or not shutil.which("security"):
        return
    for env_name in ("PRODUCTION", "DEVELOPMENT"):
        service = f"crosspaste-{env_name}-{app_instance_id}"
        subprocess.run(
            ["security", "delete-generic-password", "-s", service],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=False,
        )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Run reproducible CrossPaste Desktop runtime performance benchmarks."
    )
    parser.add_argument(
        "--app",
        type=Path,
        default=None,
        help="Path to desktop executable (CrossPaste, crosspaste-linux, CrossPaste.exe).",
    )
    parser.add_argument(
        "--scenario",
        choices=("all", "empty", "large"),
        default="all",
        help="Benchmark suite to run (default: all = empty + large).",
    )
    parser.add_argument(
        "--large-count",
        type=int,
        default=3000,
        help="Number of seeded items in the large history scenario (default: 3000).",
    )
    parser.add_argument(
        "--image-ratio",
        type=float,
        default=0.12,
        help="Fraction of large history items that are real PNG images (default: 0.12).",
    )
    parser.add_argument(
        "--startup-runs",
        type=int,
        default=3,
        help="Number of cold startup iterations per scenario (default: 3).",
    )
    parser.add_argument(
        "--idle-seconds",
        type=int,
        default=30,
        help="Seconds to stay idle after startup before opening Search Window (default: 30).",
    )
    parser.add_argument(
        "--scroll-cards",
        type=int,
        default=1200,
        help="Target number of cards to scroll across in large scenario (default: 1200).",
    )
    parser.add_argument(
        "--step-px",
        type=float,
        default=240.0,
        help="Horizontal scroll advance per frame tick in logical px (default: 240).",
    )
    parser.add_argument(
        "--max-scroll-ms",
        type=int,
        default=20000,
        help="Maximum duration of the scroll phase in ms (default: 20000).",
    )
    parser.add_argument(
        "--query",
        type=str,
        default="perf_alpha",
        help="Search query run after scrolling in the large scenario (default: perf_alpha).",
    )
    parser.add_argument(
        "--settle-seconds",
        type=int,
        default=5,
        help="Seconds to wait after hiding Search Window for memory reclamation (default: 5).",
    )
    parser.add_argument(
        "--xvfb",
        action="store_true",
        help="Linux: run under xvfb-run for headless virtual display testing.",
    )
    parser.add_argument(
        "--dbus-run-session",
        action="store_true",
        help="Linux: wrap launch in an isolated dbus-run-session.",
    )
    parser.add_argument(
        "--external-only",
        action="store_true",
        help="Do not set CROSSPASTE_PERF_SCENARIO (for measuring legacy binaries externally).",
    )
    parser.add_argument(
        "--enable-pasteboard-listening",
        action="store_true",
        help="Enable live OS clipboard monitoring during synthetic runs (disabled by default).",
    )
    parser.add_argument(
        "--app-instance-id",
        type=str,
        default=DEFAULT_APP_INSTANCE_ID,
        help="Deterministic appInstanceId for benchmark isolation.",
    )
    parser.add_argument(
        "--cleanup-keychain",
        action="store_true",
        help="macOS: delete the benchmark Keychain item after finishing.",
    )
    parser.add_argument(
        "--keep-work-dir",
        type=Path,
        default=None,
        help="Use and preserve this directory for seeded benchmark data instead of a temp dir.",
    )
    parser.add_argument(
        "--json-out",
        type=Path,
        default=None,
        help="Write structured JSON report to this path.",
    )
    parser.add_argument(
        "--markdown-out",
        type=Path,
        default=None,
        help="Write human-readable Markdown summary to this path.",
    )
    parser.add_argument(
        "--compare",
        type=Path,
        default=None,
        help="Compare current results against a saved runtime_benchmark JSON baseline.",
    )
    args = parser.parse_args(argv)

    repo_root = Path(__file__).resolve().parents[2]
    app_binary = args.app if args.app is not None else detect_default_app_binary(repo_root)
    if app_binary is None or not app_binary.is_file():
        print(
            f"error: desktop binary not found ({app_binary}); pass --app <path>",
            file=sys.stderr,
        )
        return 1

    temp_ctx: tempfile.TemporaryDirectory[str] | None = None
    if args.keep_work_dir is not None:
        work_dir = args.keep_work_dir
        work_dir.mkdir(parents=True, exist_ok=True)
    else:
        temp_ctx = tempfile.TemporaryDirectory(prefix="crosspaste-perf-")
        work_dir = Path(temp_ctx.name)

    shared_xvfb: _SharedXvfbDisplay | None = None
    xvfb_display: str | None = None
    try:
        if args.xvfb and sys.platform.startswith("linux") and shutil.which("Xvfb"):
            shared_xvfb = _SharedXvfbDisplay()
            xvfb_display = shared_xvfb.start()

        scenarios: dict[str, Any] = {}
        if args.scenario in ("all", "empty"):
            scenarios["empty"] = run_benchmark_scenario(
                "empty",
                app_binary,
                work_dir,
                item_count=0,
                image_ratio=0.0,
                startup_runs=args.startup_runs,
                idle_seconds=args.idle_seconds,
                scroll_cards=0,
                step_px=args.step_px,
                max_scroll_ms=args.max_scroll_ms,
                query="",
                settle_seconds=args.settle_seconds,
                use_xvfb=args.xvfb,
                xvfb_display=xvfb_display,
                use_dbus_run_session=args.dbus_run_session,
                enable_perf_scenario=not args.external_only,
                app_instance_id=args.app_instance_id,
                enable_pasteboard_listening=args.enable_pasteboard_listening,
            )

        if args.scenario in ("all", "large"):
            scenarios["large"] = run_benchmark_scenario(
                "large",
                app_binary,
                work_dir,
                item_count=args.large_count,
                image_ratio=args.image_ratio,
                startup_runs=args.startup_runs,
                idle_seconds=args.idle_seconds,
                scroll_cards=args.scroll_cards,
                step_px=args.step_px,
                max_scroll_ms=args.max_scroll_ms,
                query=args.query,
                settle_seconds=args.settle_seconds,
                use_xvfb=args.xvfb,
                xvfb_display=xvfb_display,
                use_dbus_run_session=args.dbus_run_session,
                enable_perf_scenario=not args.external_only,
                app_instance_id=args.app_instance_id,
                enable_pasteboard_listening=args.enable_pasteboard_listening,
            )

        report: dict[str, Any] = {
            "schema_version": 1,
            "environment": {
                "os": sys.platform,
                "arch": platform.machine(),
                "platform": platform.platform(),
                "cpu_count": os.cpu_count(),
                "app_binary": str(app_binary.resolve()),
                "git_commit": _current_git_commit(repo_root),
                "timestamp_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
            },
            "config": {
                "large_count": args.large_count,
                "image_ratio": args.image_ratio,
                "startup_runs": args.startup_runs,
                "idle_seconds": args.idle_seconds,
                "scroll_cards": args.scroll_cards,
                "step_px": args.step_px,
                "max_scroll_ms": args.max_scroll_ms,
                "query": args.query,
                "settle_seconds": args.settle_seconds,
            },
            "scenarios": scenarios,
        }

        reg_failed = False
        if args.compare is not None:
            if not args.compare.is_file():
                print(f"error: baseline file not found: {args.compare}", file=sys.stderr)
                return 1
            base_doc = json.loads(args.compare.read_text(encoding="utf-8"))
            reg = evaluate_runtime_regression(report, base_doc)
            report["regression_check"] = reg
            if not reg["passed"]:
                reg_failed = True

        md = render_markdown_report(report)
        if args.json_out is not None:
            args.json_out.parent.mkdir(parents=True, exist_ok=True)
            args.json_out.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        if args.markdown_out is not None:
            args.markdown_out.parent.mkdir(parents=True, exist_ok=True)
            args.markdown_out.write_text(md, encoding="utf-8")

        print(md)
        invalid_scenarios = [
            (name, sc.get("validation_errors") or ["incomplete scenario"])
            for name, sc in scenarios.items()
            if not sc.get("valid", True)
        ]
        if invalid_scenarios:
            print("Runtime benchmark failed scenario validation:", file=sys.stderr)
            for name, errs in invalid_scenarios:
                for msg in errs:
                    print(f"  - [{name}] {msg}", file=sys.stderr)
            return 1
        if reg_failed:
            print("Runtime performance regression detected:", file=sys.stderr)
            for msg in report["regression_check"]["failures"]:
                print(f"  - {msg}", file=sys.stderr)
            return 2
        return 0
    except ValueError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 1
    finally:
        if shared_xvfb is not None:
            shared_xvfb.stop()
        if args.cleanup_keychain:
            _cleanup_macos_benchmark_keychain(args.app_instance_id)
        if temp_ctx is not None:
            temp_ctx.cleanup()


if __name__ == "__main__":
    raise SystemExit(main())
