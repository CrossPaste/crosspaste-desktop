#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
LINUX_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
REPO_ROOT="$(cd "${LINUX_DIR}/../.." && pwd)"

PROFILE="release"
BUILD_TARBALL=0
BUILD_DEB=0
BUILD_RPM=0
BUILD_APPIMAGE=0
SKIP_BUILD=0
EXPLICIT_FORMAT=0
STRIP_MODE="auto"
BUNDLED_CROSSMOUSE_DIR="${CROSSPASTE_BUNDLED_CROSSMOUSE_DIR:-}"
BUNDLED_CROSSMOUSE_TAG="${CROSSPASTE_BUNDLED_CROSSMOUSE_TAG:-}"
BUNDLED_CROSSMOUSE_MANIFEST_URL="${CROSSPASTE_BUNDLED_CROSSMOUSE_MANIFEST_URL:-}"
BUNDLED_CROSSMOUSE_REPO="${CROSSPASTE_BUNDLED_CROSSMOUSE_REPO:-CrossPaste/crossmouse}"
BUNDLED_CROSSMOUSE_METADATA_OUT="${CROSSPASTE_BUNDLED_CROSSMOUSE_METADATA_OUT:-}"

while [[ $# -gt 0 ]]; do
    arg="$1"
    case "${arg}" in
        debug|release)
            PROFILE="${arg}"
            shift
            ;;
        --tarball)
            BUILD_TARBALL=1
            EXPLICIT_FORMAT=1
            shift
            ;;
        --deb)
            BUILD_DEB=1
            EXPLICIT_FORMAT=1
            shift
            ;;
        --rpm)
            BUILD_RPM=1
            EXPLICIT_FORMAT=1
            shift
            ;;
        --appimage)
            BUILD_APPIMAGE=1
            EXPLICIT_FORMAT=1
            shift
            ;;
        --skip-build)
            SKIP_BUILD=1
            shift
            ;;
        --strip)
            STRIP_MODE="yes"
            shift
            ;;
        --no-strip)
            STRIP_MODE="no"
            shift
            ;;
        --bundled-crossmouse-dir)
            [[ $# -ge 2 ]] || { echo "error: --bundled-crossmouse-dir requires a directory path" >&2; exit 1; }
            BUNDLED_CROSSMOUSE_DIR="$2"
            shift 2
            ;;
        --bundled-crossmouse-tag)
            [[ $# -ge 2 ]] || { echo "error: --bundled-crossmouse-tag requires a release tag" >&2; exit 1; }
            BUNDLED_CROSSMOUSE_TAG="$2"
            shift 2
            ;;
        --bundled-crossmouse-manifest-url)
            [[ $# -ge 2 ]] || { echo "error: --bundled-crossmouse-manifest-url requires an HTTPS URL" >&2; exit 1; }
            BUNDLED_CROSSMOUSE_MANIFEST_URL="$2"
            shift 2
            ;;
        --bundled-crossmouse-repo)
            [[ $# -ge 2 ]] || { echo "error: --bundled-crossmouse-repo requires owner/repo" >&2; exit 1; }
            BUNDLED_CROSSMOUSE_REPO="$2"
            shift 2
            ;;
        --bundled-crossmouse-metadata-out)
            [[ $# -ge 2 ]] || { echo "error: --bundled-crossmouse-metadata-out requires a file path" >&2; exit 1; }
            BUNDLED_CROSSMOUSE_METADATA_OUT="$2"
            shift 2
            ;;
        -h|--help)
            cat <<'EOF'
Usage: apps/linux/scripts/build.sh [debug|release] [--tarball] [--deb] [--rpm] [--appimage] [--skip-build] [--strip|--no-strip] [--bundled-crossmouse-dir <dir> | --bundled-crossmouse-tag <tag> | --bundled-crossmouse-manifest-url <url>]

Builds the native Linux GTK4 GUI (`crosspaste-linux`) and CLI (`crosspaste`)
binaries and stages distributable packages under `apps/linux/dist/`:
  - `--tarball`:    builds a self-contained portable `.tar.gz` bundle
  - `--deb`:        builds a Debian/Ubuntu `.deb` package (requires `dpkg-deb`)
  - `--rpm`:        builds an RPM package for Fedora/RHEL/openSUSE (requires `rpmbuild`)
  - `--appimage`:   builds a distro-independent `.AppImage` (requires `appimagetool` or `$APPIMAGETOOL`)
  - `--skip-build`: reuse already-compiled binaries in `target/<profile>/`
  - `--strip`:      strip debug/unneeded symbols from staged binaries (default for `release`)
  - `--no-strip`:   keep unstripped binaries in staged packages
  - `--bundled-crossmouse-dir <dir>`:
                    optional local CrossMouse release dir (default: omitted -> 100% pure AGPL-3.0)
  - `--bundled-crossmouse-tag <tag>`:
                    optional CrossMouse GitHub Release tag (e.g. `v0.1.0`)
  - `--bundled-crossmouse-manifest-url <url>`:
                    optional HTTPS URL to CrossMouse `release-manifest.json`
  - `--bundled-crossmouse-repo <owner/repo>`:
                    GitHub repo for `--bundled-crossmouse-tag` (default: `CrossPaste/crossmouse`)
  - `--bundled-crossmouse-metadata-out <path>`:
                    optional output path for bundled-plugins metadata JSON

Environment variables:
  - `CROSSPASTE_APP_VERSION`:        optional SemVer override (default: Cargo.toml workspace version)
  - `CROSSPASTE_APP_REVISION`:       optional numeric revision 0..65535 (default: 1)
  - `CROSSPASTE_DIST_DIR`:           optional output directory (default: `apps/linux/dist`)
  - `CROSSPASTE_APPIMAGE_MAX_GLIBC`: optional upper bound (e.g. `2.34`) enforced against all
    ELF files bundled into the AppImage; fail if the build host's system libraries exceed it.
  - `RPM_SIGNING_KEY`:               optional ASCII-armored GPG secret key; when set, embeds
    `crosspaste.repo` + `RPM-GPG-KEY-CrossPaste` into the RPM and signs it with `rpmsign`.
  - `APT_SIGNING_KEY`:               optional ASCII-armored GPG secret key; when set, embeds
    `crosspaste.sources` + `crosspaste-archive-keyring.gpg` into the `.deb`.
  - `CROSSPASTE_RPM_REPO_URL`:       optional baseurl override for embedded `crosspaste.repo`.
  - `CROSSPASTE_APT_REPO_URL`:       optional URI override for embedded `crosspaste.sources`.

When no format flag is passed, builds `--tarball` plus every format whose
packaging tool (`dpkg-deb`, `rpmbuild`, `appimagetool`) is available.
EOF
            exit 0
            ;;
        *)
            echo "error: unknown argument: ${arg}" >&2
            exit 1
            ;;
    esac
done

resolve_appimagetool() {
    if [[ -n "${APPIMAGETOOL:-}" && -x "${APPIMAGETOOL}" ]]; then
        printf '%s\n' "${APPIMAGETOOL}"
        return 0
    fi
    if command -v appimagetool >/dev/null 2>&1; then
        command -v appimagetool
        return 0
    fi
    return 1
}

if [[ "${EXPLICIT_FORMAT}" -eq 0 ]]; then
    BUILD_TARBALL=1
    if command -v dpkg-deb >/dev/null 2>&1; then
        BUILD_DEB=1
    fi
    if command -v rpmbuild >/dev/null 2>&1; then
        BUILD_RPM=1
    fi
    if resolve_appimagetool >/dev/null 2>&1; then
        BUILD_APPIMAGE=1
    fi
fi

if [[ "${BUILD_DEB}" -eq 1 ]] && ! command -v dpkg-deb >/dev/null 2>&1; then
    echo "error: --deb requested but dpkg-deb is not installed" >&2
    exit 1
fi
if [[ "${BUILD_RPM}" -eq 1 ]] && ! command -v rpmbuild >/dev/null 2>&1; then
    echo "error: --rpm requested but rpmbuild is not installed" >&2
    exit 1
fi
APPIMAGETOOL_BIN=""
if [[ "${BUILD_APPIMAGE}" -eq 1 ]]; then
    if ! APPIMAGETOOL_BIN="$(resolve_appimagetool)"; then
        echo "error: --appimage requested but appimagetool is not installed (set APPIMAGETOOL or add to PATH)" >&2
        exit 1
    fi
fi

VERSION="${CROSSPASTE_APP_VERSION:-}"
if [[ -z "${VERSION}" ]]; then
    VERSION="$(awk -F'"' '/^version = / { print $2; exit }' "${REPO_ROOT}/Cargo.toml")"
fi
if [[ ! "${VERSION}" =~ ^[0-9]+\.[0-9]+\.[0-9]+([-.][0-9A-Za-z.]+)?$ ]]; then
    echo "error: invalid app version '${VERSION}' (expected SemVer e.g. 3.0.0)" >&2
    exit 1
fi
REVISION="${CROSSPASTE_APP_REVISION:-1}"
if [[ ! "${REVISION}" =~ ^[0-9]+$ ]]; then
    echo "error: invalid revision '${REVISION}' (expected base-10 integer 0..65535)" >&2
    exit 1
fi
REV_TRIMMED="${REVISION#"${REVISION%%[!0]*}"}"
REV_TRIMMED="${REV_TRIMMED:-0}"
if (( ${#REV_TRIMMED} > 5 )) || (( 10#${REV_TRIMMED} > 65535 )); then
    echo "error: invalid revision '${CROSSPASTE_APP_REVISION:-1}' (expected base-10 integer 0..65535)" >&2
    exit 1
fi
REVISION="${REV_TRIMMED}"

validate_repo_url() {
    local label="$1"
    local url="$2"
    if [[ ! "${url}" =~ ^https?://[^[:space:]]+$ ]]; then
        echo "error: invalid ${label} URL '${url}' (expected http:// or https:// without whitespace)" >&2
        exit 1
    fi
}

DO_STRIP=0
case "${STRIP_MODE}" in
    yes)
        DO_STRIP=1
        ;;
    no)
        DO_STRIP=0
        ;;
    auto)
        if [[ "${PROFILE}" == "release" ]] && command -v strip >/dev/null 2>&1; then
            DO_STRIP=1
        fi
        ;;
esac
if [[ "${DO_STRIP}" -eq 1 ]] && ! command -v strip >/dev/null 2>&1; then
    echo "error: --strip requested but strip is not installed" >&2
    exit 1
fi

UNAME_ARCH="$(uname -m)"
case "${UNAME_ARCH}" in
    x86_64|amd64)
        ARCH_LABEL="x86_64"
        DEB_ARCH="amd64"
        RPM_ARCH="x86_64"
        APPIMAGE_ARCH="x86_64"
        ;;
    aarch64|arm64)
        ARCH_LABEL="arm64"
        DEB_ARCH="arm64"
        RPM_ARCH="aarch64"
        APPIMAGE_ARCH="aarch64"
        ;;
    *)
        ARCH_LABEL="${UNAME_ARCH}"
        DEB_ARCH="${UNAME_ARCH}"
        RPM_ARCH="${UNAME_ARCH}"
        APPIMAGE_ARCH="${UNAME_ARCH}"
        ;;
esac

NEED_STANDALONE_CLI="${BUILD_TARBALL}"
NEED_THIN_CLI=0
if [[ "${BUILD_DEB}" -eq 1 || "${BUILD_RPM}" -eq 1 || "${BUILD_APPIMAGE}" -eq 1 ]]; then
    NEED_THIN_CLI=1
fi

TARGET_ROOT="${CARGO_TARGET_DIR:-${REPO_ROOT}/target}"
RAW_GUI_BIN="${TARGET_ROOT}/${PROFILE}/crosspaste-linux"
RAW_CARGO_CLI_BIN="${TARGET_ROOT}/${PROFILE}/crosspaste"
RAW_STANDALONE_CLI_BIN="${TARGET_ROOT}/${PROFILE}/crosspaste-standalone"
RAW_THIN_CLI_BIN="${TARGET_ROOT}/${PROFILE}/crosspaste-thin"

if [[ "${SKIP_BUILD}" -eq 0 ]]; then
    CARGO_FLAGS=()
    if [[ "${PROFILE}" == "release" ]]; then
        CARGO_FLAGS+=(--release)
    fi

    echo "==> Building crosspaste-linux (${PROFILE})..."
    (cd "${REPO_ROOT}" && cargo build -p crosspaste-linux "${CARGO_FLAGS[@]}")

    # The portable `.tar.gz` tarball does not bundle GTK4 and is supported on headless Linux
    # servers without libgtk-4-1 (see doc/en/CLI.md), so it keeps the standalone `embedded-daemon`
    # CLI while `.deb` / `.rpm` / `.AppImage` use the thin `--no-default-features` CLI. Copy each
    # built variant to a distinct filename (`crosspaste-standalone` vs `crosspaste-thin`) so
    # `--skip-build` can never mix the two variants.
    if [[ "${NEED_STANDALONE_CLI}" -eq 1 ]]; then
        echo "==> Building standalone crosspaste CLI with embedded-daemon (${PROFILE})..."
        (cd "${REPO_ROOT}" && cargo build -p crosspaste-cli --bin crosspaste "${CARGO_FLAGS[@]}")
        install -m 755 "${RAW_CARGO_CLI_BIN}" "${RAW_STANDALONE_CLI_BIN}"
    fi

    if [[ "${NEED_THIN_CLI}" -eq 1 ]]; then
        echo "==> Building thin crosspaste CLI (${PROFILE})..."
        (cd "${REPO_ROOT}" && cargo build -p crosspaste-cli --no-default-features --bin crosspaste "${CARGO_FLAGS[@]}")
        install -m 755 "${RAW_CARGO_CLI_BIN}" "${RAW_THIN_CLI_BIN}"
    fi
fi

if [[ ! -f "${RAW_GUI_BIN}" ]]; then
    echo "error: expected built binaries at ${RAW_GUI_BIN}" >&2
    exit 1
fi

if [[ "${NEED_STANDALONE_CLI}" -eq 1 && ! -f "${RAW_STANDALONE_CLI_BIN}" ]]; then
    echo "error: expected built binaries at ${RAW_STANDALONE_CLI_BIN} (run without --skip-build to build standalone crosspaste-cli with embedded-daemon)" >&2
    exit 1
fi

if [[ "${NEED_THIN_CLI}" -eq 1 && ! -f "${RAW_THIN_CLI_BIN}" ]]; then
    echo "error: expected built binaries at ${RAW_THIN_CLI_BIN} (run without --skip-build to build thin crosspaste-cli with --no-default-features)" >&2
    exit 1
fi

DIST_DIR="${CROSSPASTE_DIST_DIR:-${LINUX_DIR}/dist}"
mkdir -p "${DIST_DIR}"

WORK_DIR="$(mktemp -d)"
GPG_CLEANUP_DIRS=()
cleanup_build() {
    local d
    for d in "${GPG_CLEANUP_DIRS[@]:-}"; do
        [[ -n "${d}" && -d "${d}" ]] && rm -rf "${d}"
    done
    rm -rf "${WORK_DIR}"
}
trap cleanup_build EXIT

CROSSMOUSE_SOURCE_COUNT=0
[[ -n "${BUNDLED_CROSSMOUSE_DIR}" ]] && CROSSMOUSE_SOURCE_COUNT=$((CROSSMOUSE_SOURCE_COUNT + 1))
[[ -n "${BUNDLED_CROSSMOUSE_TAG}" ]] && CROSSMOUSE_SOURCE_COUNT=$((CROSSMOUSE_SOURCE_COUNT + 1))
[[ -n "${BUNDLED_CROSSMOUSE_MANIFEST_URL}" ]] && CROSSMOUSE_SOURCE_COUNT=$((CROSSMOUSE_SOURCE_COUNT + 1))
if (( CROSSMOUSE_SOURCE_COUNT > 1 )); then
    echo "error: specify at most one of --bundled-crossmouse-dir, --bundled-crossmouse-tag, or --bundled-crossmouse-manifest-url" >&2
    exit 1
fi

HAS_BUNDLED_CROSSMOUSE=0
CROSSMOUSE_STAGE=""
CROSSMOUSE_VERSION=""
check_bundled_crossmouse_glibc() {
    local cm_bin="$1"
    local raw_limit="${CROSSPASTE_BUNDLED_PLUGIN_MAX_GLIBC:-}"
    local limit=""
    if [[ -n "${raw_limit}" ]]; then
        limit="${raw_limit#GLIBC_}"
        if [[ ! "${limit}" =~ ^[0-9]+\.[0-9]+(\.[0-9]+)?$ ]]; then
            echo "error: invalid CROSSPASTE_BUNDLED_PLUGIN_MAX_GLIBC value: ${raw_limit} (expected e.g. 2.34)" >&2
            exit 1
        fi
        if ! command -v readelf >/dev/null 2>&1; then
            echo "error: CROSSPASTE_BUNDLED_PLUGIN_MAX_GLIBC=${limit} requested, but readelf is not installed" >&2
            exit 1
        fi
    elif ! command -v readelf >/dev/null 2>&1; then
        return 0
    fi

    local readelf_out
    if ! readelf_out="$(LC_ALL=C readelf -V "${cm_bin}" 2>/dev/null)"; then
        if [[ -n "${limit}" ]]; then
            echo "error: readelf failed while scanning ${cm_bin} for CROSSPASTE_BUNDLED_PLUGIN_MAX_GLIBC=${limit}" >&2
            exit 1
        fi
        return 0
    fi

    local max_glibc
    max_glibc="$(
        printf '%s\n' "${readelf_out}" \
            | grep -oE 'GLIBC_[0-9]+\.[0-9]+(\.[0-9]+)?' \
            | sed 's/^GLIBC_//' \
            | sort -Vu \
            | tail -n 1 || true
    )"
    if [[ -z "${max_glibc}" ]]; then
        if [[ -n "${limit}" ]]; then
            echo "error: unable to determine GLIBC version requirements for ${cm_bin}" >&2
            exit 1
        fi
        return 0
    fi

    echo "==> Bundled CrossMouse ELF max glibc requirement: GLIBC_${max_glibc} ($(basename "${cm_bin}"))"
    if [[ -n "${limit}" ]]; then
        local highest
        highest="$(printf '%s\n%s\n' "${limit}" "${max_glibc}" | sort -V | tail -n 1)"
        if [[ "${highest}" != "${limit}" ]]; then
            echo "error: Bundled CrossMouse requires GLIBC_${max_glibc}, exceeding CROSSPASTE_BUNDLED_PLUGIN_MAX_GLIBC=${limit}." >&2
            exit 1
        fi
    elif [[ -n "${CROSSPASTE_APPIMAGE_MAX_GLIBC:-}" ]]; then
        local app_limit="${CROSSPASTE_APPIMAGE_MAX_GLIBC#GLIBC_}"
        local highest
        highest="$(printf '%s\n%s\n' "${app_limit}" "${max_glibc}" | sort -V | tail -n 1)"
        if [[ "${highest}" != "${app_limit}" ]]; then
            echo "WARNING: Bundled CrossMouse requires GLIBC_${max_glibc}, exceeding core CROSSPASTE_APPIMAGE_MAX_GLIBC=${app_limit}. Core CrossPaste still meets GLIBC_${app_limit}, while enabling optional CrossMouse requires GLIBC_${max_glibc} until upstream CrossMouse builds on EL9 (set CROSSPASTE_BUNDLED_PLUGIN_MAX_GLIBC=${app_limit} to enforce)." >&2
        fi
    fi
}
if (( CROSSMOUSE_SOURCE_COUNT == 1 )); then
    HAS_BUNDLED_CROSSMOUSE=1
    CROSSMOUSE_STAGE="${WORK_DIR}/crossmouse-stage"
    CM_ARGS=(
        prepare
        --platform linux
        --arch "${ARCH_LABEL}"
        --app-version "${VERSION}"
        --output-dir "${CROSSMOUSE_STAGE}"
    )
    if [[ -n "${BUNDLED_CROSSMOUSE_DIR}" ]]; then
        CM_ARGS+=(--source-dir "${BUNDLED_CROSSMOUSE_DIR}")
    elif [[ -n "${BUNDLED_CROSSMOUSE_TAG}" ]]; then
        CM_ARGS+=(--release-tag "${BUNDLED_CROSSMOUSE_TAG}" --repo "${BUNDLED_CROSSMOUSE_REPO}")
    else
        CM_ARGS+=(--manifest-url "${BUNDLED_CROSSMOUSE_MANIFEST_URL}")
    fi
    if [[ -n "${BUNDLED_CROSSMOUSE_METADATA_OUT}" ]]; then
        CM_ARGS+=(--metadata-out "${BUNDLED_CROSSMOUSE_METADATA_OUT}")
    fi
    echo "==> Preparing verified bundled CrossMouse plugin (linux/${ARCH_LABEL})..."
    python3 "${REPO_ROOT}/tools/release/bundle_crossmouse.py" "${CM_ARGS[@]}"
    CROSSMOUSE_VERSION="$(python3 -c '
import json, sys
from pathlib import Path
print(json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))["version"])
' "${CROSSMOUSE_STAGE}/plugins/com.crosspaste.mouse/manifest.json")"
    check_bundled_crossmouse_glibc "${CROSSMOUSE_STAGE}/plugins/com.crosspaste.mouse/crossmouse"
