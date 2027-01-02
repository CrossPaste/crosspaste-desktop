#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
MACOS_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
REPO_ROOT="$(cd "${MACOS_DIR}/../.." && pwd)"

PROFILE="debug"
ARCH="native"
FORMATS="app"
APP_VERSION="${CROSSPASTE_APP_VERSION:-}"
REVISION="${CROSSPASTE_REVISION:-}"
BUNDLE_VERSION="${CROSSPASTE_BUNDLE_VERSION:-}"
BUNDLE_ID="${CROSSPASTE_BUNDLE_ID:-}"
SPARKLE_FEED_URL="${CROSSPASTE_SPARKLE_FEED_URL:-}"
SPARKLE_PUBLIC_ED_KEY="${CROSSPASTE_SPARKLE_PUBLIC_ED_KEY:-}"
ENTITLEMENTS="${MACOS_DIR}/packaging/CrossPaste.entitlements"
SIGN_IDENTITY="${CROSSPASTE_CODESIGN_IDENTITY:-}"
KEYCHAIN_PATH="${CROSSPASTE_CODESIGN_KEYCHAIN:-}"
DIST_DIR="${MACOS_DIR}/dist"
HARDENED_RUNTIME="auto"
STRIP_BINARIES="auto"
NOTARIZE=0
PREFER_DEV_ID=0
STRICT_SIGN=0
NOTARY_KEY_PATH="${AUTH_KEY_FILE_PATH:-${CROSSPASTE_NOTARY_KEY_PATH:-}}"
NOTARY_KEY_ID="${KEY_ID:-${CROSSPASTE_NOTARY_KEY_ID:-}}"
NOTARY_ISSUER_ID="${ISSUER_ID:-${CROSSPASTE_NOTARY_ISSUER_ID:-}}"
NOTARY_PROFILE="${CROSSPASTE_NOTARY_PROFILE:-}"
BUNDLED_CROSSMOUSE_DIR="${CROSSPASTE_BUNDLED_CROSSMOUSE_DIR:-}"
BUNDLED_CROSSMOUSE_TAG="${CROSSPASTE_BUNDLED_CROSSMOUSE_TAG:-}"
BUNDLED_CROSSMOUSE_MANIFEST_URL="${CROSSPASTE_BUNDLED_CROSSMOUSE_MANIFEST_URL:-}"
BUNDLED_CROSSMOUSE_REPO="${CROSSPASTE_BUNDLED_CROSSMOUSE_REPO:-CrossPaste/crossmouse}"
BUNDLED_CROSSMOUSE_METADATA_OUT=""

usage() {
    cat >&2 <<EOF
Usage: $0 [debug|release] [options]

Options:
  --arch native|arm64|x86_64|universal
                                Target macOS architecture (default: native).
  --formats app|zip|dmg|all     Packaging outputs (default: app; 'all' builds .app, Sparkle .zip, and .dmg).
  --version <x.y.z>             SemVer release version; validated against Cargo.toml workspace version.
  --revision <0..65535>         Numeric revision; sets CFBundleVersion to <version>.<revision>.
  --bundle-version <ver>        Explicit CFBundleVersion override (env: CROSSPASTE_BUNDLE_VERSION).
  --bundle-id <id>              Override CFBundleIdentifier (default: Info.plist 'com.crosspaste.mac').
  --sparkle-feed-url <url>      Override SUFeedURL (env: CROSSPASTE_SPARKLE_FEED_URL).
  --sparkle-public-ed-key <b64> Embed 32-byte Base64 Ed25519 SUPublicEDKey (env: CROSSPASTE_SPARKLE_PUBLIC_ED_KEY).
  --entitlements <path>         Entitlements plist for Hardened Runtime signing.
  --sign-identity <id>          Codesign identity (name, SHA-1, or '-').
  --keychain <path>             Optional keychain path for codesign.
  --hardened-runtime            Enable Hardened Runtime (--options runtime --timestamp).
  --no-hardened-runtime         Disable Hardened Runtime.
  --prefer-developer-id         Prefer Developer ID Application when auto-detecting signing identity.
  --strict-sign                 Fail if signing fails instead of falling back to ad-hoc.
  --notarize                    Notarize and staple CrossPaste.app (before zipping) and .dmg.
  --notary-key-path <p8>        App Store Connect API .p8 path (env: AUTH_KEY_FILE_PATH).
  --notary-key-id <id>          App Store Connect API Key ID (env: KEY_ID).
  --notary-issuer-id <uuid>     App Store Connect API Issuer ID (env: ISSUER_ID).
  --notary-profile <name>       xcrun notarytool keychain profile name.
  --bundled-crossmouse-dir <d>  Optional local CrossMouse release dir (default: omitted -> pure AGPL-3.0).
  --bundled-crossmouse-tag <t>  Optional CrossMouse GitHub Release tag (e.g. v0.1.0).
  --bundled-crossmouse-manifest-url <u>
                                Optional HTTPS URL to CrossMouse release-manifest.json.
  --bundled-crossmouse-repo <r> GitHub repo for --bundled-crossmouse-tag (default: CrossPaste/crossmouse).
  --bundled-crossmouse-metadata-out <p>
                                Optional output path for bundled-plugins metadata JSON.
  --strip / --no-strip          Strip unneeded symbols from release binaries (default: strip on release).
  --dist-dir <dir>              Output directory for .zip/.dmg packages (default: apps/macos/dist).
  -h, --help                    Show this help.
EOF
    exit 1
}

