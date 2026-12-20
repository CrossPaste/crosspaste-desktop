# shellcheck shell=bash
# Helper sourced by Linux packaging and repository scripts.
#
# Imports an ASCII-armored GPG secret key (without a passphrase) from the named
# environment variable into a throwaway GNUPGHOME (mode 0700) and exports:
#   - GNUPGHOME
#   - GPG_FINGERPRINT
#
# Usage:
#   source apps/linux/scripts/gpg_signing_key.sh
#   import_gpg_signing_key RPM_SIGNING_KEY
#
# The caller owns cleanup of "$GNUPGHOME" (e.g. via a trap).

import_gpg_signing_key() {
    local var_name="${1:?usage: import_gpg_signing_key <ENV_VAR_NAME>}"
    local key_material="${!var_name:-}"
    if [[ -z "${key_material}" ]]; then
        echo "error: ${var_name} is not set (expected ASCII-armored GPG secret key)" >&2
        return 1
    fi
    if ! command -v gpg >/dev/null 2>&1; then
        echo "error: gpg is required to import ${var_name} and sign Linux artifacts" >&2
        return 1
    fi

    local tmp_home
    tmp_home="$(mktemp -d)"
    chmod 0700 "${tmp_home}"

    # Configure non-interactive loopback pinentry so headless CI/containers never stall.
    cat > "${tmp_home}/gpg.conf" <<'EOF'
batch
yes
pinentry-mode loopback
EOF
    cat > "${tmp_home}/gpg-agent.conf" <<'EOF'
allow-loopback-pinentry
EOF

    if ! GNUPGHOME="${tmp_home}" gpg --batch --quiet --import <<< "${key_material}"; then
        rm -rf "${tmp_home}"
        echo "error: failed to import GPG secret key from ${var_name}" >&2
        return 1
    fi

    local fpr
    fpr="$(
        GNUPGHOME="${tmp_home}" gpg --batch --with-colons --list-secret-keys \
            | awk -F: '$1 == "fpr" { print $10; exit }'
    )"
    if [[ -z "${fpr}" ]]; then
        rm -rf "${tmp_home}"
        echo "error: no secret key fingerprint found after importing ${var_name}" >&2
        return 1
    fi

    GNUPGHOME="${tmp_home}"
    GPG_FINGERPRINT="${fpr}"
    export GNUPGHOME GPG_FINGERPRINT
}