fi

# Prepare staged binary copies (stripping copies rather than mutating target/).
STAGED_BIN_DIR="${WORK_DIR}/staged-bins"
mkdir -p "${STAGED_BIN_DIR}"
GUI_BIN="${STAGED_BIN_DIR}/crosspaste-linux"
install -m 755 "${RAW_GUI_BIN}" "${GUI_BIN}"
STRIP_TARGETS=("${GUI_BIN}")

STANDALONE_CLI_BIN=""
if [[ "${NEED_STANDALONE_CLI}" -eq 1 ]]; then
    STANDALONE_CLI_BIN="${STAGED_BIN_DIR}/crosspaste-standalone"
    install -m 755 "${RAW_STANDALONE_CLI_BIN}" "${STANDALONE_CLI_BIN}"
    STRIP_TARGETS+=("${STANDALONE_CLI_BIN}")
fi

THIN_CLI_BIN=""
if [[ "${NEED_THIN_CLI}" -eq 1 ]]; then
    THIN_CLI_BIN="${STAGED_BIN_DIR}/crosspaste"
    install -m 755 "${RAW_THIN_CLI_BIN}" "${THIN_CLI_BIN}"
    STRIP_TARGETS+=("${THIN_CLI_BIN}")
fi

if [[ "${DO_STRIP}" -eq 1 ]]; then
    echo "==> Stripping symbol tables from staged binaries..."
    strip --strip-all "${STRIP_TARGETS[@]}"