if [[ $# -gt 0 && "${1}" != -* ]]; then
    PROFILE="$1"
    shift
fi

while [[ $# -gt 0 ]]; do
    case "$1" in
        --arch)
            [[ $# -ge 2 ]] || usage
            ARCH="$2"
            shift 2
            ;;
        --formats)
            [[ $# -ge 2 ]] || usage
            FORMATS="$2"
            shift 2
            ;;
        --version)
            [[ $# -ge 2 ]] || usage
            APP_VERSION="$2"
            shift 2
            ;;
        --revision)
            [[ $# -ge 2 ]] || usage
            REVISION="$2"
            shift 2
            ;;
        --bundle-version)
            [[ $# -ge 2 ]] || usage
            BUNDLE_VERSION="$2"
            shift 2
            ;;
        --bundle-id)
            [[ $# -ge 2 ]] || usage
            BUNDLE_ID="$2"
            shift 2
            ;;
        --sparkle-feed-url)
            [[ $# -ge 2 ]] || usage
            SPARKLE_FEED_URL="$2"
            shift 2
            ;;
        --sparkle-public-ed-key)
            [[ $# -ge 2 ]] || usage
            SPARKLE_PUBLIC_ED_KEY="$2"
            shift 2
            ;;
        --entitlements)
            [[ $# -ge 2 ]] || usage
            ENTITLEMENTS="$2"
            shift 2
            ;;
        --sign-identity)
            [[ $# -ge 2 ]] || usage
            SIGN_IDENTITY="$2"
            shift 2
            ;;
        --keychain)
            [[ $# -ge 2 ]] || usage
            KEYCHAIN_PATH="$2"
            shift 2
            ;;
        --hardened-runtime)
            HARDENED_RUNTIME="yes"
            shift
            ;;
        --no-hardened-runtime)
            HARDENED_RUNTIME="no"
            shift
            ;;
        --prefer-developer-id)
            PREFER_DEV_ID=1
            shift
            ;;
        --strict-sign)
            STRICT_SIGN=1
            shift
            ;;
        --notarize)
            NOTARIZE=1
            HARDENED_RUNTIME="yes"
            PREFER_DEV_ID=1
            STRICT_SIGN=1
            shift
            ;;
        --notary-key-path)
            [[ $# -ge 2 ]] || usage
            NOTARY_KEY_PATH="$2"
            shift 2
            ;;
        --notary-key-id)
            [[ $# -ge 2 ]] || usage
            NOTARY_KEY_ID="$2"
            shift 2
            ;;
        --notary-issuer-id)
            [[ $# -ge 2 ]] || usage
            NOTARY_ISSUER_ID="$2"
            shift 2
            ;;
        --notary-profile)
            [[ $# -ge 2 ]] || usage
            NOTARY_PROFILE="$2"
            shift 2
            ;;
        --bundled-crossmouse-dir)
            [[ $# -ge 2 ]] || usage
            BUNDLED_CROSSMOUSE_DIR="$2"
            shift 2
            ;;
        --bundled-crossmouse-tag)
            [[ $# -ge 2 ]] || usage
            BUNDLED_CROSSMOUSE_TAG="$2"
            shift 2
            ;;
        --bundled-crossmouse-manifest-url)
            [[ $# -ge 2 ]] || usage
            BUNDLED_CROSSMOUSE_MANIFEST_URL="$2"
            shift 2
            ;;
        --bundled-crossmouse-repo)
            [[ $# -ge 2 ]] || usage
            BUNDLED_CROSSMOUSE_REPO="$2"
            shift 2
            ;;
        --bundled-crossmouse-metadata-out)
            [[ $# -ge 2 ]] || usage
            BUNDLED_CROSSMOUSE_METADATA_OUT="$2"
            shift 2
            ;;
        --strip)
            STRIP_BINARIES="yes"
            shift
            ;;
        --no-strip)
            STRIP_BINARIES="no"
            shift
            ;;
        --dist-dir)
            [[ $# -ge 2 ]] || usage
            DIST_DIR="$2"
            shift 2
            ;;
        -h|--help)
            usage
            ;;
        *)
            echo "error: unknown option '$1'" >&2
            usage
            ;;
    esac
done

if [[ "${PROFILE}" != "debug" && "${PROFILE}" != "release" ]]; then
    usage
fi

case "${ARCH}" in
    native|arm64|x86_64|universal) ;;
    *)
        echo "error: unsupported --arch '${ARCH}' (expected native, arm64, x86_64, or universal)" >&2
        exit 1
        ;;
esac

case "${FORMATS}" in
    app|zip|dmg|all) ;;
    *)
        echo "error: unsupported --formats '${FORMATS}' (expected app, zip, dmg, or all)" >&2
        exit 1
        ;;
esac

if [[ "${STRIP_BINARIES}" == "auto" ]]; then
    if [[ "${PROFILE}" == "release" ]]; then
        STRIP_BINARIES="yes"
    else
        STRIP_BINARIES="no"
    fi
fi

# Read workspace version from root Cargo.toml so bundle metadata stays aligned with Rust crates.
WORKSPACE_VERSION="$(python3 -c '
import re, sys
from pathlib import Path
text = Path(sys.argv[1]).read_text(encoding="utf-8")
in_ws = False
for line in text.splitlines():
    s = line.strip()
    if s.startswith("["):
        in_ws = (s == "[workspace.package]")
        continue
    if in_ws and s.startswith("version"):
        m = re.search(r"\"([^\"]+)\"", s)
        if m:
            print(m.group(1))
            sys.exit(0)
sys.exit(1)
' "${REPO_ROOT}/Cargo.toml")"

if [[ -n "${APP_VERSION}" && "${APP_VERSION}" != "${WORKSPACE_VERSION}" ]]; then
    echo "error: requested --version '${APP_VERSION}' does not match Cargo.toml workspace version '${WORKSPACE_VERSION}'. Bump Cargo.toml first." >&2
    exit 1
fi
APP_VERSION="${APP_VERSION:-${WORKSPACE_VERSION}}"

if [[ -n "${REVISION}" ]]; then
    if [[ ! "${REVISION}" =~ ^(0|[1-9][0-9]*)$ ]] || (( 10#${REVISION} < 0 || 10#${REVISION} > 65535 )); then
        echo "error: invalid --revision '${REVISION}' (expected canonical decimal integer 0..65535 without leading zeros)" >&2
        exit 1
    fi
    if [[ -z "${BUNDLE_VERSION}" ]]; then
        BUNDLE_VERSION="${APP_VERSION}.${REVISION}"
    fi
fi

if [[ -n "${SPARKLE_PUBLIC_ED_KEY}" ]]; then
    # Validate Base64 32-byte Ed25519 public key before building.
    python3 -c '
import base64, sys
raw = base64.b64decode(sys.argv[1].strip(), validate=True)
if len(raw) != 32:
    raise SystemExit(f"error: SUPublicEDKey must decode to 32 bytes (got {len(raw)})")
' "${SPARKLE_PUBLIC_ED_KEY}"
    if [[ -z "${BUNDLE_VERSION}" ]]; then
        echo "error: --revision or CROSSPASTE_BUNDLE_VERSION must be set to a monotonically increasing build version when SUPublicEDKey is configured (Sparkle compares CFBundleVersion)" >&2
        exit 1
    fi
fi

HOST_ARCH="$(uname -m)"
if [[ "${ARCH}" == "native" ]]; then
    OUTPUT_ARCH="${HOST_ARCH}"
else
    OUTPUT_ARCH="${ARCH}"
fi

CROSSMOUSE_SOURCE_COUNT=0
[[ -n "${BUNDLED_CROSSMOUSE_DIR}" ]] && CROSSMOUSE_SOURCE_COUNT=$((CROSSMOUSE_SOURCE_COUNT + 1))
[[ -n "${BUNDLED_CROSSMOUSE_TAG}" ]] && CROSSMOUSE_SOURCE_COUNT=$((CROSSMOUSE_SOURCE_COUNT + 1))
[[ -n "${BUNDLED_CROSSMOUSE_MANIFEST_URL}" ]] && CROSSMOUSE_SOURCE_COUNT=$((CROSSMOUSE_SOURCE_COUNT + 1))
if (( CROSSMOUSE_SOURCE_COUNT > 1 )); then
    echo "error: specify at most one of --bundled-crossmouse-dir, --bundled-crossmouse-tag, or --bundled-crossmouse-manifest-url" >&2
    exit 1
fi

TEMP_DIRS=()
cleanup_build_temps() {
    local exit_code=$?
    local d
    if (( ${#TEMP_DIRS[@]} > 0 )); then
        for d in "${TEMP_DIRS[@]}"; do
            if [[ -n "${d}" && -d "${d}" ]]; then
                rm -rf "${d}"
            fi
        done
    fi
    return "${exit_code}"
}
trap cleanup_build_temps EXIT

# Fail-closed before compiling if optional CrossMouse injection is requested and invalid.
CROSSMOUSE_STAGE=""
if (( CROSSMOUSE_SOURCE_COUNT == 1 )); then
    CROSSMOUSE_STAGE="$(mktemp -d)"
    TEMP_DIRS+=("${CROSSMOUSE_STAGE}")
    CM_ARGS=(
        prepare
        --platform macos
        --arch "${OUTPUT_ARCH}"
        --app-version "${APP_VERSION}"
        --output-dir "${CROSSMOUSE_STAGE}"
    )
    if [[ -n "${BUNDLED_CROSSMOUSE_DIR}" ]]; then
        CM_ARGS+=(--source-dir "${BUNDLED_CROSSMOUSE_DIR}")
    elif [[ -n "${BUNDLED_CROSSMOUSE_TAG}" ]]; then
        CM_ARGS+=(--release-tag "${BUNDLED_CROSSMOUSE_TAG}" --repo "${BUNDLED_CROSSMOUSE_REPO}")
    else
        CM_ARGS+=(--manifest-url "${BUNDLED_CROSSMOUSE_MANIFEST_URL}")
    fi
    if [[ "${NOTARIZE}" -eq 1 ]]; then
        CM_ARGS+=(--require-signed --require-notarized)
    fi
    if [[ -n "${BUNDLED_CROSSMOUSE_METADATA_OUT}" ]]; then
        CM_ARGS+=(--metadata-out "${BUNDLED_CROSSMOUSE_METADATA_OUT}")
    fi
    echo "==> Preparing verified bundled CrossMouse plugin (${OUTPUT_ARCH})..."
    python3 "${REPO_ROOT}/tools/release/bundle_crossmouse.py" "${CM_ARGS[@]}"
fi

export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-14.0}"

"${SCRIPT_DIR}/gen-bindings.sh" "${PROFILE}" --arch "${ARCH}"

CARGO_FLAGS=()
if [[ "${PROFILE}" == "release" ]]; then
    CARGO_FLAGS+=(--release)
fi

build_cli_binary() {
    case "${ARCH}" in
        native)
            echo "==> Building thin Rust CLI binary (${PROFILE}, native)..."
            (cd "${REPO_ROOT}" && cargo build -p crosspaste-cli --no-default-features --bin crosspaste ${CARGO_FLAGS[@]+"${CARGO_FLAGS[@]}"})
            CLI_BIN_PATH="${REPO_ROOT}/target/${PROFILE}/crosspaste"
            ;;
        arm64)
            echo "==> Building thin Rust CLI binary (${PROFILE}, aarch64-apple-darwin)..."
            (cd "${REPO_ROOT}" && cargo build -p crosspaste-cli --no-default-features --bin crosspaste --target aarch64-apple-darwin ${CARGO_FLAGS[@]+"${CARGO_FLAGS[@]}"})
            CLI_BIN_PATH="${REPO_ROOT}/target/aarch64-apple-darwin/${PROFILE}/crosspaste"
            ;;
        x86_64)
            echo "==> Building thin Rust CLI binary (${PROFILE}, x86_64-apple-darwin)..."
            (cd "${REPO_ROOT}" && cargo build -p crosspaste-cli --no-default-features --bin crosspaste --target x86_64-apple-darwin ${CARGO_FLAGS[@]+"${CARGO_FLAGS[@]}"})
            CLI_BIN_PATH="${REPO_ROOT}/target/x86_64-apple-darwin/${PROFILE}/crosspaste"
            ;;
        universal)
            echo "==> Building thin Rust CLI binaries (${PROFILE}, arm64 + x86_64)..."
            (cd "${REPO_ROOT}" && cargo build -p crosspaste-cli --no-default-features --bin crosspaste --target aarch64-apple-darwin ${CARGO_FLAGS[@]+"${CARGO_FLAGS[@]}"})
            (cd "${REPO_ROOT}" && cargo build -p crosspaste-cli --no-default-features --bin crosspaste --target x86_64-apple-darwin ${CARGO_FLAGS[@]+"${CARGO_FLAGS[@]}"})
            mkdir -p "${REPO_ROOT}/target/universal-apple-darwin/${PROFILE}"
            CLI_BIN_PATH="${REPO_ROOT}/target/universal-apple-darwin/${PROFILE}/crosspaste"
            echo "==> Combining arm64 + x86_64 CLI binaries with lipo..."
            lipo -create \
                "${REPO_ROOT}/target/aarch64-apple-darwin/${PROFILE}/crosspaste" \
                "${REPO_ROOT}/target/x86_64-apple-darwin/${PROFILE}/crosspaste" \
                -output "${CLI_BIN_PATH}"
            ;;
    esac
}

build_cli_binary

SWIFT_ARCH_FLAGS=()
case "${ARCH}" in
    native) ;;
    arm64) SWIFT_ARCH_FLAGS+=(--arch arm64) ;;
    x86_64) SWIFT_ARCH_FLAGS+=(--arch x86_64) ;;
    universal) SWIFT_ARCH_FLAGS+=(--arch arm64 --arch x86_64) ;;
esac

echo "==> Building SwiftPM package (${PROFILE}, arch=${ARCH})..."
(cd "${MACOS_DIR}" && swift build -c "${PROFILE}" ${SWIFT_ARCH_FLAGS[@]+"${SWIFT_ARCH_FLAGS[@]}"})

BIN_DIR="$(cd "${MACOS_DIR}" && swift build -c "${PROFILE}" ${SWIFT_ARCH_FLAGS[@]+"${SWIFT_ARCH_FLAGS[@]}"} --show-bin-path)"
BIN_PATH="${BIN_DIR}/CrossPaste"
if [[ ! -f "${BIN_PATH}" ]]; then
    echo "error: expected built executable at ${BIN_PATH}" >&2
    exit 1
fi

if [[ "${ARCH}" == "native" ]]; then
    APP_BUNDLE="${MACOS_DIR}/.build/${PROFILE}/CrossPaste.app"
else
    APP_BUNDLE="${MACOS_DIR}/.build/${PROFILE}-${ARCH}/CrossPaste.app"
fi

rm -rf "${APP_BUNDLE}"
mkdir -p "${APP_BUNDLE}/Contents/MacOS" "${APP_BUNDLE}/Contents/Frameworks" "${APP_BUNDLE}/Contents/Resources/bin"
cp "${BIN_PATH}" "${APP_BUNDLE}/Contents/MacOS/CrossPaste"
cp "${CLI_BIN_PATH}" "${APP_BUNDLE}/Contents/Resources/bin/crosspaste-cli"
chmod +x "${APP_BUNDLE}/Contents/MacOS/CrossPaste" "${APP_BUNDLE}/Contents/Resources/bin/crosspaste-cli"

if [[ "${STRIP_BINARIES}" == "yes" ]]; then
    echo "==> Stripping symbols from release binaries..."
    strip "${APP_BUNDLE}/Contents/MacOS/CrossPaste"
    strip "${APP_BUNDLE}/Contents/Resources/bin/crosspaste-cli"
fi

cp "${MACOS_DIR}/Resources/Info.plist" "${APP_BUNDLE}/Contents/Info.plist"
cp "${REPO_ROOT}/LICENSE" "${APP_BUNDLE}/Contents/Resources/LICENSE"
cp "${REPO_ROOT}/assets/icons/app/crosspaste_mac.png" "${APP_BUNDLE}/Contents/Resources/crosspaste_mac.png"
cp "${REPO_ROOT}/assets/icons/app/crosspaste_mac_tray.png" "${APP_BUNDLE}/Contents/Resources/crosspaste_mac_tray.png"
cp "${REPO_ROOT}/assets/icons/material/LICENSE" "${APP_BUNDLE}/Contents/Resources/LICENSE-material-symbols.txt"

if [[ -n "${BUNDLE_ID}" ]]; then
    /usr/libexec/PlistBuddy -c "Set :CFBundleIdentifier ${BUNDLE_ID}" "${APP_BUNDLE}/Contents/Info.plist"
fi
if [[ -n "${SPARKLE_FEED_URL}" ]]; then
    /usr/libexec/PlistBuddy -c "Set :SUFeedURL ${SPARKLE_FEED_URL}" "${APP_BUNDLE}/Contents/Info.plist"
fi
if [[ -n "${SPARKLE_PUBLIC_ED_KEY}" ]]; then
    /usr/libexec/PlistBuddy -c "Set :SUPublicEDKey ${SPARKLE_PUBLIC_ED_KEY}" "${APP_BUNDLE}/Contents/Info.plist"
fi
/usr/libexec/PlistBuddy -c "Set :CFBundleShortVersionString ${APP_VERSION}" "${APP_BUNDLE}/Contents/Info.plist"
if [[ -n "${BUNDLE_VERSION}" ]]; then
    /usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${BUNDLE_VERSION}" "${APP_BUNDLE}/Contents/Info.plist"
else
    /usr/libexec/PlistBuddy -c "Set :CFBundleVersion ${APP_VERSION}.1" "${APP_BUNDLE}/Contents/Info.plist"
fi

SPARKLE_FRAMEWORK=""
if [[ -d "${BIN_DIR}/Sparkle.framework" ]]; then
    SPARKLE_FRAMEWORK="${BIN_DIR}/Sparkle.framework"
else
    SPARKLE_FRAMEWORK="$(find "${MACOS_DIR}/.build/artifacts" -type d -name "Sparkle.framework" -path "*macos*" 2>/dev/null | head -n 1 || true)"
fi
if [[ -z "${SPARKLE_FRAMEWORK}" || ! -d "${SPARKLE_FRAMEWORK}" ]]; then
    echo "error: Sparkle.framework not found in SwiftPM build output or artifacts" >&2
    exit 1
fi
echo "==> Embedding Sparkle.framework..."
ditto "${SPARKLE_FRAMEWORK}" "${APP_BUNDLE}/Contents/Frameworks/Sparkle.framework"

build_app_icns() {
    local src_png="$1"
    local dst_icns="$2"
    (
        local tmp_dir
        tmp_dir="$(mktemp -d)"
        trap 'rm -rf "${tmp_dir}"' EXIT
        local iconset="${tmp_dir}/AppIcon.iconset"
        mkdir -p "${iconset}"

        local sizes=(16 32 128 256 512)
        for size in "${sizes[@]}"; do
            local retina=$((size * 2))
            sips -z "${size}" "${size}" "${src_png}" --out "${iconset}/icon_${size}x${size}.png" >/dev/null
            sips -z "${retina}" "${retina}" "${src_png}" --out "${iconset}/icon_${size}x${size}@2x.png" >/dev/null
        done

        iconutil -c icns "${iconset}" -o "${dst_icns}"
    )
}

echo "==> Generating macOS AppIcon.icns..."
build_app_icns \
    "${REPO_ROOT}/assets/icons/app/crosspaste_mac.png" \
    "${APP_BUNDLE}/Contents/Resources/AppIcon.icns"

if [[ -n "${CROSSMOUSE_STAGE}" ]]; then
    echo "==> Injecting bundled CrossMouse plugin (Apple TN2206 layout)..."
    mkdir -p "${APP_BUNDLE}/Contents/Helpers" "${APP_BUNDLE}/Contents/Resources/plugins/com.crosspaste.mouse"
    ditto "${CROSSMOUSE_STAGE}/Helpers/CrossMouse.app" "${APP_BUNDLE}/Contents/Helpers/CrossMouse.app"
    cp "${CROSSMOUSE_STAGE}/Resources/plugins/com.crosspaste.mouse/manifest.json" \
        "${APP_BUNDLE}/Contents/Resources/plugins/com.crosspaste.mouse/manifest.json"
    cp "${CROSSMOUSE_STAGE}/Resources/LICENSE-CrossMouse.txt" \
        "${APP_BUNDLE}/Contents/Resources/LICENSE-CrossMouse.txt"
fi

SIGN_ARGS=()
if [[ -n "${SIGN_IDENTITY}" ]]; then
    SIGN_ARGS+=(--identity "${SIGN_IDENTITY}")
fi
if [[ -n "${ENTITLEMENTS}" && -f "${ENTITLEMENTS}" ]]; then
    SIGN_ARGS+=(--entitlements "${ENTITLEMENTS}")
fi
if [[ -n "${KEYCHAIN_PATH}" ]]; then
    SIGN_ARGS+=(--keychain "${KEYCHAIN_PATH}")
fi
if [[ "${HARDENED_RUNTIME}" == "yes" ]]; then
    SIGN_ARGS+=(--hardened-runtime)
elif [[ "${HARDENED_RUNTIME}" == "no" ]]; then
    SIGN_ARGS+=(--no-hardened-runtime)
fi
if [[ "${PREFER_DEV_ID}" -eq 1 || "${FORMATS}" != "app" ]]; then
    SIGN_ARGS+=(--prefer-developer-id)
fi
if [[ "${STRICT_SIGN}" -eq 1 ]]; then
    SIGN_ARGS+=(--strict)
fi
if [[ "${NOTARIZE}" -eq 1 ]]; then
    SIGN_ARGS+=(--notarize)
    if [[ -n "${NOTARY_KEY_PATH}" ]]; then
        SIGN_ARGS+=(--notary-key-path "${NOTARY_KEY_PATH}")
    fi
    if [[ -n "${NOTARY_KEY_ID}" ]]; then
        SIGN_ARGS+=(--notary-key-id "${NOTARY_KEY_ID}")
    fi
    if [[ -n "${NOTARY_ISSUER_ID}" ]]; then
        SIGN_ARGS+=(--notary-issuer-id "${NOTARY_ISSUER_ID}")
    fi
    if [[ -n "${NOTARY_PROFILE}" ]]; then
        SIGN_ARGS+=(--notary-profile "${NOTARY_PROFILE}")
    fi
fi

"${SCRIPT_DIR}/sign-and-notarize.sh" app "${APP_BUNDLE}" ${SIGN_ARGS[@]+"${SIGN_ARGS[@]}"}

echo "==> Built app bundle: ${APP_BUNDLE}"

if [[ "${FORMATS}" != "app" ]]; then
    mkdir -p "${DIST_DIR}"
fi

if [[ "${FORMATS}" == "zip" || "${FORMATS}" == "all" ]]; then
    ZIP_PATH="${DIST_DIR}/CrossPaste-${APP_VERSION}-macos-${OUTPUT_ARCH}.zip"
    rm -f "${ZIP_PATH}"
    echo "==> Packaging Sparkle update ZIP: ${ZIP_PATH}..."
    ditto -c -k --sequesterRsrc --keepParent "${APP_BUNDLE}" "${ZIP_PATH}"
    echo "==> Built Sparkle ZIP: ${ZIP_PATH}"
fi

if [[ "${FORMATS}" == "dmg" || "${FORMATS}" == "all" ]]; then
    DMG_PATH="${DIST_DIR}/CrossPaste-${APP_VERSION}-macos-${OUTPUT_ARCH}.dmg"
    rm -f "${DMG_PATH}"
    DMG_STAGE="$(mktemp -d)"
    TEMP_DIRS+=("${DMG_STAGE}")
    echo "==> Staging DMG contents for ${DMG_PATH}..."
    ditto "${APP_BUNDLE}" "${DMG_STAGE}/CrossPaste.app"
    ln -s /Applications "${DMG_STAGE}/Applications"

    echo "==> Creating compressed ULMO (LZMA) disk image: ${DMG_PATH}..."
    hdiutil create \
        -volname "CrossPaste ${APP_VERSION}" \
        -srcfolder "${DMG_STAGE}" \
        -ov \
        -format ULMO \
        "${DMG_PATH}" >/dev/null

    "${SCRIPT_DIR}/sign-and-notarize.sh" dmg "${DMG_PATH}" ${SIGN_ARGS[@]+"${SIGN_ARGS[@]}"}
    echo "==> Built DMG: ${DMG_PATH}"
fi
