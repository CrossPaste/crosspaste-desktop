#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
MACOS_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
DEFAULT_ENTITLEMENTS="${MACOS_DIR}/packaging/CrossPaste.entitlements"

usage() {
    cat >&2 <<EOF
Usage:
  $0 app <path/to/CrossPaste.app> [options]
  $0 dmg <path/to/CrossPaste.dmg> [options]

Options:
  --identity <id>           Codesigning identity (name, SHA-1 hash, or '-' for ad-hoc).
                            Defaults to CROSSPASTE_CODESIGN_IDENTITY or auto-detected cert.
  --entitlements <path>     Entitlements plist for CrossPaste.app
                            (default: apps/macos/packaging/CrossPaste.entitlements).
  --keychain <path>         Optional keychain path passed to codesign (--keychain).
  --hardened-runtime        Enable Hardened Runtime (--options runtime) and secure timestamp.
  --no-hardened-runtime     Disable Hardened Runtime (dev builds only; incompatible with --notarize).
  --timestamp               Include Apple secure timestamp (--timestamp).
  --no-timestamp            Disable secure timestamp (--timestamp=none; local dev only).
  --prefer-developer-id     Prefer Developer ID Application over Apple Development when auto-detecting.
  --notarize                Submit to Apple notarization (xcrun notarytool --wait), staple, and assess.
  --notary-key-path <p8>    App Store Connect API .p8 key path (env: AUTH_KEY_FILE_PATH / CROSSPASTE_NOTARY_KEY_PATH).
  --notary-key-id <id>      App Store Connect API Key ID (env: KEY_ID / CROSSPASTE_NOTARY_KEY_ID).
  --notary-issuer-id <uuid> App Store Connect API Issuer ID (env: ISSUER_ID / CROSSPASTE_NOTARY_ISSUER_ID).
  --notary-profile <name>   notarytool keychain profile name (env: CROSSPASTE_NOTARY_PROFILE).
  --strict                  Fail instead of falling back to ad-hoc if signing fails.
  -h, --help                Show this help.
EOF
    exit 1
}

[[ $# -ge 2 ]] || usage
TARGET_KIND="$1"
TARGET_PATH="$2"
shift 2

case "${TARGET_KIND}" in
    app|dmg) ;;
    *)
        echo "error: target kind must be 'app' or 'dmg' (got '${TARGET_KIND}')" >&2
        usage
        ;;
esac

IDENTITY="${CROSSPASTE_CODESIGN_IDENTITY:-}"
ENTITLEMENTS="${DEFAULT_ENTITLEMENTS}"
KEYCHAIN_PATH="${CROSSPASTE_CODESIGN_KEYCHAIN:-}"
HARDENED_RUNTIME="auto"
USE_TIMESTAMP="auto"
PREFER_DEV_ID=0
NOTARIZE=0
STRICT=0
NOTARY_KEY_PATH="${AUTH_KEY_FILE_PATH:-${CROSSPASTE_NOTARY_KEY_PATH:-}}"
NOTARY_KEY_ID="${KEY_ID:-${CROSSPASTE_NOTARY_KEY_ID:-}}"
NOTARY_ISSUER_ID="${ISSUER_ID:-${CROSSPASTE_NOTARY_ISSUER_ID:-}}"
NOTARY_PROFILE="${CROSSPASTE_NOTARY_PROFILE:-}"

while [[ $# -gt 0 ]]; do
    case "$1" in
        --identity)
            [[ $# -ge 2 ]] || usage
            IDENTITY="$2"
            shift 2
            ;;
        --entitlements)
            [[ $# -ge 2 ]] || usage
            ENTITLEMENTS="$2"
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
        --timestamp)
            USE_TIMESTAMP="yes"
            shift
            ;;
        --no-timestamp)
            USE_TIMESTAMP="no"
            shift
            ;;
        --prefer-developer-id)
            PREFER_DEV_ID=1
            shift
            ;;
        --notarize)
            NOTARIZE=1
            HARDENED_RUNTIME="yes"
            USE_TIMESTAMP="yes"
            PREFER_DEV_ID=1
            STRICT=1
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
        --strict)
            STRICT=1
            shift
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

