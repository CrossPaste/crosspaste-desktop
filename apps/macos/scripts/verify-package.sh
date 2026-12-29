#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "${SCRIPT_DIR}/../../.." && pwd)"

APP_BUNDLE=""
ZIP_PATH=""
DMG_PATH=""
APPCAST_PATH=""
LEGACY_RSS_DIR=""
PUBLIC_KEY=""
LEGACY_PUBLIC_KEY=""
ARTIFACTS_DIR=""
METADATA_PATH=""
DESKTOP_JSON_PATH=""
CHECKSUM_PATH=""
EXPECTED_VERSION=""
EXPECTED_FULL_VERSION=""
EXPECTED_BUNDLE_ID="com.crosspaste.mac"
EXPECTED_ARCH=""
EXPECT_SPARKLE_KEY=0
EXPECT_HARDENED_RUNTIME=0
EXPECT_NOTARIZED=0
EXPECT_BUNDLED_CROSSMOUSE=0
EXPECT_PURE_AGPL=0
RUN_SMOKE=0
ALLOW_HTTP=0

usage() {
    cat >&2 <<EOF
Usage: $0 [options]

Options:
  --app <path/to/CrossPaste.app>    Verify an assembled .app bundle.
  --zip <path/to/*.zip>             Extract and verify a Sparkle update .zip archive.
  --dmg <path/to/*.dmg>             Mount and verify a release .dmg installer.
  --appcast <path/to/appcast.xml>   Verify Sparkle 2 appcast XML and Ed25519 signatures.
  --legacy-rss-dir <dir>            Also verify legacy Conveyor appcast-{aarch64,amd64}.rss feeds.
  --public-key <b64-or-path>        Expected SUPublicEDKey (Base64 string or file path).
  --legacy-public-key <b64-or-path> Optional separate public key for legacy Conveyor RSS feeds.
  --artifacts-dir <dir>             Directory containing archives referenced by appcast/checksum.
  --metadata <path>                 Verify metadata.properties.
  --desktop-json <path>             Verify desktop.json.
  --checksum <path>                 Verify SHA-256 checksum.txt.
  --version <x.y.z>                 Expected CFBundleShortVersionString / shortVersionString.
  --full-version <x.y.z.rev>        Expected CFBundleVersion / sparkle:version.
  --bundle-id <id>                  Expected CFBundleIdentifier (default: com.crosspaste.mac).
  --arch arm64|x86_64|universal     Expected Mach-O architecture slice(s).
  --expect-sparkle-public-key       Require non-empty 32-byte Base64 SUPublicEDKey in Info.plist.
  --expect-hardened-runtime         Require Hardened Runtime flag on codesign signature.
  --expect-notarized                Require Apple notarization ticket (stapler) & Gatekeeper pass.
  --expect-bundled-crossmouse       Require Apple TN2206 bundled CrossMouse.app, manifest, and LICENSE-CrossMouse.txt.
  --expect-pure-agpl                Require zero bundled CrossMouse files (pure AGPL-3.0 package).
  --run-smoke                       Run bundled crosspaste-cli version/--help smoke checks.
  --allow-http                      Allow http:// URLs in appcast verification (local testing only).
  -h, --help                        Show this help.
EOF
    exit 1
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --app) [[ $# -ge 2 ]] || usage; APP_BUNDLE="$2"; shift 2 ;;
        --zip) [[ $# -ge 2 ]] || usage; ZIP_PATH="$2"; shift 2 ;;
        --dmg) [[ $# -ge 2 ]] || usage; DMG_PATH="$2"; shift 2 ;;
        --appcast) [[ $# -ge 2 ]] || usage; APPCAST_PATH="$2"; shift 2 ;;
        --legacy-rss-dir) [[ $# -ge 2 ]] || usage; LEGACY_RSS_DIR="$2"; shift 2 ;;
        --public-key) [[ $# -ge 2 ]] || usage; PUBLIC_KEY="$2"; shift 2 ;;
        --legacy-public-key) [[ $# -ge 2 ]] || usage; LEGACY_PUBLIC_KEY="$2"; shift 2 ;;
        --artifacts-dir) [[ $# -ge 2 ]] || usage; ARTIFACTS_DIR="$2"; shift 2 ;;
        --metadata) [[ $# -ge 2 ]] || usage; METADATA_PATH="$2"; shift 2 ;;
        --desktop-json) [[ $# -ge 2 ]] || usage; DESKTOP_JSON_PATH="$2"; shift 2 ;;
        --checksum) [[ $# -ge 2 ]] || usage; CHECKSUM_PATH="$2"; shift 2 ;;
        --version) [[ $# -ge 2 ]] || usage; EXPECTED_VERSION="$2"; shift 2 ;;
        --full-version) [[ $# -ge 2 ]] || usage; EXPECTED_FULL_VERSION="$2"; shift 2 ;;
        --bundle-id) [[ $# -ge 2 ]] || usage; EXPECTED_BUNDLE_ID="$2"; shift 2 ;;
        --arch) [[ $# -ge 2 ]] || usage; EXPECTED_ARCH="$2"; shift 2 ;;
        --expect-sparkle-public-key) EXPECT_SPARKLE_KEY=1; shift ;;
        --expect-hardened-runtime) EXPECT_HARDENED_RUNTIME=1; shift ;;
        --expect-notarized) EXPECT_NOTARIZED=1; EXPECT_HARDENED_RUNTIME=1; shift ;;
        --expect-bundled-crossmouse) EXPECT_BUNDLED_CROSSMOUSE=1; shift ;;
        --expect-pure-agpl) EXPECT_PURE_AGPL=1; shift ;;
        --run-smoke) RUN_SMOKE=1; shift ;;
        --allow-http) ALLOW_HTTP=1; shift ;;
        -h|--help) usage ;;
        *) echo "error: unknown option '$1'" >&2; usage ;;
    esac
done

if [[ -z "${APP_BUNDLE}" && -z "${ZIP_PATH}" && -z "${DMG_PATH}" && -z "${APPCAST_PATH}" ]]; then
    echo "error: provide at least one of --app, --zip, --dmg, or --appcast" >&2
    usage
fi

if [[ "${EXPECT_BUNDLED_CROSSMOUSE}" -eq 1 && "${EXPECT_PURE_AGPL}" -eq 1 ]]; then
    echo "error: --expect-bundled-crossmouse and --expect-pure-agpl are mutually exclusive" >&2
    exit 1
fi

RESOLVED_PUBLIC_KEY=""
if [[ -n "${PUBLIC_KEY}" ]]; then
    if [[ -f "${PUBLIC_KEY}" ]]; then
        RESOLVED_PUBLIC_KEY="$(tr -d '[:space:]' < "${PUBLIC_KEY}")"
    else
        RESOLVED_PUBLIC_KEY="$(printf '%s' "${PUBLIC_KEY}" | tr -d '[:space:]')"
    fi
fi

check_lipo_arch() {
    local binary="$1"
    local expected="$2"
    [[ -n "${expected}" ]] || return 0
    local archs
    archs="$(lipo -archs "${binary}")"
    case "${expected}" in
        universal)
            if [[ "${archs}" != *"arm64"* || "${archs}" != *"x86_64"* ]]; then
                echo "error: expected universal (arm64 + x86_64) in ${binary}, got '${archs}'" >&2
                exit 1
            fi
            ;;
        arm64|x86_64)
            if [[ "${archs}" != *"${expected}"* ]]; then
                echo "error: expected ${expected} slice in ${binary}, got '${archs}'" >&2
                exit 1
            fi
            ;;
        *)
            echo "error: unsupported --arch '${expected}'" >&2
            exit 1
            ;;
    esac
}

check_no_local_dylibs() {
    local binary="$1"
    local bad_deps
    bad_deps="$(otool -L "${binary}" | tail -n +2 | awk '{print $1}' | grep -E '^(/opt/homebrew/|/usr/local/|/Users/)' || true)"
    if [[ -n "${bad_deps}" ]]; then
        echo "error: ${binary} links non-system local dylibs:" >&2
        printf '%s\n' "${bad_deps}" >&2
        exit 1
    fi
}

verify_app_bundle() {
    local app="$1"
    local label="$2"
    echo "==> Verifying macOS app bundle (${label}): ${app}"

    if [[ ! -d "${app}" ]]; then
        echo "error: app bundle not found: ${app}" >&2
        exit 1
    fi

    local plist="${app}/Contents/Info.plist"
    local main_bin="${app}/Contents/MacOS/CrossPaste"
    local cli_bin="${app}/Contents/Resources/bin/crosspaste-cli"
    local sparkle_fw="${app}/Contents/Frameworks/Sparkle.framework"
    local sparkle_bin="${sparkle_fw}/Versions/B/Sparkle"

    for req_file in \
        "${plist}" \
        "${main_bin}" \
        "${cli_bin}" \
        "${app}/Contents/Resources/AppIcon.icns" \
        "${app}/Contents/Resources/LICENSE" \
        "${app}/Contents/Resources/LICENSE-material-symbols.txt" \
        "${sparkle_bin}" \
        "${sparkle_fw}/Versions/B/Autoupdate"; do
        if [[ ! -f "${req_file}" ]]; then
            echo "error: missing required bundle file: ${req_file}" >&2
            exit 1
        fi
    done

    for req_dir in \
        "${sparkle_fw}/Versions/B/Updater.app" \
        "${sparkle_fw}/Versions/B/XPCServices/Downloader.xpc" \
        "${sparkle_fw}/Versions/B/XPCServices/Installer.xpc"; do
        if [[ ! -d "${req_dir}" ]]; then
            echo "error: missing required Sparkle component: ${req_dir}" >&2
            exit 1
        fi
    done

    if [[ ! -x "${main_bin}" || ! -x "${cli_bin}" ]]; then
        echo "error: CrossPaste and crosspaste-cli must have executable permissions" >&2
        exit 1
    fi

    # Validate Info.plist metadata in Python via plistlib.
    python3 - "${plist}" "${EXPECTED_BUNDLE_ID}" "${EXPECTED_VERSION}" "${EXPECTED_FULL_VERSION}" "${EXPECT_SPARKLE_KEY}" "${RESOLVED_PUBLIC_KEY}" <<'PY'
import base64, plistlib, sys
from pathlib import Path

plist_path, exp_bid, exp_ver, exp_full_ver, exp_sparkle_key, exp_pub = sys.argv[1:7]
with Path(plist_path).open("rb") as fh:
    data = plistlib.load(fh)

def fail(msg):
    print(f"error: Info.plist check failed: {msg}", file=sys.stderr)
    sys.exit(1)

if exp_bid and data.get("CFBundleIdentifier") != exp_bid:
    fail(f"CFBundleIdentifier={data.get('CFBundleIdentifier')!r} != {exp_bid!r}")
if exp_ver and data.get("CFBundleShortVersionString") != exp_ver:
    fail(f"CFBundleShortVersionString={data.get('CFBundleShortVersionString')!r} != {exp_ver!r}")
if exp_full_ver and data.get("CFBundleVersion") != exp_full_ver:
    fail(f"CFBundleVersion={data.get('CFBundleVersion')!r} != {exp_full_ver!r}")
if data.get("LSUIElement") is not True:
    fail("LSUIElement must be true")
if not data.get("NSLocalNetworkUsageDescription"):
    fail("NSLocalNetworkUsageDescription is missing")
bonjour = data.get("NSBonjourServices") or []
if "_crosspasteService._tcp" not in bonjour:
    fail(f"NSBonjourServices missing _crosspasteService._tcp (got {bonjour!r})")

url_schemes = []
for entry in data.get("CFBundleURLTypes") or []:
    url_schemes.extend(entry.get("CFBundleURLSchemes") or [])
if "crosspaste" not in url_schemes:
    fail(f"CFBundleURLTypes missing 'crosspaste' scheme (got {url_schemes!r})")

feed = (data.get("SUFeedURL") or "").strip()
if not (feed.startswith("https://") or feed.startswith("http://")):
    fail(f"SUFeedURL invalid: {feed!r}")

pub_key = (data.get("SUPublicEDKey") or "").strip()
if exp_sparkle_key == "1":
    if not pub_key:
        fail("SUPublicEDKey is empty but --expect-sparkle-public-key was set")
    try:
        raw = base64.b64decode(pub_key, validate=True)
    except Exception as exc:
        fail(f"SUPublicEDKey is not valid Base64: {exc}")
    if len(raw) != 32:
        fail(f"SUPublicEDKey must decode to 32 bytes (got {len(raw)})")
if exp_pub and pub_key and pub_key != exp_pub:
    fail(f"SUPublicEDKey={pub_key!r} does not match expected --public-key={exp_pub!r}")
PY

    check_lipo_arch "${main_bin}" "${EXPECTED_ARCH}"
    check_lipo_arch "${cli_bin}" "${EXPECTED_ARCH}"
    check_lipo_arch "${sparkle_bin}" "${EXPECTED_ARCH}"

    check_no_local_dylibs "${main_bin}"
    check_no_local_dylibs "${cli_bin}"

    local rpath_out
    if [[ "${EXPECTED_ARCH}" == "universal" ]]; then
        for slice in arm64 x86_64; do
            rpath_out="$(otool -arch "${slice}" -l "${main_bin}")"
            if [[ "${rpath_out}" != *"@executable_path/../Frameworks"* ]]; then
                echo "error: ${main_bin} (${slice}) missing @executable_path/../Frameworks RPATH" >&2
                exit 1
            fi
        done
    else
        rpath_out="$(otool -l "${main_bin}")"
        if [[ "${rpath_out}" != *"@executable_path/../Frameworks"* ]]; then
            echo "error: ${main_bin} missing @executable_path/../Frameworks RPATH" >&2
            exit 1
        fi
    fi

    codesign --verify --deep --strict --verbose=2 "${app}"

    if [[ "${EXPECT_HARDENED_RUNTIME}" -eq 1 ]]; then
        local cs_info
        cs_info="$(codesign -dvv "${app}" 2>&1)"
        if [[ "${cs_info}" != *"(runtime)"* ]]; then
            echo "error: ${app} does not have Hardened Runtime enabled" >&2
            printf '%s\n' "${cs_info}" >&2
            exit 1
        fi
    fi

    if [[ "${EXPECT_NOTARIZED}" -eq 1 ]]; then
        xcrun stapler validate -v "${app}"
        spctl --assess --type execute --verbose=2 "${app}"
    fi

    # Verify pure AGPL-3.0 vs bundled CrossMouse (Apple TN2206) invariants.
    local cm_helper="${app}/Contents/Helpers/CrossMouse.app"
    local cm_plugin_dir="${app}/Contents/Resources/plugins/com.crosspaste.mouse"
    local cm_license="${app}/Contents/Resources/LICENSE-CrossMouse.txt"
    local has_any_cm=0
    if [[ -e "${cm_helper}" || -e "${cm_plugin_dir}" || -e "${cm_license}" ]]; then
        has_any_cm=1
    fi

    if [[ "${EXPECT_PURE_AGPL}" -eq 1 && "${has_any_cm}" -eq 1 ]]; then
        echo "error: --expect-pure-agpl set, but bundled CrossMouse artifacts were found in ${app}" >&2
        exit 1
    fi

    if [[ "${EXPECT_BUNDLED_CROSSMOUSE}" -eq 1 || "${has_any_cm}" -eq 1 ]]; then
        local cm_verify_arch="${EXPECTED_ARCH}"
        if [[ -z "${cm_verify_arch}" ]]; then
            local main_archs
            main_archs="$(lipo -archs "${main_bin}")"
            if [[ "${main_archs}" == *"arm64"* && "${main_archs}" == *"x86_64"* ]]; then
                cm_verify_arch="universal"
            elif [[ "${main_archs}" == *"arm64"* ]]; then
                cm_verify_arch="arm64"
            else
                cm_verify_arch="x86_64"
            fi
        fi

        local cm_ver_args=(
            verify-staged
            --platform macos
            --arch "${cm_verify_arch}"
            --plugin-dir "${cm_plugin_dir}"
            --helper-app "${cm_helper}"
            --license-file "${cm_license}"
        )
        if [[ -n "${EXPECTED_VERSION}" ]]; then
            cm_ver_args+=(--app-version "${EXPECTED_VERSION}")
        fi
        python3 "${REPO_ROOT}/tools/release/bundle_crossmouse.py" "${cm_ver_args[@]}"

        local cm_helper_bin="${cm_helper}/Contents/MacOS/crossmouse"
        check_lipo_arch "${cm_helper_bin}" "${cm_verify_arch}"
        check_no_local_dylibs "${cm_helper_bin}"

        codesign --verify --deep --strict --verbose=2 "${cm_helper}"
        if [[ "${EXPECT_HARDENED_RUNTIME}" -eq 1 ]]; then
            local cm_cs_info
            cm_cs_info="$(codesign -dvv "${cm_helper}" 2>&1)"
            if [[ "${cm_cs_info}" != *"(runtime)"* ]]; then
                echo "error: ${cm_helper} does not have Hardened Runtime enabled" >&2
                printf '%s\n' "${cm_cs_info}" >&2
                exit 1
            fi
        fi
        if [[ "${EXPECT_NOTARIZED}" -eq 1 ]]; then
            spctl --assess --type execute --verbose=2 "${cm_helper}"
        fi
    fi

    if [[ "${RUN_SMOKE}" -eq 1 ]]; then
        local cli_ver_out
        cli_ver_out="$("${cli_bin}" version)"
        echo "    CLI version: ${cli_ver_out}"
        if [[ -n "${EXPECTED_VERSION}" && "${cli_ver_out}" != *"${EXPECTED_VERSION}"* ]]; then
            echo "error: crosspaste-cli version '${cli_ver_out}' does not contain '${EXPECTED_VERSION}'" >&2
            exit 1
        fi
        "${cli_bin}" --help >/dev/null
    fi

    echo "    OK (${label})"
}

TMP_WORK="$(mktemp -d)"
DMG_MOUNT=""
cleanup() {
    if [[ -n "${DMG_MOUNT}" && -d "${DMG_MOUNT}" ]]; then
        hdiutil detach "${DMG_MOUNT}" -quiet >/dev/null 2>&1 || hdiutil detach "${DMG_MOUNT}" -force -quiet >/dev/null 2>&1 || true
    fi
    rm -rf "${TMP_WORK}"
}
trap cleanup EXIT

if [[ -n "${APP_BUNDLE}" ]]; then
    verify_app_bundle "${APP_BUNDLE}" "app"
fi

if [[ -n "${ZIP_PATH}" ]]; then
    if [[ ! -f "${ZIP_PATH}" ]]; then
        echo "error: ZIP archive not found: ${ZIP_PATH}" >&2
        exit 1
    fi
    ZIP_EXTRACT="${TMP_WORK}/zip-extract"
    mkdir -p "${ZIP_EXTRACT}"
    ditto -x -k "${ZIP_PATH}" "${ZIP_EXTRACT}"
    verify_app_bundle "${ZIP_EXTRACT}/CrossPaste.app" "zip"
fi

if [[ -n "${DMG_PATH}" ]]; then
    if [[ ! -f "${DMG_PATH}" ]]; then
        echo "error: DMG not found: ${DMG_PATH}" >&2
        exit 1
    fi
    echo "==> Mounting and verifying DMG: ${DMG_PATH}"
    DMG_MOUNT="${TMP_WORK}/dmg-mount"
    mkdir -p "${DMG_MOUNT}"
    hdiutil attach "${DMG_PATH}" -nobrowse -readonly -mountpoint "${DMG_MOUNT}" -quiet

    if [[ ! -L "${DMG_MOUNT}/Applications" ]]; then
        echo "error: DMG missing /Applications drag-and-drop symlink" >&2
        exit 1
    fi
    if [[ "$(readlink "${DMG_MOUNT}/Applications")" != "/Applications" ]]; then
        echo "error: DMG Applications symlink does not point to /Applications" >&2
        exit 1
    fi

    verify_app_bundle "${DMG_MOUNT}/CrossPaste.app" "dmg"

    hdiutil detach "${DMG_MOUNT}" -quiet
    DMG_MOUNT=""

    if [[ "${EXPECT_HARDENED_RUNTIME}" -eq 1 ]]; then
        codesign --verify --verbose=2 "${DMG_PATH}"
    fi
    if [[ "${EXPECT_NOTARIZED}" -eq 1 ]]; then
        xcrun stapler validate -v "${DMG_PATH}"
        spctl --assess --type open --context context:primary-signature --verbose=2 "${DMG_PATH}"
    fi
    echo "    OK (dmg)"
fi

if [[ -n "${APPCAST_PATH}" ]]; then
    if [[ -z "${PUBLIC_KEY}" ]]; then
        echo "error: --public-key is required when verifying --appcast" >&2
        exit 1
    fi
    if [[ -z "${ARTIFACTS_DIR}" ]]; then
        ARTIFACTS_DIR="$(dirname "${APPCAST_PATH}")"
    fi
    APPCAST_ARGS=(
        verify
        --appcast "${APPCAST_PATH}"
        --public-key "${PUBLIC_KEY}"
        --artifacts-dir "${ARTIFACTS_DIR}"
    )
    if [[ -n "${EXPECTED_VERSION}" ]]; then
        APPCAST_ARGS+=(--version "${EXPECTED_VERSION}")
    fi
    if [[ -n "${EXPECTED_FULL_VERSION}" ]]; then
        APPCAST_ARGS+=(--full-version "${EXPECTED_FULL_VERSION}")
    fi
    if [[ -n "${LEGACY_RSS_DIR}" ]]; then
        APPCAST_ARGS+=(--legacy-rss-dir "${LEGACY_RSS_DIR}")
    fi
    if [[ -n "${LEGACY_PUBLIC_KEY}" ]]; then
        APPCAST_ARGS+=(--legacy-public-key "${LEGACY_PUBLIC_KEY}")
    fi
    if [[ -n "${METADATA_PATH}" ]]; then
        APPCAST_ARGS+=(--metadata "${METADATA_PATH}")
    fi
    if [[ -n "${DESKTOP_JSON_PATH}" ]]; then
        APPCAST_ARGS+=(--desktop-json "${DESKTOP_JSON_PATH}")
    fi
    if [[ -n "${CHECKSUM_PATH}" ]]; then
        APPCAST_ARGS+=(--checksum "${CHECKSUM_PATH}")
    fi
    if [[ "${ALLOW_HTTP}" -eq 1 ]]; then
        APPCAST_ARGS+=(--allow-http)
    fi
    python3 "${SCRIPT_DIR}/generate_appcast.py" "${APPCAST_ARGS[@]}"
fi

echo "==> All macOS package verifications passed."
