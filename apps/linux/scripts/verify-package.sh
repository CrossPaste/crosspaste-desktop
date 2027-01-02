#!/usr/bin/env bash
set -euo pipefail

# End-to-end verification for packaged CrossPaste Linux artifacts (`.tar.gz`, `.deb`, `.rpm`, `.AppImage`).
#
# Usage:
#   apps/linux/scripts/verify-package.sh [--install] [--skip-xvfb] [--expect-repo-config] [--repo-dir <dir>] <package-path>
#
# By default, validates archive metadata/layout, AppStream XML, Desktop Entry, CLI help/version,
# `--probe-session` across X11 / GNOME Wayland / KDE Plasma Wayland environments, and (when Xvfb
# and dbus-run-session are available) boots `crosspaste-linux --minimize` with an isolated
# `CROSSPASTE_USER_DATA_DIR`, verifies live `crosspaste --json status` IPC readiness, sends
# `SIGTERM` to the GUI process, asserts exit status 0, and confirms `crosspaste.pid` removal.
#
# Pass `--install` inside a disposable Debian/Ubuntu or Fedora/RHEL container to perform a real
# system install and uninstall check as well. Pass `--repo-dir <dir>` together with `--install`
# to install through a locally generated signed APT or DNF repository (enforcing full GPG checks).

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../../.." && pwd)"

DO_INSTALL=0
SKIP_XVFB=0
EXPECT_REPO_CONFIG=0
EXPECT_BUNDLED_CROSSMOUSE=0
EXPECT_PURE_AGPL=0
REPO_DIR=""
PKG_PATH=""

while [[ "$#" -gt 0 ]]; do
    arg="$1"
    case "${arg}" in
        --install)
            DO_INSTALL=1
            shift
            ;;
        --skip-xvfb)
            SKIP_XVFB=1
            shift
            ;;
        --expect-repo-config)
            EXPECT_REPO_CONFIG=1
            shift
            ;;
        --expect-bundled-crossmouse)
            EXPECT_BUNDLED_CROSSMOUSE=1
            shift
            ;;
        --expect-pure-agpl)
            EXPECT_PURE_AGPL=1
            shift
            ;;
        --repo-dir)
            if [[ "$#" -lt 2 ]]; then
                echo "error: --repo-dir requires a directory path" >&2
                exit 1
            fi
            REPO_DIR="$2"
            shift 2
            ;;
        -h|--help)
            sed -n '3,19p' "${BASH_SOURCE[0]}"
            exit 0
            ;;
        *)
            if [[ -n "${PKG_PATH}" ]]; then
                echo "error: unexpected argument: ${arg}" >&2
                exit 1
            fi
            PKG_PATH="${arg}"
            shift
            ;;
    esac
done

if [[ -z "${PKG_PATH}" || ! -f "${PKG_PATH}" ]]; then
    echo "error: package file not found: ${PKG_PATH:-<missing>}" >&2
    exit 1
fi
if [[ "${EXPECT_BUNDLED_CROSSMOUSE}" -eq 1 && "${EXPECT_PURE_AGPL}" -eq 1 ]]; then
    echo "error: --expect-bundled-crossmouse and --expect-pure-agpl are mutually exclusive" >&2
    exit 1
fi
if [[ -n "${REPO_DIR}" ]]; then
    if [[ ! -d "${REPO_DIR}" ]]; then
        echo "error: --repo-dir directory not found: ${REPO_DIR}" >&2
        exit 1
    fi
    REPO_DIR="$(realpath "${REPO_DIR}")"
fi

PKG_PATH="$(realpath "${PKG_PATH}")"
WORK_DIR="$(mktemp -d)"
XVFB_PID=""
APP_PID=""
APP_PGID=""
E2E_PID_FILE=""
LOCAL_DNF_REPO=""
LOCAL_APT_SOURCE=""

cleanup() {
    if [[ -n "${E2E_PID_FILE}" && -s "${E2E_PID_FILE}" ]]; then
        local gui_pid
        gui_pid="$(tr -d '[:space:]' < "${E2E_PID_FILE}" 2>/dev/null || true)"
        if [[ "${gui_pid}" =~ ^[0-9]+$ ]] && kill -0 "${gui_pid}" 2>/dev/null; then
            kill -TERM "${gui_pid}" 2>/dev/null || true
            for _ in $(seq 1 10); do
                kill -0 "${gui_pid}" 2>/dev/null || break
                sleep 0.1
            done
        fi
    fi
    if [[ -n "${APP_PID}" ]]; then
        local self_pgid=""
        self_pgid="$(ps -o pgid= -p $$ 2>/dev/null | tr -d '[:space:]' || true)"
        if [[ -n "${APP_PGID}" && "${APP_PGID}" =~ ^[0-9]+$ && "${APP_PGID}" != "${self_pgid}" ]]; then
            kill -TERM -- "-${APP_PGID}" 2>/dev/null || true
            for _ in $(seq 1 10); do
                kill -0 -- "-${APP_PGID}" 2>/dev/null || break
                sleep 0.1
            done
            kill -KILL -- "-${APP_PGID}" 2>/dev/null || true
        else
            if command -v pkill >/dev/null 2>&1; then
                pkill -TERM -P "${APP_PID}" 2>/dev/null || true
            fi
            kill "${APP_PID}" 2>/dev/null || true
        fi
        wait "${APP_PID}" 2>/dev/null || true
    fi
    if [[ -n "${XVFB_PID}" ]]; then
        kill "${XVFB_PID}" 2>/dev/null || true
        wait "${XVFB_PID}" 2>/dev/null || true
    fi
    if [[ -n "${LOCAL_DNF_REPO}" && -f "${LOCAL_DNF_REPO}" ]]; then
        rm -f "${LOCAL_DNF_REPO}"
    fi
    if [[ -n "${LOCAL_APT_SOURCE}" && -f "${LOCAL_APT_SOURCE}" ]]; then
        rm -f "${LOCAL_APT_SOURCE}"
    fi
    rm -rf "${WORK_DIR}"
}
trap cleanup EXIT

resolve_expected_linux_arch() {
    local pkg_name
    pkg_name="$(basename "${PKG_PATH}")"
    case "${pkg_name}" in
        *aarch64*|*arm64*) printf 'aarch64\n' ;;
        *x86_64*|*amd64*) printf 'x86_64\n' ;;
        *)
            case "$(uname -m)" in
                aarch64|arm64) printf 'aarch64\n' ;;
                *) printf 'x86_64\n' ;;
            esac
            ;;
    esac
}