fi

# shellcheck source=apps/linux/scripts/gpg_signing_key.sh
source "${SCRIPT_DIR}/gpg_signing_key.sh"

BUNDLE_NAME="crosspaste-${VERSION}-linux-${ARCH_LABEL}"
TARBALL_PATH="${DIST_DIR}/${BUNDLE_NAME}.tar.gz"

stage_portable_bundle() {
    local stage="$1"
    local cli_src="$2"
    mkdir -p \
        "${stage}/bin" \
        "${stage}/share/applications" \
        "${stage}/share/metainfo" \
        "${stage}/share/icons/hicolor/512x512/apps" \
        "${stage}/share/icons/hicolor/scalable/actions"

    install -m 755 "${GUI_BIN}" "${stage}/bin/crosspaste-linux"
    install -m 755 "${cli_src}" "${stage}/bin/crosspaste"
    install -m 755 "${LINUX_DIR}/data/linux_start.sh" "${stage}/bin/start.sh"
    install -m 644 "${LINUX_DIR}/data/com.crosspaste.desktop.desktop" \
        "${stage}/share/applications/com.crosspaste.desktop.desktop"
    install -m 644 "${LINUX_DIR}/data/com.crosspaste.desktop.metainfo.xml" \
        "${stage}/share/metainfo/com.crosspaste.desktop.metainfo.xml"
    install -m 644 "${LINUX_DIR}/data/icons/hicolor/512x512/apps/com.crosspaste.desktop.png" \
        "${stage}/share/icons/hicolor/512x512/apps/com.crosspaste.desktop.png"
    cp "${LINUX_DIR}/data/icons/hicolor/scalable/actions/"*.svg \
        "${stage}/share/icons/hicolor/scalable/actions/"
    install -m 644 "${REPO_ROOT}/LICENSE" "${stage}/LICENSE"
    install -m 644 "${REPO_ROOT}/assets/icons/material/LICENSE" \
        "${stage}/LICENSE-material-symbols.txt"
    install -m 644 "${LINUX_DIR}/vendor/gtk4-layer-shell/THIRD_PARTY_NOTICES.txt" \
        "${stage}/LICENSE-gtk4-layer-shell.txt"
    if [[ "${HAS_BUNDLED_CROSSMOUSE}" -eq 1 ]]; then
        mkdir -p "${stage}/plugins/com.crosspaste.mouse"
        install -m 755 "${CROSSMOUSE_STAGE}/plugins/com.crosspaste.mouse/crossmouse" \
            "${stage}/plugins/com.crosspaste.mouse/crossmouse"
        install -m 644 "${CROSSMOUSE_STAGE}/plugins/com.crosspaste.mouse/manifest.json" \
            "${stage}/plugins/com.crosspaste.mouse/manifest.json"
        install -m 644 "${CROSSMOUSE_STAGE}/LICENSE-CrossMouse.txt" \
            "${stage}/LICENSE-CrossMouse.txt"
    fi

    cat > "${stage}/install-user.sh" <<'EOF'
#!/bin/sh
# Installs the portable CrossPaste desktop entry, AppStream metainfo, icons, and user-level bin
# symlinks into XDG directories so Wayland xdg-desktop-portal (>= 1.21 Registry / GlobalShortcuts)
# and desktop launchers can resolve `com.crosspaste.desktop`.
set -eu

SCRIPT_DIR="$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)"
DATA_HOME="${XDG_DATA_HOME:-${HOME}/.local/share}"
BIN_HOME="${HOME}/.local/bin"
GUI_BIN="${SCRIPT_DIR}/bin/crosspaste-linux"
CLI_BIN="${SCRIPT_DIR}/bin/crosspaste"

mkdir -p \
    "${DATA_HOME}/applications" \
    "${DATA_HOME}/metainfo" \
    "${DATA_HOME}/icons/hicolor/512x512/apps" \
    "${DATA_HOME}/icons/hicolor/scalable/actions" \
    "${BIN_HOME}"

install -m 644 \
    "${SCRIPT_DIR}/share/icons/hicolor/512x512/apps/com.crosspaste.desktop.png" \
    "${DATA_HOME}/icons/hicolor/512x512/apps/com.crosspaste.desktop.png"
cp "${SCRIPT_DIR}/share/icons/hicolor/scalable/actions/"*.svg \
    "${DATA_HOME}/icons/hicolor/scalable/actions/"
if [ -f "${SCRIPT_DIR}/share/metainfo/com.crosspaste.desktop.metainfo.xml" ]; then
    install -m 644 \
        "${SCRIPT_DIR}/share/metainfo/com.crosspaste.desktop.metainfo.xml" \
        "${DATA_HOME}/metainfo/com.crosspaste.desktop.metainfo.xml"
fi

# Escape GUI_BIN per Desktop Entry Exec quoting rules when rewriting Exec=.
escape_desktop_exec() {
    printf '%s' "$1" | sed -e 's/\\/\\\\/g' -e 's/"/\\"/g' -e 's/\$/\\$/g' -e 's/`/\\`/g' -e 's/%/%%/g'
}
EXEC_ESCAPED="$(escape_desktop_exec "${GUI_BIN}")"
DESKTOP_DEST="${DATA_HOME}/applications/com.crosspaste.desktop.desktop"
DESKTOP_TMP="${DESKTOP_DEST}.tmp.$$"
trap 'rm -f "${DESKTOP_TMP}"' EXIT
while IFS= read -r line || [ -n "${line}" ]; do
    case "${line}" in
        Exec=*)
            printf 'Exec="%s"\n' "${EXEC_ESCAPED}"
            ;;
        *)
            printf '%s\n' "${line}"
            ;;
    esac