if [[ "${TARGET_KIND}" == "app" && ! -d "${TARGET_PATH}" ]]; then
    echo "error: app bundle not found: ${TARGET_PATH}" >&2
    exit 1
fi
if [[ "${TARGET_KIND}" == "dmg" && ! -f "${TARGET_PATH}" ]]; then
    echo "error: disk image not found: ${TARGET_PATH}" >&2
    exit 1
fi

find_identities() {
    if [[ -n "${KEYCHAIN_PATH}" ]]; then
        security find-identity -v -p codesigning "${KEYCHAIN_PATH}" 2>/dev/null || true
    else
        security find-identity -v -p codesigning 2>/dev/null || true
    fi
}

resolve_codesign_identity() {
    if [[ -n "${IDENTITY}" ]]; then
        printf '%s\n' "${IDENTITY}"
        return
    fi
    local identities dev_id apple_dev
    identities="$(find_identities)"
    dev_id="$(printf '%s\n' "${identities}" \
        | awk -F'"' '/"Developer ID Application:/ { split($1, a, " "); print a[2]; exit }')"
    apple_dev="$(printf '%s\n' "${identities}" \
        | awk -F'"' '/"Apple Development:/ { split($1, a, " "); print a[2]; exit }')"

    if [[ "${PREFER_DEV_ID}" -eq 1 ]]; then
        if [[ -n "${dev_id}" ]]; then
            printf '%s\n' "${dev_id}"
        elif [[ -n "${apple_dev}" ]]; then
            printf '%s\n' "${apple_dev}"
        else
            printf '%s\n' "-"
        fi
    else
        if [[ -n "${apple_dev}" ]]; then
            printf '%s\n' "${apple_dev}"
        elif [[ -n "${dev_id}" ]]; then
            printf '%s\n' "${dev_id}"
        else
            printf '%s\n' "-"
        fi
    fi
}

is_developer_id_identity() {
    local id="$1"
    if [[ "${id}" == "Developer ID Application:"* ]]; then
        return 0
    fi
    local identities matched
    identities="$(find_identities)"
    matched="$(printf '%s\n' "${identities}" | grep -F -- "${id}" || true)"
    if [[ "${matched}" == *'"Developer ID Application:'* ]]; then
        return 0
    fi
    return 1
}

SIGN_IDENTITY="$(resolve_codesign_identity)"

if [[ -n "${IDENTITY}" ]]; then
    STRICT=1
fi

if [[ "${NOTARIZE}" -eq 1 && "${SIGN_IDENTITY}" == "-" ]]; then
    echo "error: --notarize requires a Developer ID Application signing identity (none found)" >&2
    exit 1
fi

if [[ "${NOTARIZE}" -eq 1 ]] && ! is_developer_id_identity "${SIGN_IDENTITY}"; then
    echo "error: --notarize requires a 'Developer ID Application' certificate (got '${SIGN_IDENTITY}')" >&2
    exit 1
fi

if [[ "${HARDENED_RUNTIME}" == "auto" ]]; then
    if [[ "${SIGN_IDENTITY}" != "-" ]] && is_developer_id_identity "${SIGN_IDENTITY}"; then
        HARDENED_RUNTIME="yes"
    else
        HARDENED_RUNTIME="no"
    fi
fi

if [[ "${USE_TIMESTAMP}" == "auto" ]]; then
    if [[ "${HARDENED_RUNTIME}" == "yes" ]]; then
        USE_TIMESTAMP="yes"
    else
        USE_TIMESTAMP="no"
    fi
fi

CODESIGN_COMMON_ARGS=(--force)
if [[ -n "${KEYCHAIN_PATH}" ]]; then
    CODESIGN_COMMON_ARGS+=(--keychain "${KEYCHAIN_PATH}")
fi