assert_no_uinput_or_group_mutation() {
    local script_text="$1"
    local label="$2"
    if printf '%s\n' "${script_text}" | grep -Eq '(/dev/uinput|\buinput\b|\busermod\b|\bgpasswd\b|\bgroupadd\b|udev/rules\.d)'; then
        echo "error: ${label} must not modify /dev/uinput, udev rules, or user groups during install" >&2
        exit 1
    fi
}

verify_linux_bundled_crossmouse() {
    local plugin_dir="$1"
    local license_file="$2"
    local label="$3"
    local has_any=0
    if [[ -e "${plugin_dir}" || -e "${license_file}" ]]; then
        has_any=1
    fi
    if [[ "${EXPECT_PURE_AGPL}" -eq 1 && "${has_any}" -eq 1 ]]; then
        echo "error: [${label}] --expect-pure-agpl set, but bundled CrossMouse files exist (${plugin_dir} / ${license_file})" >&2
        exit 1
    fi
    if [[ "${EXPECT_BUNDLED_CROSSMOUSE}" -eq 1 || "${has_any}" -eq 1 ]]; then
        test -x "${plugin_dir}/crossmouse" || {
            echo "error: [${label}] missing executable ${plugin_dir}/crossmouse" >&2
            exit 1
        }
        test -f "${plugin_dir}/manifest.json" || {
            echo "error: [${label}] missing ${plugin_dir}/manifest.json" >&2
            exit 1
        }
        test -f "${license_file}" || {
            echo "error: [${label}] missing ${license_file}" >&2
            exit 1
        }
        if ! command -v python3 >/dev/null 2>&1; then
            echo "error: [${label}] python3 is required to verify bundled CrossMouse ELF/manifest/license" >&2
            exit 1
        fi
        local expected_arch
        expected_arch="$(resolve_expected_linux_arch)"
        python3 "${REPO_ROOT}/tools/release/bundle_crossmouse.py" verify-staged \
            --platform linux \
            --arch "${expected_arch}" \
            --plugin-dir "${plugin_dir}" \
            --license-file "${license_file}"
    fi
}

verify_appimage_bundled_crossmouse_runtime() {
    local squash_root="$1"
    local cm_bin="${squash_root}/usr/lib/crosspaste/plugins/com.crosspaste.mouse/crossmouse"
    local lib_dir="${squash_root}/usr/lib"
    [[ -f "${cm_bin}" ]] || return 0
    if [[ ! -f "${lib_dir}/.rpath-patched" ]]; then
        echo "error: [AppImage] bundled CrossMouse requires patchelf-patched ELF RUNPATH (missing usr/lib/.rpath-patched)" >&2
        exit 1
    fi

    if ! command -v readelf >/dev/null 2>&1; then
        echo "error: [AppImage] readelf is required to verify bundled CrossMouse RUNPATH and DT_NEEDED" >&2
        exit 1
    fi

    local dyn_out
    dyn_out="$(LC_ALL=C readelf -d "${cm_bin}")"
    local runpath_val
    runpath_val="$(
        printf '%s\n' "${dyn_out}" \
            | sed -En 's/.*\((RUNPATH|RPATH)\)[[:space:]]*Library (runpath|rpath): \[([^]]*)\].*/\3/p' \
            | head -n 1 || true
    )"
    if [[ ":${runpath_val}:" != *':$ORIGIN/../../..:'* ]]; then
        echo "error: [AppImage] bundled CrossMouse missing '\$ORIGIN/../../..' in RUNPATH/RPATH (got '${runpath_val}')" >&2
        exit 1
    fi

    local soname
    while IFS= read -r soname; do
        [[ -n "${soname}" ]] || continue
        case "${soname}" in
            ld-linux*.so*|\
            libc.so.*|libm.so.*|libdl.so.*|libpthread.so.*|librt.so.*|\
            libresolv.so.*|libutil.so.*|libanl.so.*|libcrypt.so.*|libnsl.so.*|libnss_*.so.*|\
            libgcc_s.so.*|libstdc++.so.*|\
            libGL.so.*|libGLX.so.*|libGLdispatch.so.*|libEGL.so.*|\
            libGLESv1_CM.so.*|libGLESv2.so.*|libOpenGL.so.*|\
            libdrm.so.*|libgbm.so.*|libvulkan.so.*)
                continue
                ;;
        esac
        if [[ ! -f "${lib_dir}/${soname}" ]]; then
            echo "error: [AppImage] bundled CrossMouse DT_NEEDED '${soname}' is missing from AppImage usr/lib" >&2
            exit 1
        fi
    done < <(
        printf '%s\n' "${dyn_out}" \
            | sed -n 's/.*(NEEDED)[[:space:]]*Shared library: \[\([^]]*\)\].*/\1/p'
    )
    echo "PASS: [AppImage] bundled CrossMouse RUNPATH (\$ORIGIN/../../..) and bundled usr/lib DT_NEEDED verified"
}

validate_xml() {
    local xml_file="$1"
    test -f "${xml_file}"
    if command -v python3 >/dev/null 2>&1; then
        python3 - "${xml_file}" <<'PY'
import sys, xml.etree.ElementTree as ET
tree = ET.parse(sys.argv[1])
root = tree.getroot()
assert root.tag == "component", f"unexpected root tag: {root.tag}"
comp_id = root.findtext("id")
assert comp_id == "com.crosspaste.desktop", f"unexpected component id: {comp_id}"
launchable = root.find("launchable")
assert launchable is not None and launchable.text == "com.crosspaste.desktop.desktop"
PY
    fi
}

validate_desktop() {
    local desktop_file="$1"
    test -f "${desktop_file}"
    grep -q '^Type=Application$' "${desktop_file}"
    grep -q '^Name=CrossPaste$' "${desktop_file}"
    grep -q '^Icon=com\.crosspaste\.desktop$' "${desktop_file}"
    if command -v desktop-file-validate >/dev/null 2>&1; then
        desktop-file-validate "${desktop_file}"
    fi
}

assert_session_probe() {
    local expected="$1"
    shift
    local output
    output="$("$@")"
    if [[ "${output}" != *"${expected}"* ]]; then
        echo "error: session probe output did not contain expected text: ${expected}" >&2
        printf '%s\n' "${output}" >&2
        exit 1
    fi
}