done < "${SCRIPT_DIR}/share/applications/com.crosspaste.desktop.desktop" > "${DESKTOP_TMP}"
chmod 644 "${DESKTOP_TMP}"
mv "${DESKTOP_TMP}" "${DESKTOP_DEST}"

link_user_bin() {
    src="$1"
    dst="$2"
    if [ -e "${dst}" ] && [ ! -L "${dst}" ]; then
        printf 'Skipping %s (existing non-symlink file preserved)\n' "${dst}" >&2
        return 0
    fi
    ln -sfn "${src}" "${dst}"
}
link_user_bin "${GUI_BIN}" "${BIN_HOME}/crosspaste-linux"
link_user_bin "${CLI_BIN}" "${BIN_HOME}/crosspaste"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q "${DATA_HOME}/applications" || true
fi
if command -v gtk4-update-icon-cache >/dev/null 2>&1; then
    gtk4-update-icon-cache -q -t -f "${DATA_HOME}/icons/hicolor" || true
elif command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f "${DATA_HOME}/icons/hicolor" || true
fi

printf 'Installed CrossPaste desktop entry to %s\n' "${DESKTOP_DEST}"
EOF
    chmod 755 "${stage}/install-user.sh"
}

if [[ "${BUILD_TARBALL}" -eq 1 ]]; then
    TARBALL_WORK="${WORK_DIR}/tarball-stage"
    mkdir -p "${TARBALL_WORK}"
    stage_portable_bundle "${TARBALL_WORK}/${BUNDLE_NAME}" "${STANDALONE_CLI_BIN}"
    tar -C "${TARBALL_WORK}" -czf "${TARBALL_PATH}" "${BUNDLE_NAME}"
    echo "==> Built portable tarball: ${TARBALL_PATH}"
fi

