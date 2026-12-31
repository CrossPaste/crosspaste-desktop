# CrossPaste Performance & Size Gate Tooling

Dependency-free Python 3 scripts for preventing binary/package size regressions and measuring reproducible GUI runtime performance across macOS, Linux, and Windows.

## Tools Overview

| Script / File | Purpose |
|---|---|
| `binary_size_report.py` | Inspects release binaries & installers, breaks down sections/crates, benchmarks CLI startup, compares against JSON baselines, checks `size_budgets.json` ceilings, and verifies Cargo dependency bloat guards. |
| `size_budgets.json` | Calibrated per-platform artifact size budgets and static Cargo dependency/feature guardrails (thin CLI isolation, no `brotli`/`zopfli`/ICU4X LSTM, FFI LTO `crate-type`). |
| `seed_history.py` | Generates isolated `CROSSPASTE_USER_DATA_DIR` fixtures with exact v9 SQLite schema (FTS5 triggers/indexes) and realistic mixed text/URL/color/PNG image history. |
| `runtime_benchmark.py` | End-to-end 3-platform GUI runtime benchmark driver measuring cold startup, 30s idle RSS & private footprint, first Search Window open latency, long-list scrolling FPS/jank, FTS5 search latency, and post-close memory reclamation. |
| `test_perf_tools.py` | Unit tests for threshold evaluation, budget/symbol/dependency gates, dataset seeding, and runtime memory/metric aggregation (run automatically in CI). |

---

## 1. Binary Size & Dependency Bloat Gate

### Static Cargo dependency bloat check (runs in CI on every PR)

Verifies that:
1. Thin `crosspaste-cli` (`--no-default-features`) does not transitively link `crosspaste-app`, `crosspaste-storage`, `rusqlite`, `aws-lc-sys`, `reqwest`, `libwebp-sys`, etc.
2. Desktop crates do not re-introduce heavy dictionaries or crates (`brotli`, `zopfli`, `icu_segmenter` `lstm`/`auto` features).
3. `crosspaste-ffi` omits `lib`/`rlib` so Cargo applies full release LTO.

```bash
python3 tools/perf/binary_size_report.py --check-deps
```

### Budget gate against `size_budgets.json`

```bash
# macOS (arm64 release binaries + installers)
python3 tools/perf/binary_size_report.py \
  --profile macos-arm64 \
  apps/macos/.build/release-arm64/CrossPaste.app/Contents/MacOS/CrossPaste \
  apps/macos/.build/release-arm64/CrossPaste.app/Contents/Resources/bin/crosspaste-cli \
  apps/macos/dist/CrossPaste-*-macos-arm64.dmg \
  apps/macos/dist/CrossPaste-*-macos-arm64.zip

# Linux (x86_64 or arm64 release binaries + packages)
python3 tools/perf/binary_size_report.py \
  --profile linux-arm64 \
  target-el9/release/crosspaste-linux \
  apps/linux/dist/crosspaste-*-linux-arm64.tar.gz \
  apps/linux/dist/crosspaste_*_arm64.deb \
  apps/linux/dist/crosspaste-*.aarch64.rpm \
  apps/linux/dist/crosspaste-*-linux-arm64.AppImage

# Windows (x64 NativeAOT publish + packages)
python3 tools/perf/binary_size_report.py \
  --profile windows-x64 \
  apps/windows/dist/nativeaot-win-x64/CrossPaste.exe \
  apps/windows/dist/nativeaot-win-x64/crosspaste_ffi.dll \
  apps/windows/dist/nativeaot-win-x64/bin/crosspaste-cli.exe \
  apps/windows/dist/CrossPaste-*-windows-x64-setup.exe \
  apps/windows/dist/crosspaste-*-windows-amd64.zip \
  apps/windows/dist/crosspaste-*-store.x64.msix
```

### Baseline JSON diff mode (before/after any PR)

```bash
# 1. Capture baseline before changes
python3 tools/perf/binary_size_report.py --json target/release/crosspaste target/release/libcrosspaste_ffi.dylib > /tmp/base.json

# 2. Compare after changes (exits 2 if any artifact grows >5% or >1 MiB above 64 KiB noise floor)
python3 tools/perf/binary_size_report.py \
  --baseline /tmp/base.json \
  --max-pct-increase 5.0 \
  --max-mib-increase 1.0 \
  target/release/crosspaste target/release/libcrosspaste_ffi.dylib
```

Add `--warn-only` to report regressions without failing the exit code, or `--markdown` for GitHub step summaries.

---

## 2. Three-Platform GUI Runtime Benchmark

Each desktop shell (`apps/macos`, `apps/linux`, `apps/windows`) includes a strictly opt-in perf scenario driver gated by the `CROSSPASTE_PERF_SCENARIO` environment variable (zero overhead when unset). `runtime_benchmark.py` spawns the packaged or release desktop binary against an isolated `CROSSPASTE_USER_DATA_DIR`, probes `/cli/status`, samples native OS memory footprints (`proc_pid_rusage` on macOS, `/proc/<pid>/smaps_rollup` on Linux, `GetProcessMemoryInfo` on Windows), and collects display-synced scroll frame timings.

### macOS

```bash
python3 tools/perf/runtime_benchmark.py \
  --app apps/macos/.build/release-arm64/CrossPaste.app/Contents/MacOS/CrossPaste \
  --scenario all \
  --large-count 3000 \
  --startup-runs 3 \
  --idle-seconds 30 \
  --scroll-cards 1200 \
  --cleanup-keychain \
  --json-out ai/runtime-perf-macos.json \
  --markdown-out ai/runtime-perf-macos.md
```

### Linux (Desktop Wayland/X11 or headless Xvfb)

```bash
# On an active Wayland/X11 desktop session:
python3 tools/perf/runtime_benchmark.py \
  --app target/release/crosspaste-linux \
  --scenario all \
  --large-count 3000 \
  --startup-runs 3 \
  --idle-seconds 30 \
  --scroll-cards 1200 \
  --dbus-run-session \
  --json-out ai/runtime-perf-linux.json

# In a headless environment (using Xvfb):
python3 tools/perf/runtime_benchmark.py \
  --app target/release/crosspaste-linux \
  --xvfb --dbus-run-session \
  --scenario all \
  --json-out ai/runtime-perf-linux-xvfb.json
```

### Windows (PowerShell / cmd on NativeAOT Release build)

```powershell
python tools\perf\runtime_benchmark.py `
  --app apps\windows\dist\nativeaot-win-x64\CrossPaste.exe `
  --scenario all `
  --large-count 3000 `
  --startup-runs 3 `
  --idle-seconds 30 `
  --scroll-cards 1200 `
  --json-out ai\runtime-perf-windows.json
```

### Comparing against a legacy binary (without `CROSSPASTE_PERF_SCENARIO`)

Pass `--external-only` to measure cold startup (`/cli/status` + `Host running` log) and 30s idle RSS/private footprint purely externally on any older release binary.

### Ephemeral benchmark artifacts

Save real measurement snapshots and markdown summaries under `/ai/` (gitignored) rather than committing dated run logs to Git.

---

## 3. Running Unit Tests

```bash
python3 -m unittest discover -s tools/perf -p "test_*.py" -v
```