run_session_probes() {
    local gui_bin="$1"
    local extra_env=("${@:2}")
    echo "==> Checking --probe-session across X11, GNOME Wayland, and KDE Plasma Wayland..."
    assert_session_probe 'Display server:      X11' \
        env -i PATH="${PATH}" "${extra_env[@]}" DISPLAY=:0 XDG_SESSION_TYPE=x11 XDG_CURRENT_DESKTOP=XFCE \
        "${gui_bin}" --probe-session
    assert_session_probe 'Desktop environment: GNOME' \
        env -i PATH="${PATH}" "${extra_env[@]}" WAYLAND_DISPLAY=wayland-0 XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=ubuntu:GNOME \
        "${gui_bin}" --probe-session
    assert_session_probe 'Desktop environment: KDE Plasma' \
        env -i PATH="${PATH}" "${extra_env[@]}" WAYLAND_DISPLAY=wayland-0 XDG_SESSION_TYPE=wayland XDG_CURRENT_DESKTOP=KDE \
        "${gui_bin}" --probe-session
}

run_cli_smoke() {
    local cli_bin="$1"
    echo "==> Checking CLI binary smoke (${cli_bin})..."
    APPIMAGE_EXTRACT_AND_RUN=1 "${cli_bin}" --help >/dev/null
    APPIMAGE_EXTRACT_AND_RUN=1 "${cli_bin}" version >/dev/null
}

run_xvfb_gui_cli_e2e() {
    local gui_bin="$1"
    local cli_bin="$2"
    local expected_autostart_target="${3:-}"
    if [[ "${SKIP_XVFB}" -eq 1 ]]; then
        echo "==> Skipping Xvfb E2E check (--skip-xvfb)"
        return 0
    fi
    if ! command -v Xvfb >/dev/null 2>&1 || ! command -v dbus-run-session >/dev/null 2>&1; then
        echo "==> Skipping Xvfb E2E check (Xvfb or dbus-run-session not installed)"
        return 0
    fi

    echo "==> Running Xvfb + D-Bus GUI↔CLI live E2E startup and graceful shutdown check..."
    local e2e_home="${WORK_DIR}/e2e-home"
    local e2e_data="${WORK_DIR}/e2e-data"
    local runtime_dir="${WORK_DIR}/e2e-runtime"
    mkdir -p "${e2e_home}" "${e2e_data}" "${runtime_dir}"
    chmod 0700 "${runtime_dir}"

    local display_num=$((90 + ($$ % 100)))
    local display=":${display_num}"
    Xvfb "${display}" -screen 0 1280x800x24 > "${WORK_DIR}/xvfb.log" 2>&1 &
    XVFB_PID=$!
    sleep 1
    kill -0 "${XVFB_PID}"

    local start_ms
    start_ms="$(date +%s%3N 2>/dev/null || printf '0')"

    E2E_PID_FILE="${e2e_data}/crosspaste.pid"
    APP_PGID=""
    if command -v setsid >/dev/null 2>&1; then
        APPIMAGE_EXTRACT_AND_RUN=1 \
            HOME="${e2e_home}" \
            XDG_CONFIG_HOME="${e2e_home}/.config" \
            XDG_DATA_HOME="${e2e_home}/.local/share" \
            XDG_CACHE_HOME="${e2e_home}/.cache" \
            XDG_RUNTIME_DIR="${runtime_dir}" \
            CROSSPASTE_USER_DATA_DIR="${e2e_data}" \
            XDG_SESSION_TYPE=x11 \
            DISPLAY="${display}" \
            G_SLICE=always-malloc \
            GTK_A11Y=none \
            NO_AT_BRIDGE=1 \
            GSK_RENDERER=cairo \
            GIO_USE_VFS=local \
            setsid dbus-run-session -- "${gui_bin}" --minimize > "${WORK_DIR}/gui.log" 2>&1 &
        APP_PID=$!
        APP_PGID="${APP_PID}"
    else
        APPIMAGE_EXTRACT_AND_RUN=1 \
            HOME="${e2e_home}" \
            XDG_CONFIG_HOME="${e2e_home}/.config" \
            XDG_DATA_HOME="${e2e_home}/.local/share" \
            XDG_CACHE_HOME="${e2e_home}/.cache" \
            XDG_RUNTIME_DIR="${runtime_dir}" \
            CROSSPASTE_USER_DATA_DIR="${e2e_data}" \
            XDG_SESSION_TYPE=x11 \
            DISPLAY="${display}" \
            G_SLICE=always-malloc \
            GTK_A11Y=none \
            NO_AT_BRIDGE=1 \
            GSK_RENDERER=cairo \
            GIO_USE_VFS=local \
            dbus-run-session -- "${gui_bin}" --minimize > "${WORK_DIR}/gui.log" 2>&1 &
        APP_PID=$!
    fi

    local ready=0
    local ready_ms="0"
    for _ in $(seq 1 120); do
        if APPIMAGE_EXTRACT_AND_RUN=1 \
            HOME="${e2e_home}" \
            XDG_CONFIG_HOME="${e2e_home}/.config" \
            XDG_DATA_HOME="${e2e_home}/.local/share" \
            XDG_RUNTIME_DIR="${runtime_dir}" \
            CROSSPASTE_USER_DATA_DIR="${e2e_data}" \
            "${cli_bin}" --json status > "${WORK_DIR}/status.json" 2>/dev/null; then
            ready=1
            ready_ms="$(date +%s%3N 2>/dev/null || printf '0')"
            break
        fi
        if ! kill -0 "${APP_PID}" 2>/dev/null; then
            break
        fi
        sleep 0.25
    done

    if [[ "${ready}" -ne 1 ]]; then
        echo "error: packaged crosspaste-linux did not become CLI-ready on Xvfb" >&2
        if [[ -s "${WORK_DIR}/gui.log" ]]; then
            cat "${WORK_DIR}/gui.log" >&2 || true
        else
            echo "(gui.log is empty)" >&2
        fi
        if [[ -s "${WORK_DIR}/xvfb.log" ]]; then
            echo "--- xvfb.log ---" >&2
            cat "${WORK_DIR}/xvfb.log" >&2 || true
        fi
        exit 1
    fi

    if [[ "${start_ms}" != "0" && "${ready_ms}" != "0" ]]; then
        echo "    Ready in $((ready_ms - start_ms)) ms"
    fi
    cat "${WORK_DIR}/status.json"
    echo ""

    # Confirm the real PID file exists inside CROSSPASTE_USER_DATA_DIR and points to the live GUI.
    local pid_file="${e2e_data}/crosspaste.pid"
    if [[ ! -s "${pid_file}" ]]; then
        echo "error: expected non-empty PID file at ${pid_file}" >&2
        cat "${WORK_DIR}/gui.log" >&2 || true
        exit 1
    fi
    local gui_pid
    gui_pid="$(tr -d '[:space:]' < "${pid_file}")"
    if [[ ! "${gui_pid}" =~ ^[0-9]+$ ]] || ! kill -0 "${gui_pid}" 2>/dev/null; then
        echo "error: PID file ${pid_file} does not reference a running GUI process (${gui_pid})" >&2
        exit 1
    fi

    if [[ -r "/proc/${gui_pid}/status" ]]; then
        awk '/^VmRSS:/ { print "    Idle " $0 }' "/proc/${gui_pid}/status" || true
    fi

    # If verifying an AppImage or specific launcher, confirm any generated autostart desktop entry
    # references the persistent outer path (and preserves `--appimage-extract-and-run` when
    # launched in extract-and-run mode) rather than an ephemeral /tmp mount/extraction directory.
    local autostart_file="${e2e_home}/.config/autostart/crosspaste.desktop"
    if [[ -n "${expected_autostart_target}" && -f "${autostart_file}" ]]; then
        if ! grep -Fq "${expected_autostart_target}" "${autostart_file}"; then
            echo "error: autostart entry ${autostart_file} does not reference ${expected_autostart_target}" >&2
            cat "${autostart_file}" >&2
            exit 1
        fi
        if ! grep -Fq -- "--appimage-extract-and-run" "${autostart_file}"; then
            echo "error: autostart entry ${autostart_file} did not preserve --appimage-extract-and-run" >&2
            cat "${autostart_file}" >&2
            exit 1
        fi
    fi

    # Send SIGTERM directly to the GUI process (handled gracefully by GLib unix signal handler)
    # and require dbus-run-session to exit cleanly with status 0.
    kill -TERM "${gui_pid}"
    local exited=0
    for _ in $(seq 1 40); do
        if ! kill -0 "${APP_PID}" 2>/dev/null; then
            exited=1
            break
        fi
        sleep 0.25
    done
    if [[ "${exited}" -ne 1 ]]; then
        echo "error: crosspaste-linux did not exit within 10s after SIGTERM" >&2
        cat "${WORK_DIR}/gui.log" >&2 || true
        exit 1
    fi

    local exit_code=0
    wait "${APP_PID}" || exit_code=$?
    APP_PID=""
    APP_PGID=""
    E2E_PID_FILE=""
    if [[ "${exit_code}" -ne 0 ]]; then
        echo "error: crosspaste-linux exited with non-zero status ${exit_code} after SIGTERM" >&2
        cat "${WORK_DIR}/gui.log" >&2 || true
        exit 1
    fi

    kill "${XVFB_PID}" 2>/dev/null || true
    wait "${XVFB_PID}" 2>/dev/null || true
    XVFB_PID=""

    if [[ -e "${pid_file}" ]]; then
        echo "error: ${pid_file} was left behind after graceful shutdown" >&2
        exit 1
    fi
}