if [[ "${BUILD_DEB}" -eq 1 ]]; then
    DEB_ROOT="${WORK_DIR}/deb-root"
    mkdir -p \
        "${DEB_ROOT}/DEBIAN" \
        "${DEB_ROOT}/usr/bin" \
        "${DEB_ROOT}/usr/lib/crosspaste/bin" \
        "${DEB_ROOT}/usr/share/applications" \
        "${DEB_ROOT}/usr/share/metainfo" \
        "${DEB_ROOT}/usr/share/doc/crosspaste" \
        "${DEB_ROOT}/usr/share/icons/hicolor/512x512/apps" \
        "${DEB_ROOT}/usr/share/icons/hicolor/scalable/actions"

    install -m 755 "${GUI_BIN}" "${DEB_ROOT}/usr/lib/crosspaste/bin/crosspaste-linux"
    install -m 755 "${THIN_CLI_BIN}" "${DEB_ROOT}/usr/lib/crosspaste/bin/crosspaste"
    install -m 755 "${LINUX_DIR}/data/linux_start.sh" "${DEB_ROOT}/usr/lib/crosspaste/bin/start.sh"
    ln -s ../lib/crosspaste/bin/crosspaste-linux "${DEB_ROOT}/usr/bin/crosspaste-linux"
    ln -s ../lib/crosspaste/bin/crosspaste "${DEB_ROOT}/usr/bin/crosspaste"

    install -m 644 "${LINUX_DIR}/data/com.crosspaste.desktop.desktop" \
        "${DEB_ROOT}/usr/share/applications/com.crosspaste.desktop.desktop"
    install -m 644 "${LINUX_DIR}/data/com.crosspaste.desktop.metainfo.xml" \
        "${DEB_ROOT}/usr/share/metainfo/com.crosspaste.desktop.metainfo.xml"
    install -m 644 "${LINUX_DIR}/data/icons/hicolor/512x512/apps/com.crosspaste.desktop.png" \
        "${DEB_ROOT}/usr/share/icons/hicolor/512x512/apps/com.crosspaste.desktop.png"
    cp "${LINUX_DIR}/data/icons/hicolor/scalable/actions/"*.svg \
        "${DEB_ROOT}/usr/share/icons/hicolor/scalable/actions/"
    install -m 644 "${REPO_ROOT}/LICENSE" "${DEB_ROOT}/usr/share/doc/crosspaste/copyright"
    install -m 644 "${REPO_ROOT}/assets/icons/material/LICENSE" \
        "${DEB_ROOT}/usr/share/doc/crosspaste/LICENSE-material-symbols.txt"
    install -m 644 "${LINUX_DIR}/vendor/gtk4-layer-shell/THIRD_PARTY_NOTICES.txt" \
        "${DEB_ROOT}/usr/share/doc/crosspaste/LICENSE-gtk4-layer-shell.txt"
    if [[ "${HAS_BUNDLED_CROSSMOUSE}" -eq 1 ]]; then
        mkdir -p "${DEB_ROOT}/usr/lib/crosspaste/plugins/com.crosspaste.mouse"
        install -m 755 "${CROSSMOUSE_STAGE}/plugins/com.crosspaste.mouse/crossmouse" \
            "${DEB_ROOT}/usr/lib/crosspaste/plugins/com.crosspaste.mouse/crossmouse"
        install -m 644 "${CROSSMOUSE_STAGE}/plugins/com.crosspaste.mouse/manifest.json" \
            "${DEB_ROOT}/usr/lib/crosspaste/plugins/com.crosspaste.mouse/manifest.json"
        install -m 644 "${CROSSMOUSE_STAGE}/LICENSE-CrossMouse.txt" \
            "${DEB_ROOT}/usr/share/doc/crosspaste/LICENSE-CrossMouse.txt"
        python3 "${REPO_ROOT}/tools/release/bundle_crossmouse.py" render-deb-copyright \
            --version "${CROSSMOUSE_VERSION}" \
            --append-to "${DEB_ROOT}/usr/share/doc/crosspaste/copyright"
    fi

    if [[ -n "${APT_SIGNING_KEY:-}" ]]; then
        echo "==> Embedding signed APT repository subscription into .deb..."
        import_gpg_signing_key APT_SIGNING_KEY
        GPG_CLEANUP_DIRS+=("${GNUPGHOME}")

        mkdir -p \
            "${DEB_ROOT}/etc/apt/sources.list.d" \
            "${DEB_ROOT}/usr/share/keyrings"

        gpg --batch --export "${GPG_FINGERPRINT}" \
            > "${DEB_ROOT}/usr/share/keyrings/crosspaste-archive-keyring.gpg"
        chmod 644 "${DEB_ROOT}/usr/share/keyrings/crosspaste-archive-keyring.gpg"

        APT_SOURCES_SRC="${LINUX_DIR}/packaging/crosspaste.sources"
        APT_SOURCES_DST="${DEB_ROOT}/etc/apt/sources.list.d/crosspaste.sources"
        if [[ -n "${CROSSPASTE_APT_REPO_URL:-}" ]]; then
            validate_repo_url "CROSSPASTE_APT_REPO_URL" "${CROSSPASTE_APT_REPO_URL}"
            awk -v uri="${CROSSPASTE_APT_REPO_URL}" \
                '/^URIs:/ { print "URIs: " uri; next } { print }' \
                "${APT_SOURCES_SRC}" > "${APT_SOURCES_DST}"
        else
            cp "${APT_SOURCES_SRC}" "${APT_SOURCES_DST}"
        fi
        chmod 644 "${APT_SOURCES_DST}"
        printf '/etc/apt/sources.list.d/crosspaste.sources\n' > "${DEB_ROOT}/DEBIAN/conffiles"

        cat > "${DEB_ROOT}/DEBIAN/preinst" <<'EOF'
#!/bin/sh
set -e
# Conveyor 2.x shipped /etc/apt/sources.list.d/crosspaste.sources as a regular
# (non-conffile) file referencing /etc/apt/trusted.gpg.d/crosspaste.asc.
# When upgrading to 3.0.0+ (where crosspaste.sources becomes a conffile and
# crosspaste.asc is removed), move an unmodified Conveyor source aside before
# unpack so dpkg installs the new stable conffile without prompting, while
# preserving any user-customized crosspaste.sources and supporting abort-upgrade.
LEGACY_SRC="/etc/apt/sources.list.d/crosspaste.sources"
LEGACY_BAK="/var/lib/crosspaste-conveyor-sources.bak"
LEGACY_KEY="/etc/apt/trusted.gpg.d/crosspaste.asc"
LEGACY_KEY_BAK="/var/lib/crosspaste-conveyor-keyring.bak"
if [ "$1" = "upgrade" ] && [ -n "${2:-}" ] \
    && dpkg --compare-versions "$2" lt "3.0.0~" \
    && [ -f "${LEGACY_SRC}" ] && [ ! -L "${LEGACY_SRC}" ]; then
    if awk '
        /^[ \t]*$/ { next }
        { lines[++n] = $0 }
        END {
            if (n != 4) exit 1
            if (lines[1] != "Types: deb") exit 1
            if (lines[2] !~ /^URIs: (https:\/\/(oss|downloads)\.crosspaste\.com\/(site|site-native)\/?$|https:\/\/github\.com\/CrossPaste\/)/) exit 1
            if (lines[3] != "Suites: debian/") exit 1
            if (lines[4] != "Signed-By: /etc/apt/trusted.gpg.d/crosspaste.asc") exit 1
            exit 0
        }
    ' "${LEGACY_SRC}"; then
        mv -f "${LEGACY_SRC}" "${LEGACY_BAK}"
    elif [ -f "${LEGACY_KEY}" ] && [ ! -L "${LEGACY_KEY}" ] \
        && grep -Fq "/etc/apt/trusted.gpg.d/crosspaste.asc" "${LEGACY_SRC}"; then
        cp -p "${LEGACY_KEY}" "${LEGACY_KEY_BAK}"
    fi
fi
EOF
        chmod 755 "${DEB_ROOT}/DEBIAN/preinst"
    fi

    INSTALLED_KB="$(du -sk "${DEB_ROOT}/usr" | awk '{ print $1 }')"
    if [[ -d "${DEB_ROOT}/etc" ]]; then
        ETC_KB="$(du -sk "${DEB_ROOT}/etc" | awk '{ print $1 }')"
        INSTALLED_KB="$((INSTALLED_KB + ETC_KB))"
    fi
    DEB_VERSION="${VERSION//-/\~}-${REVISION}"

    cat > "${DEB_ROOT}/DEBIAN/control" <<EOF
Package: crosspaste
Version: ${DEB_VERSION}
Section: utils
Priority: optional
Architecture: ${DEB_ARCH}
Installed-Size: ${INSTALLED_KB}
Depends: libgtk-4-1, libc6, libglib2.0-0, libdbus-1-3, hicolor-icon-theme, curl, ca-certificates
Recommends: tesseract-ocr
Suggests: tesseract-ocr-eng, tesseract-ocr-chi-sim
Maintainer: CrossPaste <support@crosspaste.com>
Homepage: https://crosspaste.com
Description: Universal clipboard history and cross-device sync
 Native GTK4 desktop client and CLI for CrossPaste with end-to-end encrypted
 LAN synchronization, horizontal search strip, floating quick paste panel,
 native rich-text bubble editor, Wayland/X11 integration, and OCR.
EOF

    cat > "${DEB_ROOT}/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if [ "$1" = "configure" ]; then
    rm -f /var/lib/crosspaste-conveyor-sources.bak
    if [ -f /var/lib/crosspaste-conveyor-keyring.bak ]; then
        if [ -f /etc/apt/sources.list.d/crosspaste.sources ] \
            && grep -Fq "/etc/apt/trusted.gpg.d/crosspaste.asc" /etc/apt/sources.list.d/crosspaste.sources \
            && [ ! -e /etc/apt/trusted.gpg.d/crosspaste.asc ]; then
            mkdir -p /etc/apt/trusted.gpg.d
            mv -f /var/lib/crosspaste-conveyor-keyring.bak /etc/apt/trusted.gpg.d/crosspaste.asc
            chmod 644 /etc/apt/trusted.gpg.d/crosspaste.asc
        else
            rm -f /var/lib/crosspaste-conveyor-keyring.bak
        fi
    fi
fi
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk4-update-icon-cache >/dev/null 2>&1; then
    gtk4-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
elif command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
EOF
    chmod 755 "${DEB_ROOT}/DEBIAN/postinst"

    cat > "${DEB_ROOT}/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
if [ "$1" = "abort-upgrade" ]; then
    if [ -f /var/lib/crosspaste-conveyor-sources.bak ] && [ ! -e /etc/apt/sources.list.d/crosspaste.sources ]; then
        mv -f /var/lib/crosspaste-conveyor-sources.bak /etc/apt/sources.list.d/crosspaste.sources
    fi
    rm -f /var/lib/crosspaste-conveyor-keyring.bak
