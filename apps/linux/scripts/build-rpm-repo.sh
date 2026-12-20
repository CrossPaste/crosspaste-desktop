#!/usr/bin/env bash
set -euo pipefail

# Build a GPG-signed dnf/yum repository from signed CrossPaste RPM packages.
#
# Usage:
#   RPM_SIGNING_KEY="..." apps/linux/scripts/build-rpm-repo.sh <rpm_dir> <repo_dir>
#
# Verifies every input `crosspaste-*.rpm` against the public key exported from
# RPM_SIGNING_KEY (refusing unsigned or mismatched-key RPMs), builds and signs
# the repository inside an isolated staging directory, and only replaces
# <repo_dir> once verification succeeds. Refuses output paths that overlap
# with any input RPM package.

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

if [[ "$#" -ne 2 ]]; then
    echo "Usage: RPM_SIGNING_KEY=... $0 <rpm_dir> <repo_dir>" >&2
    exit 1
fi

RPM_DIR="$(realpath "$1")"
RAW_REPO_DIR="$2"

for tool in gpg rpm createrepo_c; do
    if ! command -v "${tool}" >/dev/null 2>&1; then
        echo "error: required tool not found: ${tool}" >&2
        exit 1
    fi
done

# Resolve target output path cleanly even if the leaf directory does not exist yet.
REPO_PARENT_RAW="$(dirname "${RAW_REPO_DIR}")"
REPO_BASENAME="$(basename "${RAW_REPO_DIR}")"
if [[ "${RAW_REPO_DIR}" == "/" || "${REPO_BASENAME}" == "/" || "${REPO_BASENAME}" == "." || "${REPO_BASENAME}" == ".." ]]; then
    echo "error: refusing unsafe repository output directory: ${RAW_REPO_DIR}" >&2
    exit 1
fi
mkdir -p "${REPO_PARENT_RAW}"
REPO_PARENT="$(cd "${REPO_PARENT_RAW}" && pwd -P)"
REPO_DIR="${REPO_PARENT}/${REPO_BASENAME}"
if [[ -L "${REPO_DIR}" ]]; then
    echo "error: refusing symlink repository output directory: ${RAW_REPO_DIR}" >&2
    exit 1
fi

shopt -s nullglob
RPM_FILES=("${RPM_DIR}"/crosspaste-*.rpm)
if [[ "${#RPM_FILES[@]}" -eq 0 ]]; then
    echo "error: no crosspaste-*.rpm packages found in ${RPM_DIR}" >&2
    exit 1
fi

# Refuse output paths that equal or contain any input RPM package.
if [[ "${REPO_DIR}" == "${RPM_DIR}" ]]; then
    echo "error: output directory (${REPO_DIR}) must not equal input directory (${RPM_DIR})" >&2
    exit 1
fi
for rpm_file in "${RPM_FILES[@]}"; do
    rpm_real="$(realpath "${rpm_file}")"
    case "${rpm_real}" in
        "${REPO_DIR}"|"${REPO_DIR}"/*)
            echo "error: output directory (${REPO_DIR}) contains input package (${rpm_real})" >&2
            exit 1
            ;;
    esac
done

# shellcheck source=apps/linux/scripts/gpg_signing_key.sh
source "${SCRIPT_DIR}/gpg_signing_key.sh"

WORK_DIR="$(mktemp -d)"
STAGING_DIR="$(mktemp -d "${REPO_PARENT}/.${REPO_BASENAME}.staging.XXXXXX")"
BACKUP_DIR=""
GNUPGHOME=""
cleanup() {
    if [[ -n "${BACKUP_DIR}" && -d "${BACKUP_DIR}" && ! -e "${REPO_DIR}" ]]; then
        mv "${BACKUP_DIR}" "${REPO_DIR}" 2>/dev/null || true
    fi
    [[ -n "${STAGING_DIR}" && -d "${STAGING_DIR}" ]] && rm -rf "${STAGING_DIR}"
    [[ -n "${GNUPGHOME}" && -d "${GNUPGHOME}" ]] && rm -rf "${GNUPGHOME}"
    rm -rf "${WORK_DIR}"
}
trap cleanup EXIT

import_gpg_signing_key RPM_SIGNING_KEY

PUBKEY_PATH="${STAGING_DIR}/RPM-GPG-KEY-CrossPaste"
gpg --batch --armor --export "${GPG_FINGERPRINT}" > "${PUBKEY_PATH}"
chmod 644 "${PUBKEY_PATH}"

# Verify every RPM against an isolated temporary rpmdb containing only our signing key.
VERIFY_RPMDB="${WORK_DIR}/rpmdb"
mkdir -p "${VERIFY_RPMDB}"
rpm --dbpath "${VERIFY_RPMDB}" --initdb
rpm --dbpath "${VERIFY_RPMDB}" --import "${PUBKEY_PATH}"

for rpm_file in "${RPM_FILES[@]}"; do
    if ! rpm --dbpath "${VERIFY_RPMDB}" -K "${rpm_file}" | grep -F 'digests signatures OK'; then
        echo "error: refusing unsigned or mismatched-key RPM: ${rpm_file}" >&2
        exit 1
    fi
    cp "${rpm_file}" "${STAGING_DIR}/"
done

createrepo_c --no-database "${STAGING_DIR}"
gpg --batch --armor --detach-sign --digest-algo SHA256 \
    --local-user "${GPG_FINGERPRINT}" \
    --output "${STAGING_DIR}/repodata/repomd.xml.asc" \
    "${STAGING_DIR}/repodata/repomd.xml"
gpg --batch --verify "${STAGING_DIR}/repodata/repomd.xml.asc" "${STAGING_DIR}/repodata/repomd.xml"
chmod 755 "${STAGING_DIR}"

# Atomically swap staged repository into place without clobbering existing output on earlier failures.
if [[ -e "${REPO_DIR}" ]]; then
    BACKUP_DIR="${REPO_PARENT}/.${REPO_BASENAME}.backup.$$"
    rm -rf "${BACKUP_DIR}"
    mv "${REPO_DIR}" "${BACKUP_DIR}"
fi
mv "${STAGING_DIR}" "${REPO_DIR}"
STAGING_DIR=""
if [[ -n "${BACKUP_DIR}" && -e "${BACKUP_DIR}" ]]; then
    rm -rf "${BACKUP_DIR}"
    BACKUP_DIR=""
fi

echo "==> Built signed dnf repository in ${REPO_DIR}:"
ls -la "${REPO_DIR}" "${REPO_DIR}/repodata"