case "${PKG_PATH}" in
    *.tar.gz)
        echo "==> Verifying portable tarball: ${PKG_PATH}"
        EXTRACT_DIR="${WORK_DIR}/tar"
        mkdir -p "${EXTRACT_DIR}"
        tar -xzf "${PKG_PATH}" -C "${EXTRACT_DIR}"
        BUNDLE_ROOT="$(find "${EXTRACT_DIR}" -mindepth 1 -maxdepth 1 -type d | head -n 1)"
        test -n "${BUNDLE_ROOT}"
        test -x "${BUNDLE_ROOT}/bin/crosspaste-linux"
        test -x "${BUNDLE_ROOT}/bin/crosspaste"
        test -x "${BUNDLE_ROOT}/bin/start.sh"
        test -x "${BUNDLE_ROOT}/install-user.sh"
        test -f "${BUNDLE_ROOT}/LICENSE"
        test -f "${BUNDLE_ROOT}/LICENSE-material-symbols.txt"
        test -f "${BUNDLE_ROOT}/LICENSE-gtk4-layer-shell.txt"
        verify_linux_bundled_crossmouse \
            "${BUNDLE_ROOT}/plugins/com.crosspaste.mouse" \
            "${BUNDLE_ROOT}/LICENSE-CrossMouse.txt" \
            "tar.gz"
        validate_desktop "${BUNDLE_ROOT}/share/applications/com.crosspaste.desktop.desktop"
        validate_xml "${BUNDLE_ROOT}/share/metainfo/com.crosspaste.desktop.metainfo.xml"

        # Exercise install-user.sh in a completely isolated HOME + XDG_DATA_HOME.
        INSTALL_HOME="${WORK_DIR}/install-home"
        INSTALL_DATA_HOME="${INSTALL_HOME}/.local/share"
        mkdir -p "${INSTALL_HOME}" "${INSTALL_DATA_HOME}"
        HOME="${INSTALL_HOME}" XDG_DATA_HOME="${INSTALL_DATA_HOME}" "${BUNDLE_ROOT}/install-user.sh"
        validate_desktop "${INSTALL_DATA_HOME}/applications/com.crosspaste.desktop.desktop"
        validate_xml "${INSTALL_DATA_HOME}/metainfo/com.crosspaste.desktop.metainfo.xml"
        test -L "${INSTALL_HOME}/.local/bin/crosspaste-linux"
        test -L "${INSTALL_HOME}/.local/bin/crosspaste"

        run_cli_smoke "${INSTALL_HOME}/.local/bin/crosspaste"
        run_session_probes "${INSTALL_HOME}/.local/bin/crosspaste-linux"
        run_xvfb_gui_cli_e2e "${INSTALL_HOME}/.local/bin/crosspaste-linux" "${INSTALL_HOME}/.local/bin/crosspaste"
        echo "PASS: portable tarball verified (${PKG_PATH})"
        ;;

    *.deb)
        echo "==> Verifying Debian package: ${PKG_PATH}"
        DEB_INFO="$(dpkg-deb --info "${PKG_PATH}")"
        printf '%s\n' "${DEB_INFO}"
        if ! printf '%s\n' "${DEB_INFO}" | grep -Eq '^ Depends:.*\bcurl\b'; then
            echo "error: .deb Depends is missing curl" >&2
            exit 1
        fi
        if ! printf '%s\n' "${DEB_INFO}" | grep -Eq '^ Depends:.*\bca-certificates\b'; then
            echo "error: .deb Depends is missing ca-certificates" >&2
            exit 1
        fi
        CONTENTS="$(dpkg-deb --contents "${PKG_PATH}")"
        for required in \
            "./usr/lib/crosspaste/bin/crosspaste-linux" \
            "./usr/lib/crosspaste/bin/crosspaste" \
            "./usr/lib/crosspaste/bin/start.sh" \
            "./usr/bin/crosspaste-linux" \
            "./usr/bin/crosspaste" \
            "./usr/share/applications/com.crosspaste.desktop.desktop" \
            "./usr/share/metainfo/com.crosspaste.desktop.metainfo.xml" \
            "./usr/share/icons/hicolor/512x512/apps/com.crosspaste.desktop.png" \
            "./usr/share/doc/crosspaste/copyright" \
            "./usr/share/doc/crosspaste/LICENSE-gtk4-layer-shell.txt"; do
            printf '%s\n' "${CONTENTS}" | grep -Fq "${required}" || {
                echo "error: .deb missing required entry: ${required}" >&2
                exit 1
            }
        done

        HAS_DEB_CM=0
        if printf '%s\n' "${CONTENTS}" | grep -Fq "./usr/lib/crosspaste/plugins/com.crosspaste.mouse/" \
            || printf '%s\n' "${CONTENTS}" | grep -Fq "./usr/share/doc/crosspaste/LICENSE-CrossMouse.txt"; then
            HAS_DEB_CM=1
        fi
        if [[ "${EXPECT_PURE_AGPL}" -eq 1 && "${HAS_DEB_CM}" -eq 1 ]]; then
            echo "error: --expect-pure-agpl set, but .deb contains bundled CrossMouse entries" >&2
            exit 1
        fi
        if [[ "${EXPECT_BUNDLED_CROSSMOUSE}" -eq 1 || "${HAS_DEB_CM}" -eq 1 ]]; then
            for cm_req in \
                "./usr/lib/crosspaste/plugins/com.crosspaste.mouse/crossmouse" \
                "./usr/lib/crosspaste/plugins/com.crosspaste.mouse/manifest.json" \
                "./usr/share/doc/crosspaste/LICENSE-CrossMouse.txt"; do
                printf '%s\n' "${CONTENTS}" | grep -Fq "${cm_req}" || {
                    echo "error: .deb missing bundled CrossMouse entry: ${cm_req}" >&2
                    exit 1
                }
            done
        fi

        # Verify Debian maintainer scripts never mutate /dev/uinput or user groups.
        for maint_script in preinst postinst prerm postrm; do
            SCRIPT_BODY="$(dpkg-deb --info "${PKG_PATH}" "${maint_script}" 2>/dev/null || true)"
            if [[ -n "${SCRIPT_BODY}" ]]; then
                assert_no_uinput_or_group_mutation "${SCRIPT_BODY}" ".deb ${maint_script}"
            fi
        done

        HAS_APT_REPO=0
        if printf '%s\n' "${CONTENTS}" | grep -Fq "./etc/apt/sources.list.d/crosspaste.sources"; then
            HAS_APT_REPO=1
        fi
        if [[ "${EXPECT_REPO_CONFIG}" -eq 1 && "${HAS_APT_REPO}" -ne 1 ]]; then
            echo "error: --expect-repo-config set, but .deb is missing /etc/apt/sources.list.d/crosspaste.sources" >&2
            exit 1
        fi
        if [[ "${HAS_APT_REPO}" -eq 1 ]]; then
            printf '%s\n' "${CONTENTS}" | grep -Fq "./usr/share/keyrings/crosspaste-archive-keyring.gpg" || {
                echo "error: .deb embeds crosspaste.sources without /usr/share/keyrings/crosspaste-archive-keyring.gpg" >&2
                exit 1
            }
            CONFFILES="$(dpkg-deb --info "${PKG_PATH}" conffiles 2>/dev/null || true)"
            printf '%s\n' "${CONFFILES}" | grep -Fxq "/etc/apt/sources.list.d/crosspaste.sources" || {
                echo "error: .deb conffiles missing /etc/apt/sources.list.d/crosspaste.sources" >&2
                exit 1
            }
        fi

        if [[ "${DO_INSTALL}" -eq 1 ]]; then
            if [[ -n "${REPO_DIR}" ]]; then
                echo "==> Installing crosspaste from local signed APT repository: ${REPO_DIR}"
                test -f "${REPO_DIR}/crosspaste-archive-keyring.gpg"
                test -f "${REPO_DIR}/dists/stable/InRelease"
                DEB_VERSION="$(dpkg-deb -f "${PKG_PATH}" Version)"
                # Isolate the update to the local signed repository (enforcing full GPG verification)
                # while keeping APT::Get::List-Cleanup="0" so pre-cached distro dependencies remain resolvable.
                LOCAL_APT_DIR="${WORK_DIR}/apt-sources.list.d"
                mkdir -p "${LOCAL_APT_DIR}"
                LOCAL_APT_SOURCE="/etc/apt/sources.list.d/crosspaste-local.sources"
                cat > "${LOCAL_APT_SOURCE}" <<EOF