elif [ "$1" = "purge" ]; then
    rm -f /var/lib/crosspaste-conveyor-sources.bak /var/lib/crosspaste-conveyor-keyring.bak
fi
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk4-update-icon-cache >/dev/null 2>&1; then
    gtk4-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
elif command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -t -f /usr/share/icons/hicolor || true
fi
EOF
    chmod 755 "${DEB_ROOT}/DEBIAN/postrm"
    find "${DEB_ROOT}" -type d -exec chmod 0755 {} +

    DEB_PATH="${DIST_DIR}/crosspaste_${DEB_VERSION}_${DEB_ARCH}.deb"
    dpkg-deb --build --root-owner-group "${DEB_ROOT}" "${DEB_PATH}"
    echo "==> Built Debian package: ${DEB_PATH}"
fi

if [[ "${BUILD_RPM}" -eq 1 ]]; then
    RPM_TOP="${WORK_DIR}/rpmbuild"
    mkdir -p "${RPM_TOP}"/{BUILD,BUILDROOT,RPMS,SOURCES,SPECS,SRPMS}
    RPM_STAGE_WORK="${WORK_DIR}/rpm-stage"
    mkdir -p "${RPM_STAGE_WORK}"
    stage_portable_bundle "${RPM_STAGE_WORK}/${BUNDLE_NAME}" "${THIN_CLI_BIN}"
    ARCHIVE_NAME="${BUNDLE_NAME}.tar.gz"
    tar -C "${RPM_STAGE_WORK}" -czf "${RPM_TOP}/SOURCES/${ARCHIVE_NAME}" "${BUNDLE_NAME}"
    RPM_VERSION="${VERSION//-/\~}"
    RPM_EXTRA_DEFINES=()
    if [[ "${HAS_BUNDLED_CROSSMOUSE}" -eq 1 ]]; then
        RPM_EXTRA_DEFINES+=(--define "with_bundled_crossmouse 1")
    fi
    RPM_SIGNED=0

    if [[ -n "${RPM_SIGNING_KEY:-}" ]]; then
        if ! command -v rpmsign >/dev/null 2>&1; then
            echo "error: RPM_SIGNING_KEY is set but rpmsign (rpm-sign package) is not installed" >&2
            exit 1
        fi
        echo "==> Importing RPM_SIGNING_KEY and embedding dnf repository subscription..."
        import_gpg_signing_key RPM_SIGNING_KEY
        GPG_CLEANUP_DIRS+=("${GNUPGHOME}")

        gpg --batch --armor --export "${GPG_FINGERPRINT}" \
            > "${RPM_TOP}/SOURCES/RPM-GPG-KEY-CrossPaste"
        RPM_REPO_SRC="${LINUX_DIR}/packaging/crosspaste.repo"
        RPM_REPO_DST="${RPM_TOP}/SOURCES/crosspaste.repo"
        if [[ -n "${CROSSPASTE_RPM_REPO_URL:-}" ]]; then
            validate_repo_url "CROSSPASTE_RPM_REPO_URL" "${CROSSPASTE_RPM_REPO_URL}"
            awk -v url="${CROSSPASTE_RPM_REPO_URL}" \
                '/^baseurl=/ { print "baseurl=" url; next } { print }' \
                "${RPM_REPO_SRC}" > "${RPM_REPO_DST}"
        else
            cp "${RPM_REPO_SRC}" "${RPM_REPO_DST}"
        fi
        RPM_EXTRA_DEFINES+=(--define "with_repo_config 1")
        RPM_SIGNED=1
    fi

    rpmbuild -bb "${LINUX_DIR}/packaging/crosspaste.spec" \
        --target "${RPM_ARCH}" \
        --define "_topdir ${RPM_TOP}" \
        --define "_tmppath ${WORK_DIR}" \
        --define "app_version ${RPM_VERSION}" \
        --define "app_revision ${REVISION}" \
        --define "archive_name ${ARCHIVE_NAME}" \
        "${RPM_EXTRA_DEFINES[@]}"

    RPM_SRC="${RPM_TOP}/RPMS/${RPM_ARCH}/crosspaste-${RPM_VERSION}-${REVISION}.${RPM_ARCH}.rpm"
    if [[ ! -f "${RPM_SRC}" ]]; then
        echo "error: expected built RPM at ${RPM_SRC}" >&2
        exit 1
    fi

    if [[ "${RPM_SIGNED}" -eq 1 ]]; then
        echo "==> Signing RPM with GPG key ${GPG_FINGERPRINT}..."
        rpmsign \
            --define "_gpg_name ${GPG_FINGERPRINT}" \
            --define "_gpg_path ${GNUPGHOME}" \
            --addsign "${RPM_SRC}"

        # Verify signature against an isolated temporary rpmdb (works without root).
        VERIFY_RPMDB="${WORK_DIR}/verify-rpmdb"
        mkdir -p "${VERIFY_RPMDB}"
        rpm --dbpath "${VERIFY_RPMDB}" --initdb
        rpm --dbpath "${VERIFY_RPMDB}" --import "${RPM_TOP}/SOURCES/RPM-GPG-KEY-CrossPaste"
        rpm --dbpath "${VERIFY_RPMDB}" -K "${RPM_SRC}" | grep -F 'digests signatures OK'
    fi

    RPM_PATH="${DIST_DIR}/$(basename "${RPM_SRC}")"
    cp "${RPM_SRC}" "${RPM_PATH}"
    echo "==> Built RPM package: ${RPM_PATH}"
fi

is_appimage_excluded_lib() {
    case "$1" in
        ld-linux*.so*|\
        libc.so.*|libm.so.*|libdl.so.*|libpthread.so.*|librt.so.*|\
        libresolv.so.*|libutil.so.*|libanl.so.*|libcrypt.so.*|libnsl.so.*|libnss_*.so.*|\
        libgcc_s.so.*|libstdc++.so.*|\
        libGL.so.*|libGLX.so.*|libGLdispatch.so.*|libEGL.so.*|\
        libGLESv1_CM.so.*|libGLESv2.so.*|libOpenGL.so.*|\
        libdrm.so.*|libgbm.so.*|libvulkan.so.*)
            return 0
            ;;
        *)
            return 1
            ;;
    esac
}