if [[ "${SIGN_IDENTITY}" != "-" ]]; then
    if [[ "${HARDENED_RUNTIME}" == "yes" ]]; then
        CODESIGN_COMMON_ARGS+=(--options runtime)
    fi
    if [[ "${USE_TIMESTAMP}" == "yes" ]]; then
        CODESIGN_COMMON_ARGS+=(--timestamp)
    else
        CODESIGN_COMMON_ARGS+=(--timestamp=none)
    fi
fi

sign_item() {
    local target="$1"
    shift
    codesign "${CODESIGN_COMMON_ARGS[@]}" "$@" --sign "${SIGN_IDENTITY}" "${target}"
}

sign_sparkle_framework() {
    local app_bundle="$1"
    local fw="${app_bundle}/Contents/Frameworks/Sparkle.framework"
    [[ -d "${fw}" ]] || return 0

    local xpc_dir="${fw}/Versions/B/XPCServices"
    if [[ -d "${xpc_dir}/Downloader.xpc" ]]; then
        sign_item "${xpc_dir}/Downloader.xpc"
    fi
    if [[ -d "${xpc_dir}/Installer.xpc" ]]; then
        sign_item "${xpc_dir}/Installer.xpc"
    fi
    if [[ -f "${fw}/Versions/B/Autoupdate" ]]; then
        sign_item "${fw}/Versions/B/Autoupdate"
    fi
    if [[ -d "${fw}/Versions/B/Updater.app" ]]; then
        sign_item "${fw}/Versions/B/Updater.app"
    fi
    sign_item "${fw}"
}