Types: deb
URIs: file://${REPO_DIR}
Suites: stable
Components: main
Signed-By: ${REPO_DIR}/crosspaste-archive-keyring.gpg
EOF
                cp "${LOCAL_APT_SOURCE}" "${LOCAL_APT_DIR}/crosspaste-local.sources"
                apt-get update \
                    -o Dir::Etc::sourcelist="/dev/null" \
                    -o Dir::Etc::sourceparts="${LOCAL_APT_DIR}" \
                    -o APT::Get::List-Cleanup="0"
                DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
                    "crosspaste=${DEB_VERSION}"
                rm -f "${LOCAL_APT_SOURCE}"
                LOCAL_APT_SOURCE=""
            else
                dpkg -i "${PKG_PATH}"
            fi

            validate_desktop /usr/share/applications/com.crosspaste.desktop.desktop
            validate_xml /usr/share/metainfo/com.crosspaste.desktop.metainfo.xml
            DEB_INSTALLED_CM_LICENSE="/usr/share/doc/crosspaste/LICENSE-CrossMouse.txt"
            if [[ ! -f "${DEB_INSTALLED_CM_LICENSE}" ]] \
                && [[ "${EXPECT_BUNDLED_CROSSMOUSE}" -eq 1 || "${HAS_DEB_CM}" -eq 1 ]] \
                && grep -RqsE '^[[:space:]]*path-exclude([[:space:]]+|=)/usr/share/doc/\*' /etc/dpkg/dpkg.cfg /etc/dpkg/dpkg.cfg.d 2>/dev/null; then
                # Minimal Debian container images (e.g. debian:bookworm-slim) configure dpkg
                # `path-exclude=/usr/share/doc/*` (keeping only `/usr/share/doc/*/copyright`).
                # The .deb entry itself was already verified via `dpkg-deb -c` above; extract it
                # from the package archive so `verify-staged` still validates its full notice text.
                DEB_INSTALLED_CM_LICENSE="${WORK_DIR}/deb-installed-license/LICENSE-CrossMouse.txt"
                mkdir -p "$(dirname "${DEB_INSTALLED_CM_LICENSE}")"
                dpkg-deb --fsys-tarfile "${PKG_PATH}" \
                    | tar -xOf - ./usr/share/doc/crosspaste/LICENSE-CrossMouse.txt \
                    > "${DEB_INSTALLED_CM_LICENSE}"
            fi
            verify_linux_bundled_crossmouse \
                /usr/lib/crosspaste/plugins/com.crosspaste.mouse \
                "${DEB_INSTALLED_CM_LICENSE}" \
                "deb-installed"
            if [[ "${EXPECT_BUNDLED_CROSSMOUSE}" -eq 1 || "${HAS_DEB_CM}" -eq 1 ]]; then
                grep -Fq "LicenseRef-CrossMouse-Proprietary" /usr/share/doc/crosspaste/copyright || {
                    echo "error: installed .deb copyright missing LicenseRef-CrossMouse-Proprietary disclosure" >&2
                    exit 1
                }
            elif [[ "${EXPECT_PURE_AGPL}" -eq 1 ]]; then
                if grep -Fq "LicenseRef-CrossMouse-Proprietary" /usr/share/doc/crosspaste/copyright; then
                    echo "error: pure AGPL .deb copyright must not reference CrossMouse" >&2
                    exit 1
                fi
            fi
            if [[ "${HAS_APT_REPO}" -eq 1 ]]; then
                grep -Fxq 'Types: deb' /etc/apt/sources.list.d/crosspaste.sources
                grep -Fxq 'Suites: stable' /etc/apt/sources.list.d/crosspaste.sources
                grep -Fxq 'Components: main' /etc/apt/sources.list.d/crosspaste.sources
                grep -Fxq 'Signed-By: /usr/share/keyrings/crosspaste-archive-keyring.gpg' \
                    /etc/apt/sources.list.d/crosspaste.sources
                test -s /usr/share/keyrings/crosspaste-archive-keyring.gpg
            fi
            run_cli_smoke /usr/bin/crosspaste
            run_session_probes /usr/bin/crosspaste-linux
            run_xvfb_gui_cli_e2e /usr/bin/crosspaste-linux /usr/bin/crosspaste
            if [[ -n "${REPO_DIR}" ]]; then
                DEBIAN_FRONTEND=noninteractive apt-get purge -y crosspaste
            else
                dpkg -P crosspaste
            fi
            test ! -e /usr/bin/crosspaste-linux
            test ! -e /usr/bin/crosspaste
            test ! -e /usr/lib/crosspaste/bin/crosspaste-linux
            if [[ "${HAS_APT_REPO}" -eq 1 ]]; then
                test ! -e /etc/apt/sources.list.d/crosspaste.sources
                test ! -e /usr/share/keyrings/crosspaste-archive-keyring.gpg
            fi
        else
            UNPACK="${WORK_DIR}/deb-unpack"
            mkdir -p "${UNPACK}"
            dpkg-deb -x "${PKG_PATH}" "${UNPACK}"
            validate_desktop "${UNPACK}/usr/share/applications/com.crosspaste.desktop.desktop"
            validate_xml "${UNPACK}/usr/share/metainfo/com.crosspaste.desktop.metainfo.xml"
            verify_linux_bundled_crossmouse \
                "${UNPACK}/usr/lib/crosspaste/plugins/com.crosspaste.mouse" \
                "${UNPACK}/usr/share/doc/crosspaste/LICENSE-CrossMouse.txt" \
                "deb-unpacked"
            if [[ "${EXPECT_BUNDLED_CROSSMOUSE}" -eq 1 || "${HAS_DEB_CM}" -eq 1 ]]; then
                grep -Fq "LicenseRef-CrossMouse-Proprietary" "${UNPACK}/usr/share/doc/crosspaste/copyright" || {
                    echo "error: unpacked .deb copyright missing LicenseRef-CrossMouse-Proprietary disclosure" >&2
                    exit 1
                }
            elif [[ "${EXPECT_PURE_AGPL}" -eq 1 ]]; then
                if grep -Fq "LicenseRef-CrossMouse-Proprietary" "${UNPACK}/usr/share/doc/crosspaste/copyright"; then
                    echo "error: pure AGPL .deb copyright must not reference CrossMouse" >&2
                    exit 1
                fi
            fi
            if [[ "${HAS_APT_REPO}" -eq 1 ]]; then
                grep -Fxq 'Types: deb' "${UNPACK}/etc/apt/sources.list.d/crosspaste.sources"
                grep -Fxq 'Signed-By: /usr/share/keyrings/crosspaste-archive-keyring.gpg' \
                    "${UNPACK}/etc/apt/sources.list.d/crosspaste.sources"
                test -s "${UNPACK}/usr/share/keyrings/crosspaste-archive-keyring.gpg"
            fi
            run_cli_smoke "${UNPACK}/usr/lib/crosspaste/bin/crosspaste"
            run_session_probes "${UNPACK}/usr/lib/crosspaste/bin/crosspaste-linux"
            run_xvfb_gui_cli_e2e "${UNPACK}/usr/lib/crosspaste/bin/crosspaste-linux" "${UNPACK}/usr/lib/crosspaste/bin/crosspaste"
        fi
        echo "PASS: Debian package verified (${PKG_PATH})"
        ;;

    *.rpm)
        echo "==> Verifying RPM package: ${PKG_PATH}"
        rpm -qp --info "${PKG_PATH}"
        RPM_VERSION="$(rpm -qp --qf '%{VERSION}' "${PKG_PATH}")"
        RPM_RELEASE="$(rpm -qp --qf '%{RELEASE}' "${PKG_PATH}")"
        RPM_ARCH="$(rpm -qp --qf '%{ARCH}' "${PKG_PATH}")"
        RPM_LICENSE="$(rpm -qp --qf '%{LICENSE}' "${PKG_PATH}")"
        RPM_SCRIPTS="$(rpm -qp --scripts "${PKG_PATH}" 2>/dev/null || true)"
        assert_no_uinput_or_group_mutation "${RPM_SCRIPTS}" ".rpm scripts"
        RPM_REQUIRES="$(rpm -qp --requires "${PKG_PATH}")"
        printf '%s\n' "${RPM_REQUIRES}"
        if ! printf '%s\n' "${RPM_REQUIRES}" | grep -Fxq "curl"; then
            echo "error: .rpm Requires is missing curl" >&2
            exit 1
        fi
        if ! printf '%s\n' "${RPM_REQUIRES}" | grep -Fxq "ca-certificates"; then
            echo "error: .rpm Requires is missing ca-certificates" >&2
            exit 1
        fi
        if rpm -qp --provides "${PKG_PATH}" | grep -q '^lib'; then
            echo "error: .rpm unexpectedly provides private shared libraries" >&2
            exit 1
        fi
        RPM_FILES="$(rpm -qp --list "${PKG_PATH}")"
        for required in \
            "/usr/lib/crosspaste/bin/crosspaste-linux" \
            "/usr/lib/crosspaste/bin/crosspaste" \
            "/usr/lib/crosspaste/bin/start.sh" \
            "/usr/bin/crosspaste-linux" \
            "/usr/bin/crosspaste" \
            "/usr/share/applications/com.crosspaste.desktop.desktop" \
            "/usr/share/metainfo/com.crosspaste.desktop.metainfo.xml" \
            "/usr/share/icons/hicolor/512x512/apps/com.crosspaste.desktop.png"; do
            printf '%s\n' "${RPM_FILES}" | grep -Fxq "${required}" || {
                echo "error: .rpm missing required entry: ${required}" >&2
                exit 1
            }
        done

        HAS_RPM_CM=0
        if printf '%s\n' "${RPM_FILES}" | grep -Fq "/usr/lib/crosspaste/plugins/com.crosspaste.mouse/" \
            || printf '%s\n' "${RPM_FILES}" | grep -Fq "/LICENSE-CrossMouse.txt"; then
            HAS_RPM_CM=1
        fi
        if [[ "${EXPECT_PURE_AGPL}" -eq 1 ]]; then
            if [[ "${HAS_RPM_CM}" -eq 1 ]]; then
                echo "error: --expect-pure-agpl set, but .rpm contains bundled CrossMouse files" >&2
                exit 1
            fi
            if [[ "${RPM_LICENSE}" != "AGPL-3.0-only" ]]; then
                echo "error: pure AGPL .rpm License must be 'AGPL-3.0-only', got '${RPM_LICENSE}'" >&2
                exit 1
            fi
        fi
        if [[ "${EXPECT_BUNDLED_CROSSMOUSE}" -eq 1 || "${HAS_RPM_CM}" -eq 1 ]]; then
            if [[ "${RPM_LICENSE}" != "AGPL-3.0-only AND LicenseRef-CrossMouse-Proprietary" ]]; then
                echo "error: bundled .rpm License must be 'AGPL-3.0-only AND LicenseRef-CrossMouse-Proprietary', got '${RPM_LICENSE}'" >&2
                exit 1
            fi
            for cm_req in \
                "/usr/lib/crosspaste/plugins/com.crosspaste.mouse/crossmouse" \
                "/usr/lib/crosspaste/plugins/com.crosspaste.mouse/manifest.json"; do
                printf '%s\n' "${RPM_FILES}" | grep -Fxq "${cm_req}" || {
                    echo "error: .rpm missing bundled CrossMouse entry: ${cm_req}" >&2
                    exit 1
                }
            done
            RPM_CM_LICENSE_PATH="$(printf '%s\n' "${RPM_FILES}" | grep -E '/LICENSE-CrossMouse\.txt$' | head -n 1 || true)"
            if [[ -z "${RPM_CM_LICENSE_PATH}" ]]; then
                echo "error: .rpm missing LICENSE-CrossMouse.txt license file" >&2
                exit 1
            fi
            if [[ "${DO_INSTALL}" -eq 0 ]]; then
                RPM_CM_EXTRACT="${WORK_DIR}/rpm-cm-extract"
                mkdir -p "${RPM_CM_EXTRACT}"
                if command -v cpio >/dev/null 2>&1; then
                    (cd "${RPM_CM_EXTRACT}" && rpm2cpio "${PKG_PATH}" | cpio -idm --quiet \
                        "./usr/lib/crosspaste/plugins/com.crosspaste.mouse/*" \
                        ".${RPM_CM_LICENSE_PATH}")
                elif command -v bsdtar >/dev/null 2>&1; then
                    (cd "${RPM_CM_EXTRACT}" && rpm2cpio "${PKG_PATH}" | bsdtar -xf - \
                        ./usr/lib/crosspaste/plugins/com.crosspaste.mouse \
                        ".${RPM_CM_LICENSE_PATH}")
                else
                    echo "error: cpio or bsdtar is required for offline RPM CrossMouse verification" >&2
                    exit 1
                fi
                verify_linux_bundled_crossmouse \
                    "${RPM_CM_EXTRACT}/usr/lib/crosspaste/plugins/com.crosspaste.mouse" \
                    "${RPM_CM_EXTRACT}${RPM_CM_LICENSE_PATH}" \
                    "rpm-offline"
            fi
        fi

        HAS_RPM_REPO=0
        if printf '%s\n' "${RPM_FILES}" | grep -Fxq "/etc/yum.repos.d/crosspaste.repo"; then
            HAS_RPM_REPO=1
        fi
        if [[ "${EXPECT_REPO_CONFIG}" -eq 1 && "${HAS_RPM_REPO}" -ne 1 ]]; then
            echo "error: --expect-repo-config set, but .rpm is missing /etc/yum.repos.d/crosspaste.repo" >&2
            exit 1
        fi
        if [[ "${HAS_RPM_REPO}" -eq 1 ]]; then
            printf '%s\n' "${RPM_FILES}" | grep -Fxq "/etc/pki/rpm-gpg/RPM-GPG-KEY-CrossPaste" || {
                echo "error: .rpm embeds crosspaste.repo without /etc/pki/rpm-gpg/RPM-GPG-KEY-CrossPaste" >&2
                exit 1
            }
            if [[ "${DO_INSTALL}" -eq 0 ]]; then
                # Extract embedded key and verify RPM signature offline using an isolated rpmdb.
                RPM_KEY_DIR="${WORK_DIR}/rpm-extract"
                mkdir -p "${RPM_KEY_DIR}"
                if command -v cpio >/dev/null 2>&1; then
                    (cd "${RPM_KEY_DIR}" && rpm2cpio "${PKG_PATH}" | cpio -idm --quiet \
                        "./etc/yum.repos.d/crosspaste.repo" \
                        "./etc/pki/rpm-gpg/RPM-GPG-KEY-CrossPaste")
                elif command -v bsdtar >/dev/null 2>&1; then
                    (cd "${RPM_KEY_DIR}" && rpm2cpio "${PKG_PATH}" | bsdtar -xf - \
                        ./etc/yum.repos.d/crosspaste.repo \
                        ./etc/pki/rpm-gpg/RPM-GPG-KEY-CrossPaste)
                else
                    echo "error: cpio or bsdtar is required for offline RPM repo/signature extraction" >&2
                    exit 1
                fi
                grep -Fxq 'gpgcheck=1' "${RPM_KEY_DIR}/etc/yum.repos.d/crosspaste.repo"
                grep -Fxq 'repo_gpgcheck=1' "${RPM_KEY_DIR}/etc/yum.repos.d/crosspaste.repo"
                grep -Fxq 'gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-CrossPaste' \
                    "${RPM_KEY_DIR}/etc/yum.repos.d/crosspaste.repo"
                VERIFY_RPMDB="${WORK_DIR}/verify-rpmdb"
                mkdir -p "${VERIFY_RPMDB}"
                rpm --dbpath "${VERIFY_RPMDB}" --initdb
                rpm --dbpath "${VERIFY_RPMDB}" --import "${RPM_KEY_DIR}/etc/pki/rpm-gpg/RPM-GPG-KEY-CrossPaste"
                rpm --dbpath "${VERIFY_RPMDB}" -K "${PKG_PATH}" | grep -F 'digests signatures OK'
            fi
        fi

        if [[ "${DO_INSTALL}" -eq 1 ]]; then
            LOCAL_DNF_REPO=""
            if [[ -n "${REPO_DIR}" ]]; then
                echo "==> Installing crosspaste from local signed DNF repository: ${REPO_DIR}"
                test -f "${REPO_DIR}/RPM-GPG-KEY-CrossPaste"
                test -f "${REPO_DIR}/repodata/repomd.xml.asc"
                LOCAL_DNF_REPO="/etc/yum.repos.d/crosspaste-local.repo"
                cat > "${LOCAL_DNF_REPO}" <<EOF