bundle_appimage_runtime() {
    local appdir="$1"
    local lib_dir="${appdir}/usr/lib"
    local loaders_dir="${lib_dir}/gdk-pixbuf-2.0/loaders"
    local schemas_dir="${appdir}/usr/share/glib-2.0/schemas"
    mkdir -p "${lib_dir}" "${loaders_dir}" "${schemas_dir}"

    # Bundle GDK-Pixbuf loaders (including SVG/PNG/GIF/TIFF) and generate a relocatable cache template.
    local host_loaders_cache=""
    host_loaders_cache="$(find /usr/lib /usr/lib64 -maxdepth 5 -path '*/gdk-pixbuf-2.0/*/loaders.cache' 2>/dev/null | head -n 1 || true)"
    if [[ -n "${host_loaders_cache}" && -f "${host_loaders_cache}" ]]; then
        local host_loaders_dir
        host_loaders_dir="$(dirname "${host_loaders_cache}")/loaders"
        if [[ -d "${host_loaders_dir}" ]]; then
            find "${host_loaders_dir}" -maxdepth 1 -type f -name '*.so' -exec cp -L {} "${loaders_dir}/" \;
            sed "s|${host_loaders_dir}|@APPDIR_LOADERS@|g" "${host_loaders_cache}" \
                > "${lib_dir}/gdk-pixbuf-2.0/loaders.cache.in"
        fi
    fi

    # Bundle GLib compiled schemas (required by GTK4 dialogs/settings on hosts without GTK4).
    if [[ -f /usr/share/glib-2.0/schemas/gschemas.compiled ]]; then
        cp -L /usr/share/glib-2.0/schemas/gschemas.compiled "${schemas_dir}/gschemas.compiled"
    fi

    # Fixed-point ldd closure for GUI binary and bundled GDK-Pixbuf loader modules.
    local scan_targets=("${appdir}/usr/bin/crosspaste-linux")
    local loader
    for loader in "${loaders_dir}"/*.so; do
        [[ -f "${loader}" ]] && scan_targets+=("${loader}")
    done

    local changed=1
    while [[ "${changed}" -eq 1 ]]; do
        changed=0
        local target
        for target in "${scan_targets[@]}"; do
            [[ -f "${target}" ]] || continue
            while IFS= read -r line; do
                # Parse lines of the form: "libfoo.so.1 => /path/to/libfoo.so.1 (0x...)"
                case "${line}" in
                    *" => /"*)
                        local soname resolved
                        soname="$(printf '%s\n' "${line}" | awk '{ print $1 }')"
                        resolved="$(printf '%s\n' "${line}" | awk '{ print $3 }')"
                        [[ -n "${soname}" && -f "${resolved}" ]] || continue
                        if is_appimage_excluded_lib "${soname}"; then
                            continue
                        fi
                        if [[ ! -f "${lib_dir}/${soname}" ]]; then
                            cp -L "${resolved}" "${lib_dir}/${soname}"
                            chmod 0644 "${lib_dir}/${soname}"
                            scan_targets+=("${lib_dir}/${soname}")
                            changed=1
                        fi
                        ;;
                esac
            done < <(ldd "${target}" 2>/dev/null || true)
        done
    done

    if [[ ! -f "${lib_dir}/libgtk-4.so.1" ]]; then
        echo "error: failed to bundle libgtk-4.so.1 into AppDir (${lib_dir})" >&2
        exit 1
    fi

    # Ensure any bundled CrossMouse plugin binary resolves its non-system shared libraries
    # (such as libgtk-4.so.1 / libcairo.so.2) from AppImage's bundled usr/lib even on hosts
    # without system GTK4. Use readelf -d (static ELF inspection) rather than ldd so the check
    # works reliably even when the plugin targets a newer glibc than the EL9 build container.
    local cm_bin="${appdir}/usr/lib/crosspaste/plugins/com.crosspaste.mouse/crossmouse"
    if [[ -f "${cm_bin}" ]]; then
        if command -v readelf >/dev/null 2>&1; then
            local cm_extra_targets=()
            local cm_soname
            while IFS= read -r cm_soname; do
                [[ -n "${cm_soname}" ]] || continue
                if is_appimage_excluded_lib "${cm_soname}"; then
                    continue
                fi
                if [[ ! -f "${lib_dir}/${cm_soname}" ]]; then
                    local host_lib=""
                    if command -v ldconfig >/dev/null 2>&1; then
                        host_lib="$(ldconfig -p 2>/dev/null | awk -v s="${cm_soname}" '$1 == s { print $NF; exit }' || true)"
                    fi
                    if [[ -z "${host_lib}" || ! -f "${host_lib}" ]]; then
                        local candidate_dir
                        for candidate_dir in /usr/lib64 /lib64 /usr/lib /usr/lib/x86_64-linux-gnu /usr/lib/aarch64-linux-gnu; do
                            if [[ -f "${candidate_dir}/${cm_soname}" ]]; then
                                host_lib="${candidate_dir}/${cm_soname}"
                                break
                            fi
                        done
                    fi
                    if [[ -z "${host_lib}" || ! -f "${host_lib}" ]]; then
                        echo "error: bundled CrossMouse requires '${cm_soname}', which is missing from AppDir (${lib_dir}) and host library paths" >&2
                        exit 1
                    fi
                    cp -L "${host_lib}" "${lib_dir}/${cm_soname}"
                    chmod 0644 "${lib_dir}/${cm_soname}"
                    cm_extra_targets+=("${lib_dir}/${cm_soname}")
                fi
            done < <(
                LC_ALL=C readelf -d "${cm_bin}" 2>/dev/null \
                    | sed -n 's/.*(NEEDED)[[:space:]]*Shared library: \[\([^]]*\)\].*/\1/p'
            )

            local extra_changed=1
            while [[ "${extra_changed}" -eq 1 && "${#cm_extra_targets[@]}" -gt 0 ]]; do
                extra_changed=0
                local extra_target
                for extra_target in "${cm_extra_targets[@]}"; do
                    while IFS= read -r line; do
                        case "${line}" in
                            *" => /"*)
                                local soname resolved
                                soname="$(printf '%s\n' "${line}" | awk '{ print $1 }')"
                                resolved="$(printf '%s\n' "${line}" | awk '{ print $3 }')"
                                [[ -n "${soname}" && -f "${resolved}" ]] || continue
                                if is_appimage_excluded_lib "${soname}"; then
                                    continue
                                fi
                                if [[ ! -f "${lib_dir}/${soname}" ]]; then
                                    cp -L "${resolved}" "${lib_dir}/${soname}"
                                    chmod 0644 "${lib_dir}/${soname}"
                                    cm_extra_targets+=("${lib_dir}/${soname}")
                                    extra_changed=1
                                fi
                                ;;
                        esac
                    done < <(ldd "${extra_target}" 2>/dev/null || true)
                done
            done
        fi
    fi

    # Prefer ELF RUNPATH when patchelf is installed so bundled GTK4 libs never pollute
    # LD_LIBRARY_PATH for child host processes (curl, xdg-open, tesseract, host tools).
    # Patch the bundled CrossMouse plugin binary explicitly so it resolves bundled usr/lib
    # via $ORIGIN/../../.. even though AppRun skips exporting LD_LIBRARY_PATH and plugin
    # launching strips LD_LIBRARY_PATH from the inherited environment.
    if command -v patchelf >/dev/null 2>&1; then
        patchelf --set-rpath '$ORIGIN/../lib' "${appdir}/usr/bin/crosspaste-linux"
        if [[ -f "${cm_bin}" ]]; then
            patchelf --set-rpath '$ORIGIN/../../..' "${cm_bin}"
        fi
        local lib_file
        for lib_file in "${lib_dir}"/*.so*; do
            [[ -f "${lib_file}" ]] && patchelf --set-rpath '$ORIGIN' "${lib_file}" || true
        done
        for loader in "${loaders_dir}"/*.so; do
            [[ -f "${loader}" ]] && patchelf --set-rpath '$ORIGIN/../..' "${loader}" || true
        done
        touch "${lib_dir}/.rpath-patched"
    elif [[ -f "${cm_bin}" ]]; then
        echo "error: patchelf is required to build an AppImage with bundled CrossMouse (plugin launching strips LD_LIBRARY_PATH, so bundled CrossMouse requires ELF RUNPATH '\$ORIGIN/../../..')" >&2
        exit 1
    fi
}

check_appimage_glibc_baseline() {
    local appdir="$1"
    local raw_limit="${CROSSPASTE_APPIMAGE_MAX_GLIBC:-}"
    local limit=""

    if [[ -n "${raw_limit}" ]]; then
        limit="${raw_limit#GLIBC_}"
        if [[ ! "${limit}" =~ ^[0-9]+\.[0-9]+(\.[0-9]+)?$ ]]; then
            echo "error: invalid CROSSPASTE_APPIMAGE_MAX_GLIBC value: ${raw_limit} (expected e.g. 2.34)" >&2
            exit 1
        fi
        if ! command -v readelf >/dev/null 2>&1; then
            echo "error: CROSSPASTE_APPIMAGE_MAX_GLIBC=${limit} requested, but readelf is not installed" >&2
            exit 1
        fi
    elif ! command -v readelf >/dev/null 2>&1; then
        return 0
    fi

    local max_glibc=""
    local max_file=""
    local elf
    for elf in \
        "${appdir}/usr/bin/crosspaste-linux" \
        "${appdir}/usr/bin/crosspaste" \
        "${appdir}/usr/lib/"*.so* \
        "${appdir}/usr/lib/gdk-pixbuf-2.0/loaders/"*.so; do
        [[ -f "${elf}" ]] || continue
        local readelf_out
        if ! readelf_out="$(LC_ALL=C readelf -V "${elf}" 2>/dev/null)"; then
            if [[ -n "${limit}" ]]; then
                echo "error: readelf failed while scanning ${elf} for CROSSPASTE_APPIMAGE_MAX_GLIBC=${limit}" >&2
                exit 1
            fi
            continue
        fi
        local file_max
        file_max="$(
            printf '%s\n' "${readelf_out}" \
                | grep -oE 'GLIBC_[0-9]+\.[0-9]+(\.[0-9]+)?' \
                | sed 's/^GLIBC_//' \
                | sort -Vu \
                | tail -n 1 || true
        )"
        [[ -n "${file_max}" ]] || continue
        if [[ -z "${max_glibc}" ]]; then
            max_glibc="${file_max}"
            max_file="$(basename "${elf}")"
        else
            local highest
            highest="$(printf '%s\n%s\n' "${max_glibc}" "${file_max}" | sort -V | tail -n 1)"
            if [[ "${highest}" != "${max_glibc}" ]]; then
                max_glibc="${file_max}"
                max_file="$(basename "${elf}")"
            fi
        fi
    done

    if [[ -z "${max_glibc}" ]]; then
        if [[ -n "${limit}" ]]; then
            echo "error: unable to determine GLIBC version requirements while enforcing CROSSPASTE_APPIMAGE_MAX_GLIBC=${limit}" >&2
            exit 1
        fi
        return 0
    fi

    echo "==> AppImage bundled ELF max glibc requirement: GLIBC_${max_glibc} (${max_file})"
    if [[ -n "${limit}" ]]; then
        local highest
        highest="$(printf '%s\n%s\n' "${limit}" "${max_glibc}" | sort -V | tail -n 1)"
        if [[ "${highest}" != "${limit}" ]]; then
            echo "error: AppImage requires GLIBC_${max_glibc} (from ${max_file}), exceeding CROSSPASTE_APPIMAGE_MAX_GLIBC=${limit}. Build on a distro whose glibc is <= ${limit}." >&2
            exit 1
        fi
    fi
}

if [[ "${BUILD_APPIMAGE}" -eq 1 ]]; then
    APPDIR="${WORK_DIR}/CrossPaste.AppDir"
    mkdir -p \
        "${APPDIR}/usr/bin" \
        "${APPDIR}/usr/share/applications" \
        "${APPDIR}/usr/share/metainfo" \
        "${APPDIR}/usr/share/icons/hicolor/512x512/apps" \
        "${APPDIR}/usr/share/icons/hicolor/scalable/actions" \
        "${APPDIR}/usr/share/licenses/crosspaste"

    install -m 755 "${GUI_BIN}" "${APPDIR}/usr/bin/crosspaste-linux"
    install -m 755 "${THIN_CLI_BIN}" "${APPDIR}/usr/bin/crosspaste"
    install -m 755 "${LINUX_DIR}/data/linux_start.sh" "${APPDIR}/usr/bin/start.sh"
    install -m 644 "${LINUX_DIR}/data/com.crosspaste.desktop.desktop" \
        "${APPDIR}/usr/share/applications/com.crosspaste.desktop.desktop"
    install -m 644 "${LINUX_DIR}/data/com.crosspaste.desktop.metainfo.xml" \
        "${APPDIR}/usr/share/metainfo/com.crosspaste.desktop.metainfo.xml"
    install -m 644 "${LINUX_DIR}/data/icons/hicolor/512x512/apps/com.crosspaste.desktop.png" \
        "${APPDIR}/usr/share/icons/hicolor/512x512/apps/com.crosspaste.desktop.png"
    cp "${LINUX_DIR}/data/icons/hicolor/scalable/actions/"*.svg \
        "${APPDIR}/usr/share/icons/hicolor/scalable/actions/"
    install -m 644 "${REPO_ROOT}/LICENSE" "${APPDIR}/usr/share/licenses/crosspaste/LICENSE"
    install -m 644 "${REPO_ROOT}/assets/icons/material/LICENSE" \
        "${APPDIR}/usr/share/licenses/crosspaste/LICENSE-material-symbols.txt"
    install -m 644 "${LINUX_DIR}/vendor/gtk4-layer-shell/THIRD_PARTY_NOTICES.txt" \
        "${APPDIR}/usr/share/licenses/crosspaste/LICENSE-gtk4-layer-shell.txt"
    if [[ "${HAS_BUNDLED_CROSSMOUSE}" -eq 1 ]]; then
        mkdir -p "${APPDIR}/usr/lib/crosspaste/plugins/com.crosspaste.mouse"
        install -m 755 "${CROSSMOUSE_STAGE}/plugins/com.crosspaste.mouse/crossmouse" \
            "${APPDIR}/usr/lib/crosspaste/plugins/com.crosspaste.mouse/crossmouse"
        install -m 644 "${CROSSMOUSE_STAGE}/plugins/com.crosspaste.mouse/manifest.json" \
            "${APPDIR}/usr/lib/crosspaste/plugins/com.crosspaste.mouse/manifest.json"
        install -m 644 "${CROSSMOUSE_STAGE}/LICENSE-CrossMouse.txt" \
            "${APPDIR}/usr/share/licenses/crosspaste/LICENSE-CrossMouse.txt"
    fi

    echo "==> Bundling GTK4 runtime libraries, GDK-Pixbuf loaders, and GLib schemas into AppDir..."
    bundle_appimage_runtime "${APPDIR}"
    check_appimage_glibc_baseline "${APPDIR}"

    # Top-level AppImage entrypoints & metadata.
    install -m 644 "${LINUX_DIR}/data/com.crosspaste.desktop.desktop" \
        "${APPDIR}/com.crosspaste.desktop.desktop"
    install -m 644 "${LINUX_DIR}/data/icons/hicolor/512x512/apps/com.crosspaste.desktop.png" \
        "${APPDIR}/com.crosspaste.desktop.png"
    ln -s com.crosspaste.desktop.png "${APPDIR}/.DirIcon"

    cat > "${APPDIR}/AppRun" <<'EOF'
#!/bin/sh
set -eu
HERE="$(dirname "$(readlink -f "$0")")"
export XDG_DATA_DIRS="${HERE}/usr/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
case "$(basename "${ARGV0:-$0}")" in
    crosspaste)
        exec "${HERE}/usr/bin/crosspaste" "$@"
        ;;
esac
if [ "${1:-}" = "--cli" ]; then
    shift
    exec "${HERE}/usr/bin/crosspaste" "$@"
fi
if [ ! -f "${HERE}/usr/lib/.rpath-patched" ]; then
    export LD_LIBRARY_PATH="${HERE}/usr/lib${LD_LIBRARY_PATH:+:${LD_LIBRARY_PATH}}"
fi
if [ -d "${HERE}/usr/share/glib-2.0/schemas" ]; then
    export GSETTINGS_SCHEMA_DIR="${HERE}/usr/share/glib-2.0/schemas${GSETTINGS_SCHEMA_DIR:+:${GSETTINGS_SCHEMA_DIR}}"
fi
if [ -f "${HERE}/usr/lib/gdk-pixbuf-2.0/loaders.cache.in" ]; then
    CACHE_BASE="${XDG_CACHE_HOME:-${HOME:-/tmp}/.cache}/crosspaste"
    if mkdir -p "${CACHE_BASE}" 2>/dev/null; then
        CACHE_FILE="${CACHE_BASE}/appimage-pixbuf-loaders.cache"
        CACHE_TMP="${CACHE_FILE}.tmp.$$"
        if sed "s|@APPDIR_LOADERS@|${HERE}/usr/lib/gdk-pixbuf-2.0/loaders|g" \
            "${HERE}/usr/lib/gdk-pixbuf-2.0/loaders.cache.in" > "${CACHE_TMP}" 2>/dev/null; then
            mv -f "${CACHE_TMP}" "${CACHE_FILE}" 2>/dev/null && export GDK_PIXBUF_MODULE_FILE="${CACHE_FILE}"
        fi
        rm -f "${CACHE_TMP}" 2>/dev/null || true
    fi
fi
exec "${HERE}/usr/bin/crosspaste-linux" "$@"
EOF
    chmod 755 "${APPDIR}/AppRun"

    APPIMAGE_PATH="${DIST_DIR}/crosspaste-${VERSION}-linux-${ARCH_LABEL}.AppImage"
    env -u RPM_SIGNING_KEY -u APT_SIGNING_KEY \
        APPIMAGE_EXTRACT_AND_RUN=1 ARCH="${APPIMAGE_ARCH}" "${APPIMAGETOOL_BIN}" \
        "${APPDIR}" "${APPIMAGE_PATH}"
    echo "==> Built AppImage: ${APPIMAGE_PATH}"
fi