sign_nested_helper_app() {
    local helper_app="$1"
    [[ -d "${helper_app}" ]] || return 0

    echo "==> Signing nested helper bundle (inside-out): ${helper_app}"

    # Remove any stale stapled notarization ticket from upstream helper releases before
    # re-signing; the outer CrossPaste.app notarization submission covers all nested Mach-O
    # binaries and bundles cleanly.
    if [[ -f "${helper_app}/Contents/CodeResources" ]]; then
        rm -f "${helper_app}/Contents/CodeResources"
    fi

    # 1. Sign nested frameworks, XPC services, PlugIns, and inner helper apps deepest-first.
    local nested_dirs=()
    for sub in Frameworks PlugIns XPCServices Helpers; do
        if [[ -d "${helper_app}/Contents/${sub}" ]]; then
            while IFS= read -r nested; do
                [[ -n "${nested}" ]] && nested_dirs+=("${nested}")
            done < <(
                find "${helper_app}/Contents/${sub}" -depth \
                    \( -name "*.framework" -o -name "*.xpc" -o -name "*.appex" -o -name "*.app" \) \
                    -type d 2>/dev/null
            )
        fi
    done
    local nested_bundle
    for nested_bundle in "${nested_dirs[@]:-}"; do
        [[ -n "${nested_bundle}" ]] && sign_item "${nested_bundle}"
    done

    # 2. Sign any embedded dynamic libraries inside the helper bundle.
    while IFS= read -r dylib; do
        [[ -n "${dylib}" ]] && sign_item "${dylib}"
    done < <(find "${helper_app}/Contents" -type f \( -name "*.dylib" -o -name "*.so" \) 2>/dev/null)

    # 3. Sign any auxiliary Mach-O executables inside Contents/MacOS other than CFBundleExecutable.
    local main_exec=""
    if [[ -f "${helper_app}/Contents/Info.plist" ]]; then
        main_exec="$(/usr/libexec/PlistBuddy -c "Print :CFBundleExecutable" "${helper_app}/Contents/Info.plist" 2>/dev/null || true)"
    fi
    if [[ -d "${helper_app}/Contents/MacOS" ]]; then
        local bin_entry
        for bin_entry in "${helper_app}/Contents/MacOS"/*; do
            [[ -f "${bin_entry}" ]] || continue
            if [[ -n "${main_exec}" && "$(basename "${bin_entry}")" == "${main_exec}" ]]; then
                continue
            fi
            sign_item "${bin_entry}"
        done
    fi

    # 4. Sign the nested helper .app bundle itself (sealing main executable + Info.plist + resources).
    sign_item "${helper_app}"
}

sign_bundled_helpers() {
    local app_bundle="$1"
    local helpers_dir="${app_bundle}/Contents/Helpers"
    [[ -d "${helpers_dir}" ]] || return 0

    local helper_app
    for helper_app in "${helpers_dir}"/*.app; do
        [[ -d "${helper_app}" ]] || continue
        sign_nested_helper_app "${helper_app}"
    done
}

sign_app_bundle() {
    local app_bundle="$1"
    local cli_bin="${app_bundle}/Contents/Resources/bin/crosspaste-cli"

    # Strip Finder metadata / extended attributes before codesign (otherwise real signing identities
    # fail with "resource fork, Finder information, or similar detritus not allowed").
    xattr -cr "${app_bundle}"

    sign_sparkle_framework "${app_bundle}"
    sign_bundled_helpers "${app_bundle}"

    if [[ -f "${cli_bin}" ]]; then
        sign_item "${cli_bin}"
    fi

    local app_extra_args=()
    if [[ "${SIGN_IDENTITY}" != "-" && -n "${ENTITLEMENTS}" && -f "${ENTITLEMENTS}" ]]; then
        app_extra_args+=(--entitlements "${ENTITLEMENTS}")
    fi
    sign_item "${app_bundle}" ${app_extra_args[@]+"${app_extra_args[@]}"}
}

notary_auth_args() {
    if [[ -n "${NOTARY_PROFILE}" ]]; then
        printf '%s\n' "--keychain-profile" "${NOTARY_PROFILE}"
        return 0
    fi
    if [[ -n "${NOTARY_KEY_PATH}" && -n "${NOTARY_KEY_ID}" && -n "${NOTARY_ISSUER_ID}" ]]; then
        if [[ ! -f "${NOTARY_KEY_PATH}" ]]; then
            echo "error: notarization API key file not found: ${NOTARY_KEY_PATH}" >&2
            exit 1
        fi
        printf '%s\n' "--key" "${NOTARY_KEY_PATH}" "--key-id" "${NOTARY_KEY_ID}" "--issuer" "${NOTARY_ISSUER_ID}"
        return 0
    fi
    echo "error: --notarize requires either --notary-profile or (--notary-key-path + --notary-key-id + --notary-issuer-id)" >&2
    exit 1
}

submit_for_notarization() {
    local payload_path="$1"
    local label="$2"
    local auth_args=()
    while IFS= read -r line; do
        auth_args+=("${line}")
    done < <(notary_auth_args)

    echo "==> Submitting ${label} to Apple Notarization service..."
    local result_json
    result_json="$(xcrun notarytool submit "${payload_path}" "${auth_args[@]}" --wait --output-format json)"
    printf '%s\n' "${result_json}"

    local parsed status submission_id
    parsed="$(python3 -c '
import json, sys
data = json.loads(sys.argv[1])
print(data.get("status", ""))
print(data.get("id", ""))
' "${result_json}")"
    status="$(printf '%s\n' "${parsed}" | sed -n '1p')"
    submission_id="$(printf '%s\n' "${parsed}" | sed -n '2p')"

    if [[ "${status}" != "Accepted" ]]; then
        echo "error: notarization failed for ${label} (status=${status:-unknown}, id=${submission_id:-none})" >&2
        if [[ -n "${submission_id}" ]]; then
            echo "==> Fetching Apple notarization log for ${submission_id}..." >&2
            xcrun notarytool log "${submission_id}" "${auth_args[@]}" >&2 || true
        fi
        exit 1
    fi
    echo "==> Notarization Accepted for ${label} (submission ${submission_id})"
}

if [[ "${TARGET_KIND}" == "app" ]]; then
    if [[ "${SIGN_IDENTITY}" == "-" ]]; then
        echo "==> Ad-hoc signing ${TARGET_PATH} (Keychain/Accessibility may re-prompt after rebuilds; install an Apple Development or Developer ID cert for persistent trust)..."
        sign_app_bundle "${TARGET_PATH}"
    else
        echo "==> Signing ${TARGET_PATH} with identity ${SIGN_IDENTITY} (hardened-runtime=${HARDENED_RUNTIME}, timestamp=${USE_TIMESTAMP})..."
        if ! sign_app_bundle "${TARGET_PATH}"; then
            if [[ "${STRICT}" -eq 1 ]]; then
                echo "error: failed to sign ${TARGET_PATH} with identity ${SIGN_IDENTITY}" >&2
                exit 1
            fi
            echo "warning: signing with ${SIGN_IDENTITY} failed; falling back to ad-hoc signing" >&2
            SIGN_IDENTITY="-"
            CODESIGN_COMMON_ARGS=(--force)
            sign_app_bundle "${TARGET_PATH}"
        fi
    fi

    echo "==> Verifying code signature on ${TARGET_PATH}..."
    codesign --verify --deep --strict --verbose=2 "${TARGET_PATH}"
    if [[ -d "${TARGET_PATH}/Contents/Helpers" ]]; then
        for helper_app in "${TARGET_PATH}/Contents/Helpers"/*.app; do
            [[ -d "${helper_app}" ]] || continue
            echo "==> Verifying nested helper code signature: ${helper_app}..."
            codesign --verify --deep --strict --verbose=2 "${helper_app}"
        done
    fi

    if [[ "${NOTARIZE}" -eq 1 ]]; then
        TMP_DIR="$(mktemp -d)"
        trap 'rm -rf "${TMP_DIR}"' EXIT
        NOTARY_ZIP="${TMP_DIR}/$(basename "${TARGET_PATH}").zip"
        echo "==> Archiving ${TARGET_PATH} for Apple notarization..."
        ditto -c -k --keepParent "${TARGET_PATH}" "${NOTARY_ZIP}"
        submit_for_notarization "${NOTARY_ZIP}" "$(basename "${TARGET_PATH}")"

        echo "==> Stapling notarization ticket to ${TARGET_PATH}..."
        xcrun stapler staple -v "${TARGET_PATH}"
        xcrun stapler validate -v "${TARGET_PATH}"

        echo "==> Running Gatekeeper assessment on ${TARGET_PATH}..."
        spctl --assess --type execute --verbose=2 "${TARGET_PATH}"
        if [[ -d "${TARGET_PATH}/Contents/Helpers" ]]; then
            for helper_app in "${TARGET_PATH}/Contents/Helpers"/*.app; do
                [[ -d "${helper_app}" ]] || continue
                echo "==> Running Gatekeeper assessment on nested helper ${helper_app}..."
                codesign --verify --deep --strict --verbose=2 "${helper_app}"
                spctl --assess --type execute --verbose=2 "${helper_app}"
            done
        fi
    fi
elif [[ "${TARGET_KIND}" == "dmg" ]]; then
    if [[ "${SIGN_IDENTITY}" == "-" ]]; then
        echo "==> Skipping DMG codesign (ad-hoc identity '-')"
    else
        echo "==> Signing disk image ${TARGET_PATH} with identity ${SIGN_IDENTITY}..."
        xattr -cr "${TARGET_PATH}"
        dmg_sign_args=(--force --sign "${SIGN_IDENTITY}")
        if [[ "${USE_TIMESTAMP}" == "yes" ]]; then
            dmg_sign_args+=(--timestamp)
        else
            dmg_sign_args+=(--timestamp=none)
        fi
        if [[ -n "${KEYCHAIN_PATH}" ]]; then
            dmg_sign_args+=(--keychain "${KEYCHAIN_PATH}")
        fi
        codesign "${dmg_sign_args[@]}" "${TARGET_PATH}"
        codesign --verify --verbose=2 "${TARGET_PATH}"
    fi

    if [[ "${NOTARIZE}" -eq 1 ]]; then
        submit_for_notarization "${TARGET_PATH}" "$(basename "${TARGET_PATH}")"

        echo "==> Stapling notarization ticket to ${TARGET_PATH}..."
        xcrun stapler staple -v "${TARGET_PATH}"
        xcrun stapler validate -v "${TARGET_PATH}"

        echo "==> Running Gatekeeper assessment on ${TARGET_PATH}..."
        spctl --assess --type open --context context:primary-signature --verbose=2 "${TARGET_PATH}"
    fi
fi