[crosspaste-local]
name=CrossPaste (local repository under test)
baseurl=file://${REPO_DIR}
enabled=1
gpgcheck=1
repo_gpgcheck=1
gpgkey=file://${REPO_DIR}/RPM-GPG-KEY-CrossPaste
EOF
                dnf -y install "crosspaste-${RPM_VERSION}-${RPM_RELEASE}.${RPM_ARCH}"
                rm -f "${LOCAL_DNF_REPO}"
            elif command -v dnf >/dev/null 2>&1; then
                dnf -y install "${PKG_PATH}"
            else
                rpm -ivh "${PKG_PATH}"
            fi

            rpm -V crosspaste
            if [[ "${HAS_RPM_REPO}" -eq 1 ]]; then
                rpm -qc crosspaste | grep -Fxq '/etc/yum.repos.d/crosspaste.repo'
                grep -Fxq 'gpgcheck=1' /etc/yum.repos.d/crosspaste.repo
                grep -Fxq 'repo_gpgcheck=1' /etc/yum.repos.d/crosspaste.repo
                grep -Fxq 'gpgkey=file:///etc/pki/rpm-gpg/RPM-GPG-KEY-CrossPaste' \
                    /etc/yum.repos.d/crosspaste.repo
                rpm --import /etc/pki/rpm-gpg/RPM-GPG-KEY-CrossPaste
                rpm -K "${PKG_PATH}" | grep -F 'digests signatures OK'
            fi
            validate_desktop /usr/share/applications/com.crosspaste.desktop.desktop
            validate_xml /usr/share/metainfo/com.crosspaste.desktop.metainfo.xml
            if [[ "${EXPECT_BUNDLED_CROSSMOUSE}" -eq 1 || "${HAS_RPM_CM}" -eq 1 ]]; then
                verify_linux_bundled_crossmouse \
                    /usr/lib/crosspaste/plugins/com.crosspaste.mouse \
                    "${RPM_CM_LICENSE_PATH}" \
                    "rpm-installed"
            elif [[ "${EXPECT_PURE_AGPL}" -eq 1 ]]; then
                test ! -e /usr/lib/crosspaste/plugins
            fi
            run_cli_smoke /usr/bin/crosspaste
            run_session_probes /usr/bin/crosspaste-linux
            run_xvfb_gui_cli_e2e /usr/bin/crosspaste-linux /usr/bin/crosspaste
            if command -v dnf >/dev/null 2>&1; then
                dnf --disablerepo=crosspaste -y remove crosspaste 2>/dev/null || dnf -y remove crosspaste
            else
                rpm -e crosspaste
            fi
            test ! -e /usr/bin/crosspaste-linux
            test ! -e /usr/bin/crosspaste
            test ! -e /usr/lib/crosspaste
            if [[ "${HAS_RPM_REPO}" -eq 1 ]]; then
                test ! -e /etc/yum.repos.d/crosspaste.repo
                test ! -e /etc/pki/rpm-gpg/RPM-GPG-KEY-CrossPaste
            fi
        fi
        echo "PASS: RPM package verified (${PKG_PATH})"
        ;;

    *.AppImage)
        echo "==> Verifying AppImage: ${PKG_PATH}"
        test -x "${PKG_PATH}"
        APPIMAGE_INSPECT_DIR="${WORK_DIR}/appimage-inspect"
        mkdir -p "${APPIMAGE_INSPECT_DIR}"
        (cd "${APPIMAGE_INSPECT_DIR}" && "${PKG_PATH}" --appimage-extract >/dev/null)
        verify_linux_bundled_crossmouse \
            "${APPIMAGE_INSPECT_DIR}/squashfs-root/usr/lib/crosspaste/plugins/com.crosspaste.mouse" \
            "${APPIMAGE_INSPECT_DIR}/squashfs-root/usr/share/licenses/crosspaste/LICENSE-CrossMouse.txt" \
            "AppImage"
        verify_appimage_bundled_crossmouse_runtime "${APPIMAGE_INSPECT_DIR}/squashfs-root"
        rm -rf "${APPIMAGE_INSPECT_DIR}"

        CLI_LINK_DIR="${WORK_DIR}/appimage-cli"
        mkdir -p "${CLI_LINK_DIR}"
        ln -s "${PKG_PATH}" "${CLI_LINK_DIR}/crosspaste"

        # Verify both ARGV0 symlink dispatch and explicit `--cli` dispatch.
        run_cli_smoke "${CLI_LINK_DIR}/crosspaste"
        APPIMAGE_EXTRACT_AND_RUN=1 "${PKG_PATH}" --cli version >/dev/null

        # Verify GUI runtime startup (works on hosts without system GTK4).
        run_session_probes "${PKG_PATH}" APPIMAGE_EXTRACT_AND_RUN=1
        run_xvfb_gui_cli_e2e "${PKG_PATH}" "${CLI_LINK_DIR}/crosspaste" "${PKG_PATH}"
        echo "PASS: AppImage verified (${PKG_PATH})"
        ;;

    *)
        echo "error: unsupported package format: ${PKG_PATH} (expected .tar.gz, .deb, .rpm, or .AppImage)" >&2
        exit 1
        ;;
esac
