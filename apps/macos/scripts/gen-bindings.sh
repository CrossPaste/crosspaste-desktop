#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
MACOS_DIR="$(cd "${SCRIPT_DIR}/.." && pwd)"
REPO_ROOT="$(cd "${MACOS_DIR}/../.." && pwd)"

PROFILE="debug"
ARCH="native"

usage() {
    cat >&2 <<EOF
Usage: $0 [debug|release] [--arch native|arm64|x86_64|universal]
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

CARGO_FLAGS=()
if [[ "${PROFILE}" == "release" ]]; then
    CARGO_FLAGS+=(--release)
fi

export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-14.0}"

build_ffi_for_target() {
    local rust_target="$1"
    echo "==> Building crosspaste-ffi (${PROFILE}, target=${rust_target}, MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET})..."
    cargo build --manifest-path "${REPO_ROOT}/Cargo.toml" \
        -p crosspaste-ffi \
        --target "${rust_target}" \
        ${CARGO_FLAGS[@]+"${CARGO_FLAGS[@]}"}
}

STATIC_LIB=""
BINDGEN_LIB=""

case "${ARCH}" in
    native)
        echo "==> Building crosspaste-ffi (${PROFILE}, native, MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET})..."
        cargo build --manifest-path "${REPO_ROOT}/Cargo.toml" -p crosspaste-ffi ${CARGO_FLAGS[@]+"${CARGO_FLAGS[@]}"}
        STATIC_LIB="${REPO_ROOT}/target/${PROFILE}/libcrosspaste_ffi.a"
        BINDGEN_LIB="${STATIC_LIB}"
        ;;
    arm64)
        build_ffi_for_target "aarch64-apple-darwin"
        STATIC_LIB="${REPO_ROOT}/target/aarch64-apple-darwin/${PROFILE}/libcrosspaste_ffi.a"
        BINDGEN_LIB="${STATIC_LIB}"
        ;;
    x86_64)
        build_ffi_for_target "x86_64-apple-darwin"
        STATIC_LIB="${REPO_ROOT}/target/x86_64-apple-darwin/${PROFILE}/libcrosspaste_ffi.a"
        BINDGEN_LIB="${STATIC_LIB}"
        ;;
    universal)
        build_ffi_for_target "aarch64-apple-darwin"
        build_ffi_for_target "x86_64-apple-darwin"
        ARM64_LIB="${REPO_ROOT}/target/aarch64-apple-darwin/${PROFILE}/libcrosspaste_ffi.a"
        X86_64_LIB="${REPO_ROOT}/target/x86_64-apple-darwin/${PROFILE}/libcrosspaste_ffi.a"
        UNIVERSAL_DIR="${REPO_ROOT}/target/universal-apple-darwin/${PROFILE}"
        mkdir -p "${UNIVERSAL_DIR}"
        STATIC_LIB="${UNIVERSAL_DIR}/libcrosspaste_ffi.a"
        echo "==> Combining arm64 + x86_64 static libraries with lipo..."
        lipo -create "${ARM64_LIB}" "${X86_64_LIB}" -output "${STATIC_LIB}"
        # Pass a single-architecture slice to uniffi-bindgen (metadata is identical across Darwin slices).
        BINDGEN_LIB="${ARM64_LIB}"
        ;;
esac

if [[ ! -f "${STATIC_LIB}" ]]; then
    echo "error: expected static library at ${STATIC_LIB}" >&2
    exit 1
fi
if [[ ! -f "${BINDGEN_LIB}" ]]; then
    echo "error: expected bindgen library at ${BINDGEN_LIB}" >&2
    exit 1
fi

TMP_OUT="${REPO_ROOT}/target/uniffi-swift"
rm -rf "${TMP_OUT}"
mkdir -p "${TMP_OUT}"

echo "==> Generating UniFFI Swift bindings..."
cargo run --manifest-path "${REPO_ROOT}/Cargo.toml" \
    -p crosspaste-ffi --features bindgen-cli --bin uniffi-bindgen -- \
    generate --library "${BINDGEN_LIB}" \
    --language swift \
    --out-dir "${TMP_OUT}"

GEN_DIR="${MACOS_DIR}/Generated"
rm -rf "${GEN_DIR}"
mkdir -p \
    "${GEN_DIR}/CCrossPasteFFI/include" \
    "${GEN_DIR}/CrossPasteFFI" \
    "${GEN_DIR}/lib"

cp "${TMP_OUT}/crosspaste_ffiFFI.h" "${GEN_DIR}/CCrossPasteFFI/include/crosspaste_ffiFFI.h"
cp "${TMP_OUT}/crosspaste_ffiFFI.modulemap" "${GEN_DIR}/CCrossPasteFFI/include/module.modulemap"
cp "${TMP_OUT}/crosspaste_ffi.swift" "${GEN_DIR}/CrossPasteFFI/crosspaste_ffi.swift"
# Provide an empty C translation unit so SwiftPM compiles CCrossPasteFFI as a valid C target.
cat > "${GEN_DIR}/CCrossPasteFFI/shim.c" <<'EOF'
// Empty translation unit for SwiftPM C target CCrossPasteFFI.
EOF
ln -sf "${STATIC_LIB}" "${GEN_DIR}/lib/libcrosspaste_ffi.a"

echo "==> Generated Swift bindings and linked ${STATIC_LIB}"
