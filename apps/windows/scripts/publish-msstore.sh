#!/usr/bin/env bash
#
# Publish a CrossPaste native Windows release to the Microsoft Store via msstore-cli (v0.4.4+).
#
# Defaults to submitting the combined multi-architecture (x64 + ARM64) Store `.msixbundle`
# (`crosspaste-<x.y.z>-store.msixbundle`) in a single Store submission so both architectures
# remain live side by side without Partner Center marking the other architecture PendingDelete.
# A legacy x64-only single-architecture fallback is available via `--arch x64`.
#
# Usage:
#   apps/windows/scripts/publish-msstore.sh <full-version> [--package <path> | --msix <path>] [--arch bundle|x64] [--product-id <id>] [--dry-run]
#     <full-version>      e.g. 3.0.0.1 (the release tag / OSS prefix; base version is x.y.z)
#     --package <path>    use a local Store .msixbundle (or .msix with --arch x64) instead of downloading from OSS
#     --msix <path>       alias for --package
#     --arch <mode>       Store package mode: 'bundle' (default, x64 + ARM64 .msixbundle) or 'x64' (legacy single-arch)
#     --product-id <id>   Store product ID; defaults to $WINDOWS_STORE_ID
#     --dry-run           stop before any msstore call that mutates the submission

set -euo pipefail

OSS_BASE="${CROSSPASTE_OSS_BASE:-https://oss.crosspaste.com}"
EXPECTED_IDENTITY_NAME="${CROSSPASTE_MSIX_IDENTITY_NAME:-ShenzhenCompileFutureTech.CrossPaste}"
EXPECTED_PUBLISHER="${CROSSPASTE_MSIX_PUBLISHER:-CN=85A51CE1-8911-4CD3-94A0-F98F4E742FED}"
SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../../.." && pwd)"
WHATS_NEW_DIR="$REPO_ROOT/crates/crosspaste-ui-core/whats-new"
RELEASE_NOTES_MAX=1490

VERSION="${1:-}"
[[ -n "$VERSION" && "$VERSION" != --* ]] || {
  echo "Usage: $0 <full-version> [--package <path> | --msix <path>] [--arch bundle|x64] [--product-id <id>] [--dry-run]" >&2
  exit 2
}
shift

[[ "$VERSION" =~ ^[0-9]+\.[0-9]+\.[0-9]+\.[0-9]+$ ]] || {
  echo "Invalid version '$VERSION': expected N.N.N.N (e.g. 3.0.0.1)." >&2
  exit 2
}

PACKAGE=""
ARCH="bundle"
PRODUCT_ID="${WINDOWS_STORE_ID:-}"
DRY_RUN=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --package|--msix)
      [[ $# -ge 2 ]] || { echo "Missing value for $1." >&2; exit 2; }
      PACKAGE="$2"
      shift 2
      ;;
    --arch)
      [[ $# -ge 2 ]] || { echo "Missing value for --arch." >&2; exit 2; }
      ARCH="$2"
      shift 2
      ;;
    --product-id)
      [[ $# -ge 2 ]] || { echo "Missing value for --product-id." >&2; exit 2; }
      PRODUCT_ID="$2"
      shift 2
      ;;
    --dry-run) DRY_RUN=1; shift ;;
    *) echo "Unknown option: $1" >&2; exit 2 ;;
  esac
done

case "$ARCH" in
  bundle|x64) ;;
  *)
    echo "Unsupported Store architecture '$ARCH': use the default multi-arch MSIX bundle (--arch bundle) to publish x64 and ARM64 together without marking the other architecture PendingDelete in Partner Center (legacy x64-only fallback: --arch x64)." >&2
    exit 2
    ;;
esac

[[ -n "$PRODUCT_ID" ]] || { echo "Missing Store product ID: set WINDOWS_STORE_ID or pass --product-id." >&2; exit 2; }
[[ "$DRY_RUN" == 1 ]] || command -v msstore >/dev/null || { echo "msstore-cli not found on PATH." >&2; exit 2; }
command -v jq >/dev/null || { echo "jq not found on PATH." >&2; exit 2; }

if command -v sha256sum >/dev/null; then
  SHA256="sha256sum"
else
  SHA256="shasum -a 256"
fi

BASE_VERSION="${VERSION%.*}"
EXPECTED_MANIFEST_VERSION="${BASE_VERSION}.0"
if [[ "$ARCH" == "bundle" ]]; then
  PACKAGE_NAME="crosspaste-${BASE_VERSION}-store.msixbundle"
else
  echo "WARNING: publishing legacy single-architecture x64 MSIX (--arch x64); ARM64 devices will not receive a native ARM64 Store package." >&2
  PACKAGE_NAME="crosspaste-${BASE_VERSION}-store.x64.msix"
fi

WORK_DIR="$(mktemp -d)"
trap 'rm -rf "$WORK_DIR"' EXIT

if [[ -z "$PACKAGE" ]]; then
  echo "Downloading $PACKAGE_NAME from $OSS_BASE/$VERSION/ ..."
  curl -fsS -o "$WORK_DIR/$PACKAGE_NAME" "$OSS_BASE/$VERSION/$PACKAGE_NAME"
  curl -fsS -o "$WORK_DIR/checksum.txt" "$OSS_BASE/$VERSION/checksum.txt"
  EXPECTED="$(awk -v f="$PACKAGE_NAME" '{sub(/^\*/, "", $2)} $2 == f {print $1}' "$WORK_DIR/checksum.txt")"
  [[ -n "$EXPECTED" ]] || { echo "$PACKAGE_NAME not found in checksum.txt." >&2; exit 1; }
  ACTUAL="$($SHA256 "$WORK_DIR/$PACKAGE_NAME" | awk '{print $1}')"
  [[ "$ACTUAL" == "$EXPECTED" ]] || { echo "SHA256 mismatch for $PACKAGE_NAME: expected $EXPECTED, got $ACTUAL." >&2; exit 1; }
  echo "SHA256 verified: $ACTUAL"
  PACKAGE="$WORK_DIR/$PACKAGE_NAME"
else
  [[ -f "$PACKAGE" ]] || { echo "Store package not found: $PACKAGE" >&2; exit 1; }
fi

verify_store_package_python() {
  local archive="$1"
  python3 - "$archive" "$WORK_DIR" "$ARCH" "$EXPECTED_MANIFEST_VERSION" "$EXPECTED_IDENTITY_NAME" "$EXPECTED_PUBLISHER" <<'PY'
import os
import shutil
import sys
import xml.etree.ElementTree as ET
import zipfile

archive, work_dir, mode, expected_ver, expected_id, expected_pub = sys.argv[1:7]


def local_name(tag: str) -> str:
    return tag.rsplit("}", 1)[-1]


def verify_msix(path: str, expected_arch: str, label: str) -> None:
    try:
        zf = zipfile.ZipFile(path, "r")
    except zipfile.BadZipFile as exc:
        raise SystemExit(f"{label} '{path}' is not a valid ZIP/MSIX archive: {exc}")

    with zf:
        entry_map = {name.replace("\\", "/").lower(): name for name in zf.namelist()}
        manifest_key = entry_map.get("appxmanifest.xml")
        if not manifest_key:
            raise SystemExit(f"{label} '{path}' is missing AppxManifest.xml.")
        if "resources.pri" not in entry_map:
            raise SystemExit(f"{label} '{path}' is missing resources.pri (required for packaged WinUI 3 startup).")
        if "packaging-channel.txt" not in entry_map:
            raise SystemExit(f"{label} '{path}' is missing packaging-channel.txt (required Store channel marker).")
        ch_val = zf.read(entry_map["packaging-channel.txt"]).decode("utf-8").strip().lower()
        if ch_val != "msstore":
            raise SystemExit(f"{label} '{path}' packaging-channel.txt is '{ch_val}', expected 'msstore'.")
        if "netsparkle_ed25519.pub" in entry_map:
            raise SystemExit(f"{label} '{path}' must not contain NetSparkle_Ed25519.pub.")

        xml_bytes = zf.read(manifest_key)
        try:
            root = ET.fromstring(xml_bytes)
        except ET.ParseError as exc:
            raise SystemExit(f"{label} '{path}' has malformed AppxManifest.xml: {exc}")
        if local_name(root.tag) != "Package":
            raise SystemExit(f"{label} '{path}' AppxManifest.xml root is <{root.tag}>, expected <Package>.")
        identity = next((child for child in root if local_name(child.tag) == "Identity"), None)
        if identity is None:
            raise SystemExit(f"Failed to locate <Identity ...> in AppxManifest.xml of {path}.")

        name = identity.attrib.get("Name", "")
        publisher = identity.attrib.get("Publisher", "")
        version = identity.attrib.get("Version", "")
        arch = identity.attrib.get("ProcessorArchitecture", "").strip().lower()

        if name != expected_id:
            raise SystemExit(f"Manifest Identity Name of {label} is '{name}', expected '{expected_id}'.")
        if publisher != expected_pub:
            raise SystemExit(f"Manifest Identity Publisher of {label} is '{publisher}', expected '{expected_pub}'.")
        if version != expected_ver:
            raise SystemExit(
                f"Manifest Version of {label} is '{version}', expected '{expected_ver}' (Store packages must use revision 0)."
            )
        if arch != expected_arch:
            raise SystemExit(
                f"Manifest ProcessorArchitecture of {label} is '{arch}', expected '{expected_arch}'."
            )


if mode == "x64":
    verify_msix(archive, "x64", archive)
    print(f"Manifest verified: Version={expected_ver}, ProcessorArchitecture=x64")
    raise SystemExit(0)

# Multi-architecture .msixbundle validation.
try:
    bundle_zf = zipfile.ZipFile(archive, "r")
except zipfile.BadZipFile as exc:
    raise SystemExit(f"Store bundle '{archive}' is not a valid ZIP/MSIXBUNDLE archive: {exc}")

with bundle_zf:
    entry_map = {name.replace("\\", "/").lower(): name for name in bundle_zf.namelist()}
    bundle_manifest_key = entry_map.get("appxmetadata/appxbundlemanifest.xml")
    if not bundle_manifest_key:
        raise SystemExit(
            f"Package '{archive}' is missing AppxMetadata/AppxBundleManifest.xml "
            "(expected a multi-arch .msixbundle containing x64 and arm64; pass --arch x64 only for legacy single-arch x64 submissions)."
        )

    try:
        root = ET.fromstring(bundle_zf.read(bundle_manifest_key))
    except ET.ParseError as exc:
        raise SystemExit(f"AppxBundleManifest.xml of {archive} is malformed: {exc}")
    if local_name(root.tag) != "Bundle":
        raise SystemExit(f"AppxBundleManifest.xml root of {archive} is <{root.tag}>, expected <Bundle>.")

    identity = next((child for child in root if local_name(child.tag) == "Identity"), None)
    if identity is None:
        raise SystemExit(f"Failed to locate <Identity ...> in AppxBundleManifest.xml of {archive}.")

    b_name = identity.attrib.get("Name", "")
    b_pub = identity.attrib.get("Publisher", "")
    b_ver = identity.attrib.get("Version", "")
    if b_name != expected_id:
        raise SystemExit(f"Bundle Identity Name of {archive} is '{b_name}', expected '{expected_id}'.")
    if b_pub != expected_pub:
        raise SystemExit(f"Bundle Identity Publisher of {archive} is '{b_pub}', expected '{expected_pub}'.")
    if b_ver != expected_ver:
        raise SystemExit(
            f"Bundle Manifest Version of {archive} is '{b_ver}', expected '{expected_ver}' (Store packages must use revision 0)."
        )

    packages_el = next((child for child in root if local_name(child.tag) == "Packages"), None)
    if packages_el is None:
        raise SystemExit(f"AppxBundleManifest.xml of {archive} is missing <Packages>.")

    app_pkgs = [
        pkg for pkg in packages_el
        if local_name(pkg.tag) == "Package" and pkg.attrib.get("Type", "").strip().lower() == "application"
    ]
    if not app_pkgs:
        raise SystemExit(f"AppxBundleManifest.xml of {archive} declares no application <Package> entries.")

    seen_archs: dict[str, str] = {}
    for idx, pkg in enumerate(app_pkgs):
        pkg_arch = pkg.attrib.get("Architecture", "").strip().lower()
        pkg_ver = pkg.attrib.get("Version", "")
        pkg_file = pkg.attrib.get("FileName", "").replace("\\", "/")
        if pkg_ver != expected_ver:
            raise SystemExit(
                f"Bundle package '{pkg_file}' Version is '{pkg_ver}', expected '{expected_ver}' (Store packages must use revision 0)."
            )
        if not pkg_arch:
            raise SystemExit(f"Bundle package '{pkg_file}' is missing Architecture attribute.")
        if pkg_arch in seen_archs:
            raise SystemExit(f"Bundle contains duplicate application architecture '{pkg_arch}'.")
        actual_entry = entry_map.get(pkg_file.lower())
        if not actual_entry:
            raise SystemExit(f"Bundle is missing declared payload '{pkg_file}'.")
        seen_archs[pkg_arch] = pkg_file

        inner_tmp = os.path.join(work_dir, f"verify-inner-{idx}.msix")
        try:
            with bundle_zf.open(actual_entry, "r") as src, open(inner_tmp, "wb") as dst:
                shutil.copyfileobj(src, dst)
            verify_msix(inner_tmp, pkg_arch, f"{archive}!{pkg_file}")
        finally:
            if os.path.exists(inner_tmp):
                os.remove(inner_tmp)

    expected_archs = {"x64", "arm64"}
    if set(seen_archs.keys()) != expected_archs:
        found = ",".join(sorted(seen_archs.keys())) or "none"
        raise SystemExit(
            f"Bundle application architectures of {archive} are '{found}', expected both 'x64' and 'arm64'."
        )

print(f"Bundle manifest verified: Version={expected_ver}, Architectures=x64,arm64")
PY
}

verify_store_package_powershell() {
  local archive="$1"
  local win_archive="$archive"
  local win_work_dir="$WORK_DIR"
  if command -v cygpath >/dev/null 2>&1; then
    win_archive="$(cygpath -w "$archive")"
    win_work_dir="$(cygpath -w "$WORK_DIR")"
  fi
  MSYS_NO_PATHCONV=1 \
  MSYS2_ARG_CONV_EXCL='*' \
  CROSSPASTE_MSIX_PATH="$win_archive" \
  CROSSPASTE_WORK_DIR="$win_work_dir" \
  CROSSPASTE_ARCH_MODE="$ARCH" \
  CROSSPASTE_EXPECTED_VERSION="$EXPECTED_MANIFEST_VERSION" \
  CROSSPASTE_EXPECTED_IDENTITY="$EXPECTED_IDENTITY_NAME" \
  CROSSPASTE_EXPECTED_PUBLISHER="$EXPECTED_PUBLISHER" \
  powershell.exe -NoProfile -NonInteractive -Command '
    $ErrorActionPreference = "Stop"
    Add-Type -AssemblyName System.IO.Compression.FileSystem

    function Verify-InnerMsix {
      param([string]$Path, [string]$ExpectedArch, [string]$Label)
      $z = [System.IO.Compression.ZipFile]::OpenRead($Path)
      try {
        $map = @{}
        foreach ($e in $z.Entries) {
          $map[($e.FullName -replace "\\", "/").ToLowerInvariant()] = $e
        }
        $manifestEntry = $map["appxmanifest.xml"]
        if ($null -eq $manifestEntry) { throw "$Label is missing AppxManifest.xml." }
        if (-not $map.ContainsKey("resources.pri")) { throw "$Label is missing resources.pri (required for packaged WinUI 3 startup)." }
        $chEntry = $map["packaging-channel.txt"]
        if ($null -eq $chEntry) { throw "$Label is missing packaging-channel.txt (required Store channel marker)." }
        $chr = New-Object System.IO.StreamReader($chEntry.Open(), [System.Text.Encoding]::UTF8)
        try { $chVal = $chr.ReadToEnd().Trim().ToLowerInvariant() } finally { $chr.Dispose() }
        if ($chVal -ne "msstore") { throw "$Label packaging-channel.txt is $chVal, expected msstore." }
        if ($map.ContainsKey("netsparkle_ed25519.pub")) { throw "$Label must not contain NetSparkle_Ed25519.pub." }

        $r = New-Object System.IO.StreamReader($manifestEntry.Open(), [System.Text.Encoding]::UTF8)
        try { [xml]$doc = $r.ReadToEnd() } finally { $r.Dispose() }
        $ns = New-Object System.Xml.XmlNamespaceManager($doc.NameTable)
        $ns.AddNamespace("m", $doc.DocumentElement.NamespaceURI)
        $id = $doc.SelectSingleNode("/m:Package/m:Identity", $ns)
        if ($null -eq $id) { throw "Failed to locate <Identity ...> in AppxManifest.xml of $Label." }
        $name = $id.Attributes["Name"].Value
        $pub = $id.Attributes["Publisher"].Value
        $ver = $id.Attributes["Version"].Value
        $arch = $id.Attributes["ProcessorArchitecture"].Value.Trim().ToLowerInvariant()
        if ($name -ne $env:CROSSPASTE_EXPECTED_IDENTITY) { throw "Manifest Identity Name of $Label is $name, expected $($env:CROSSPASTE_EXPECTED_IDENTITY)." }
        if ($pub -ne $env:CROSSPASTE_EXPECTED_PUBLISHER) { throw "Manifest Identity Publisher of $Label mismatch." }
        if ($ver -ne $env:CROSSPASTE_EXPECTED_VERSION) { throw "Manifest Version of $Label is $ver, expected $($env:CROSSPASTE_EXPECTED_VERSION) (Store packages must use revision 0)." }
        if ($arch -ne $ExpectedArch) { throw "Manifest ProcessorArchitecture of $Label is $arch, expected $ExpectedArch." }
      } finally { $z.Dispose() }
    }

    if ($env:CROSSPASTE_ARCH_MODE -eq "x64") {
      Verify-InnerMsix -Path $env:CROSSPASTE_MSIX_PATH -ExpectedArch "x64" -Label $env:CROSSPASTE_MSIX_PATH
      Write-Output "Manifest verified: Version=$($env:CROSSPASTE_EXPECTED_VERSION), ProcessorArchitecture=x64"
      exit 0
    }

    $bz = [System.IO.Compression.ZipFile]::OpenRead($env:CROSSPASTE_MSIX_PATH)
    try {
      $bmap = @{}
      foreach ($e in $bz.Entries) {
        $bmap[($e.FullName -replace "\\", "/").ToLowerInvariant()] = $e
      }
      $bmEntry = $bmap["appxmetadata/appxbundlemanifest.xml"]
      if ($null -eq $bmEntry) {
        throw "Package $($env:CROSSPASTE_MSIX_PATH) is missing AppxMetadata/AppxBundleManifest.xml (expected a multi-arch .msixbundle containing x64 and arm64; pass --arch x64 only for legacy single-arch x64 submissions)."
      }
      $br = New-Object System.IO.StreamReader($bmEntry.Open(), [System.Text.Encoding]::UTF8)
      try { [xml]$bdoc = $br.ReadToEnd() } finally { $br.Dispose() }
      $bns = New-Object System.Xml.XmlNamespaceManager($bdoc.NameTable)
      $bns.AddNamespace("b", $bdoc.DocumentElement.NamespaceURI)
      $bid = $bdoc.SelectSingleNode("/b:Bundle/b:Identity", $bns)
      if ($null -eq $bid) { throw "Failed to locate <Identity ...> in AppxBundleManifest.xml." }
      if ($bid.Attributes["Name"].Value -ne $env:CROSSPASTE_EXPECTED_IDENTITY) { throw "Bundle Identity Name mismatch." }
      if ($bid.Attributes["Publisher"].Value -ne $env:CROSSPASTE_EXPECTED_PUBLISHER) { throw "Bundle Identity Publisher mismatch." }
      if ($bid.Attributes["Version"].Value -ne $env:CROSSPASTE_EXPECTED_VERSION) {
        throw "Bundle Manifest Version is $($bid.Attributes["Version"].Value), expected $($env:CROSSPASTE_EXPECTED_VERSION) (Store packages must use revision 0)."
      }

      $pkgs = $bdoc.SelectNodes("/b:Bundle/b:Packages/b:Package", $bns) | Where-Object {
        $_.Attributes["Type"] -and $_.Attributes["Type"].Value.Trim().ToLowerInvariant() -eq "application"
      }
      if (-not $pkgs) { throw "AppxBundleManifest.xml declares no application <Package> entries." }

      $seen = @{}
      $idx = 0
      foreach ($pkg in $pkgs) {
        $pArch = $pkg.Attributes["Architecture"].Value.Trim().ToLowerInvariant()
        $pVer = $pkg.Attributes["Version"].Value
        $pFile = ($pkg.Attributes["FileName"].Value -replace "\\", "/")
        if ($pVer -ne $env:CROSSPASTE_EXPECTED_VERSION) {
          throw "Bundle package $pFile Version is $pVer, expected $($env:CROSSPASTE_EXPECTED_VERSION) (Store packages must use revision 0)."
        }
        if ($seen.ContainsKey($pArch)) { throw "Bundle contains duplicate application architecture $pArch." }
        $pEntry = $bmap[$pFile.ToLowerInvariant()]
        if ($null -eq $pEntry) { throw "Bundle is missing declared payload $pFile." }
        $seen[$pArch] = $pFile

        $innerTmp = Join-Path $env:CROSSPASTE_WORK_DIR "verify-inner-$idx.msix"
        $idx++
        try {
          [System.IO.Compression.ZipFileExtensions]::ExtractToFile($pEntry, $innerTmp, $true)
          Verify-InnerMsix -Path $innerTmp -ExpectedArch $pArch -Label "$($env:CROSSPASTE_MSIX_PATH)!$pFile"
        } finally {
          if (Test-Path -LiteralPath $innerTmp) { Remove-Item -LiteralPath $innerTmp -Force -ErrorAction SilentlyContinue }
        }
      }

      $sorted = ($seen.Keys | Sort-Object) -join ","
      if ($sorted -ne "arm64,x64") {
        throw "Bundle application architectures are $sorted, expected both x64 and arm64."
      }
      Write-Output "Bundle manifest verified: Version=$($env:CROSSPASTE_EXPECTED_VERSION), Architectures=x64,arm64"
    } finally { $bz.Dispose() }
  '
}

xml_attr() {
  local tag="$1"
  local attr="$2"
  printf '%s' "$tag" | awk -v key=" ${attr}=\"" '
    {
      idx = index($0, key)
      if (idx > 0) {
        rest = substr($0, idx + length(key))
        end = index(rest, "\"")
        if (end > 0) {
          print substr(rest, 1, end - 1)
        }
      }
    }
  '
}

find_zip_entry_unzip() {
  local archive="$1"
  local target_lower="$2"
  unzip -Z1 "$archive" | awk -v t="$target_lower" '
    {
      orig = $0
      norm = $0
      gsub(/\\/, "/", norm)
      if (!found && tolower(norm) == t) {
        print orig
        found = 1
      }
    }
    END { exit(found ? 0 : 1) }
  '
}

verify_single_msix_unzip() {
  local msix_path="$1"
  local expected_arch="$2"
  local label="$3"

  local manifest_entry
  manifest_entry="$(find_zip_entry_unzip "$msix_path" "appxmanifest.xml")" || {
    echo "$label is missing AppxManifest.xml." >&2
    return 1
  }
  find_zip_entry_unzip "$msix_path" "resources.pri" >/dev/null || {
    echo "$label is missing resources.pri (required for packaged WinUI 3 startup)." >&2
    return 1
  }
  local channel_entry channel_val
  channel_entry="$(find_zip_entry_unzip "$msix_path" "packaging-channel.txt")" || {
    echo "$label is missing packaging-channel.txt (required Store channel marker)." >&2
    return 1
  }
  channel_val="$(unzip -p "$msix_path" "$channel_entry" | tr -d '\r\n ' | tr '[:upper:]' '[:lower:]')"
  [[ "$channel_val" == "msstore" ]] || {
    echo "$label packaging-channel.txt is '$channel_val', expected 'msstore'." >&2
    return 1
  }
  if find_zip_entry_unzip "$msix_path" "netsparkle_ed25519.pub" >/dev/null 2>&1; then
    echo "$label must not contain NetSparkle_Ed25519.pub." >&2
    return 1
  fi

  local manifest_xml identity_tag m_name m_pub m_ver m_arch
  manifest_xml="$(unzip -p "$msix_path" "$manifest_entry")"
  identity_tag="$(printf '%s' "$manifest_xml" | tr '\r\n\t' '   ' | awk '{ if (match($0, /<Identity [^>]*>/)) print substr($0, RSTART, RLENGTH) }')"
  [[ -n "$identity_tag" ]] || {
    echo "Failed to locate <Identity ...> in AppxManifest.xml of $label." >&2
    return 1
  }
  m_name="$(xml_attr "$identity_tag" "Name")"
  m_pub="$(xml_attr "$identity_tag" "Publisher")"
  m_ver="$(xml_attr "$identity_tag" "Version")"
  m_arch="$(xml_attr "$identity_tag" "ProcessorArchitecture" | tr '[:upper:]' '[:lower:]')"

  [[ "$m_name" == "$EXPECTED_IDENTITY_NAME" ]] || {
    echo "Manifest Identity Name of $label is '$m_name', expected '$EXPECTED_IDENTITY_NAME'." >&2
    return 1
  }
  [[ "$m_pub" == "$EXPECTED_PUBLISHER" ]] || {
    echo "Manifest Identity Publisher of $label is '$m_pub', expected '$EXPECTED_PUBLISHER'." >&2
    return 1
  }
  [[ "$m_ver" == "$EXPECTED_MANIFEST_VERSION" ]] || {
    echo "Manifest Version of $label is '$m_ver', expected '$EXPECTED_MANIFEST_VERSION' (Store packages must use revision 0)." >&2
    return 1
  }
  [[ "$m_arch" == "$expected_arch" ]] || {
    echo "Manifest ProcessorArchitecture of $label is '$m_arch', expected '$expected_arch'." >&2
    return 1
  }
}

verify_store_package_unzip() {
  local archive="$1"
  if [[ "$ARCH" == "x64" ]]; then
    verify_single_msix_unzip "$archive" "x64" "$archive"
    echo "Manifest verified: Version=$EXPECTED_MANIFEST_VERSION, ProcessorArchitecture=x64"
    return 0
  fi

  local bundle_manifest_entry
  bundle_manifest_entry="$(find_zip_entry_unzip "$archive" "appxmetadata/appxbundlemanifest.xml")" || {
    echo "Package '$archive' is missing AppxMetadata/AppxBundleManifest.xml (expected a multi-arch .msixbundle containing x64 and arm64; pass --arch x64 only for legacy single-arch x64 submissions)." >&2
    return 1
  }

  local bundle_xml flat_xml b_id b_name b_pub b_ver
  bundle_xml="$(unzip -p "$archive" "$bundle_manifest_entry")"
  flat_xml="$(printf '%s' "$bundle_xml" | tr '\r\n\t' '   ')"
  b_id="$(printf '%s' "$flat_xml" | awk '{ if (match($0, /<Identity [^>]*>/)) print substr($0, RSTART, RLENGTH) }')"
  [[ -n "$b_id" ]] || {
    echo "Failed to locate <Identity ...> in AppxBundleManifest.xml of $archive." >&2
    return 1
  }
  b_name="$(xml_attr "$b_id" "Name")"
  b_pub="$(xml_attr "$b_id" "Publisher")"
  b_ver="$(xml_attr "$b_id" "Version")"
  [[ "$b_name" == "$EXPECTED_IDENTITY_NAME" ]] || {
    echo "Bundle Identity Name of $archive is '$b_name', expected '$EXPECTED_IDENTITY_NAME'." >&2
    return 1
  }
  [[ "$b_pub" == "$EXPECTED_PUBLISHER" ]] || {
    echo "Bundle Identity Publisher of $archive is '$b_pub', expected '$EXPECTED_PUBLISHER'." >&2
    return 1
  }
  [[ "$b_ver" == "$EXPECTED_MANIFEST_VERSION" ]] || {
    echo "Bundle Manifest Version of $archive is '$b_ver', expected '$EXPECTED_MANIFEST_VERSION' (Store packages must use revision 0)." >&2
    return 1
  }

  local seen_x64=0 seen_arm64=0 seen_other=0 idx=0
  local pkg_tag pkg_type pkg_arch pkg_ver pkg_file pkg_file_lower actual_entry inner_tmp
  while IFS= read -r pkg_tag; do
    [[ -n "$pkg_tag" ]] || continue
    pkg_type="$(xml_attr "$pkg_tag" "Type" | tr '[:upper:]' '[:lower:]')"
    [[ "$pkg_type" == "application" ]] || continue

    pkg_arch="$(xml_attr "$pkg_tag" "Architecture" | tr '[:upper:]' '[:lower:]')"
    pkg_ver="$(xml_attr "$pkg_tag" "Version")"
    pkg_file="$(xml_attr "$pkg_tag" "FileName")"
    [[ "$pkg_ver" == "$EXPECTED_MANIFEST_VERSION" ]] || {
      echo "Bundle package '$pkg_file' Version is '$pkg_ver', expected '$EXPECTED_MANIFEST_VERSION' (Store packages must use revision 0)." >&2
      return 1
    }
    case "$pkg_arch" in
      x64)
        [[ "$seen_x64" -eq 0 ]] || { echo "Bundle contains duplicate application architecture 'x64'." >&2; return 1; }
        seen_x64=1
        ;;
      arm64)
        [[ "$seen_arm64" -eq 0 ]] || { echo "Bundle contains duplicate application architecture 'arm64'." >&2; return 1; }
        seen_arm64=1
        ;;
      *)
        seen_other=1
        echo "Unexpected application architecture '$pkg_arch' in bundle $archive." >&2
        return 1
        ;;
    esac

    pkg_file_lower="$(printf '%s' "$pkg_file" | tr '\\' '/' | tr '[:upper:]' '[:lower:]')"
    actual_entry="$(find_zip_entry_unzip "$archive" "$pkg_file_lower")" || {
      echo "Bundle is missing declared payload '$pkg_file'." >&2
      return 1
    }
    inner_tmp="$WORK_DIR/verify-inner-${idx}.msix"
    idx=$((idx + 1))
    unzip -p "$archive" "$actual_entry" > "$inner_tmp"
    verify_single_msix_unzip "$inner_tmp" "$pkg_arch" "${archive}!${pkg_file}"
    rm -f "$inner_tmp"
  done < <(printf '%s' "$flat_xml" | grep -o '<Package [^>]*>' || true)

  if [[ "$seen_x64" -ne 1 || "$seen_arm64" -ne 1 || "$seen_other" -ne 0 ]]; then
    echo "Bundle application architectures of $archive must contain both 'x64' and 'arm64'." >&2
    return 1
  fi
  echo "Bundle manifest verified: Version=$EXPECTED_MANIFEST_VERSION, Architectures=x64,arm64"
}

verify_store_package() {
  local archive="$1"
  if command -v python3 >/dev/null 2>&1; then
    verify_store_package_python "$archive"
    return $?
  fi
  if command -v powershell.exe >/dev/null 2>&1; then
    verify_store_package_powershell "$archive"
    return $?
  fi
  if command -v unzip >/dev/null 2>&1; then
    verify_store_package_unzip "$archive"
    return $?
  fi
  echo "Cannot verify Store package manifest inside $archive: none of python3, powershell.exe, or unzip is available on PATH." >&2
  return 1
}

verify_store_package "$PACKAGE"

release_notes() {
  local file="$1"
  if command -v python3 >/dev/null 2>&1; then
    python3 - "$file" "$BASE_VERSION" "$RELEASE_NOTES_MAX" <<'PY'
import sys

path, ver, max_units_raw = sys.argv[1:4]
max_units = int(max_units_raw)
prefix = f"# [{ver}]"

started = False
done = False
out = ""
buf = ""


def utf16_len(text: str) -> int:
    return len(text.encode("utf-16-le")) // 2


def flush() -> None:
    global buf, out, done
    if not buf or done:
        buf = ""
        return
    candidate = buf if not out else f"{out}\n\n{buf}"
    if utf16_len(candidate) <= max_units:
        out = candidate
    else:
        done = True
    buf = ""


with open(path, "r", encoding="utf-8") as fh:
    for raw_line in fh:
        line = raw_line.rstrip("\r\n")
        if line.startswith("# ["):
            if started:
                break
            if line.startswith(prefix):
                started = True
            continue
        if not started:
            continue
        if line.startswith("## "):
            flush()
            buf = "• " + line[3:]
            continue
        if line.strip():
            buf = line if not buf else f"{buf}\n{line}"

flush()
sys.stdout.buffer.write(out.encode("utf-8"))
PY
    return $?
  fi
  jq -jRs --arg ver "$BASE_VERSION" --argjson max "$RELEASE_NOTES_MAX" '
    def utf16_len: explode | map(if . > 65535 then 2 else 1 end) | add // 0;
    def flush($st):
      if ($st.buf == "") or $st.done then
        $st | .buf = ""
      else
        (if $st.out == "" then $st.buf else ($st.out + "\n\n" + $st.buf) end) as $cand
        | if ($cand | utf16_len) <= $max then
            $st | .out = $cand | .buf = ""
          else
            $st | .done = true | .buf = ""
          end
      end;
    ("# [" + $ver + "]") as $prefix
    | (
        reduce (split("\n")[] | sub("\r$"; "")) as $line (
          {started: false, ended: false, done: false, out: "", buf: ""};
          if .ended then
            .
          elif ($line | startswith("# [")) then
            if .started then
              flush(.) | .ended = true
            elif ($line | startswith($prefix)) then
              .started = true
            else
              .
            end
          elif (.started | not) then
            .
          elif ($line | startswith("## ")) then
            flush(.) | .buf = ("• " + ($line[3:]))
          elif (($line | gsub("^[[:space:]]+|[[:space:]]+$"; "")) != "") then
            .buf = (if .buf == "" then $line else (.buf + "\n" + $line) end)
          else
            .
          end
        )
        | if .ended then . else flush(.) end
        | .out
      )
  ' "$file" | tr -d '\r'
}

NOTES_EN="$(release_notes "$WHATS_NEW_DIR/en.md")"
NOTES_EN="${NOTES_EN//$'\r'/}"
[[ -n "$NOTES_EN" ]] || { echo "No '# [$BASE_VERSION]' section found in $WHATS_NEW_DIR/en.md." >&2; exit 1; }

NOTES_MAP_JSON='{}'
NOTES_SUMMARY=""
NOTE_TMP="$WORK_DIR/note-current.txt"
for md_file in "$WHATS_NEW_DIR"/*.md; do
  [[ -f "$md_file" ]] || continue
  stem="${md_file##*/}"
  stem="${stem%.md}"
  notes_text="$(release_notes "$md_file")"
  notes_text="${notes_text//$'\r'/}"
  if [[ -z "$notes_text" ]]; then
    echo "WARNING: no '# [$BASE_VERSION]' section in $md_file — skipping dedicated '$stem' notes." >&2
    continue
  fi
  if command -v python3 >/dev/null 2>&1; then
    read -r char_len u16_len < <(printf '%s' "$notes_text" | python3 -c 'import sys; s = sys.stdin.buffer.read().decode("utf-8"); u16 = len(s.encode("utf-16-le")) // 2; sys.stdout.buffer.write(f"{len(s)} {u16}\n".encode("ascii"))' | tr -d '\r')
  else
    char_len="$(printf '%s' "$notes_text" | jq -jRs 'length' | tr -d '\r')"
    u16_len="$(printf '%s' "$notes_text" | jq -jRs 'explode | map(if . > 65535 then 2 else 1 end) | add // 0' | tr -d '\r')"
  fi
  char_len="${char_len%$'\r'}"
  u16_len="${u16_len%$'\r'}"
  if [[ "$u16_len" -gt "$RELEASE_NOTES_MAX" ]]; then
    echo "Release notes for '$stem' exceed $RELEASE_NOTES_MAX UTF-16 code units ($u16_len)." >&2
    exit 1
  fi
  printf '%s' "$notes_text" > "$NOTE_TMP"
  NOTES_MAP_JSON="$(jq -c --arg k "$stem" --rawfile v "$NOTE_TMP" '. + {($k): $v}' <<<"$NOTES_MAP_JSON" | tr -d '\r')"
  NOTES_SUMMARY+="$(printf '  %-8s chars=%d utf16=%d\n' "$stem" "$char_len" "$u16_len")"$'\n'
done

NOTES_ZH="$(jq -r '.zh // ""' <<<"$NOTES_MAP_JSON" | tr -d '\r')"
echo "--- en-us release notes (${#NOTES_EN} chars) ---"
echo "$NOTES_EN"
echo "--- zh-cn release notes ---"
echo "$NOTES_ZH"
echo "--- loaded whats-new locales ---"
printf '%s' "$NOTES_SUMMARY"
echo "-----------------------------------------------"

NOTES_MAP_FILE="$WORK_DIR/notes-map.json"
printf '%s\n' "$NOTES_MAP_JSON" > "$NOTES_MAP_FILE"

if [[ "$DRY_RUN" == 1 ]]; then
  echo "Dry run: would upload $PACKAGE to product $PRODUCT_ID via 'msstore publish \"$PACKAGE\" --appId \"$PRODUCT_ID\" --noCommit', then patch release notes, publish, poll."
  exit 0
fi

echo "Uploading package into a fresh pending submission ..."
msstore publish "$PACKAGE" --appId "$PRODUCT_ID" --noCommit

echo "Fetching the pending submission ..."
SUBMISSION_FILE="$WORK_DIR/submission.json"
msstore submission get "$PRODUCT_ID" | tr -d '\r' | sed -e $'s/\x1b\\[[0-9;]*m//g' | awk '/^\{/{found=1} found' > "$SUBMISSION_FILE"
jq -e . "$SUBMISSION_FILE" >/dev/null || { echo "Could not parse submission JSON from 'msstore submission get'." >&2; exit 1; }

jq -e '.Status and .Status != "Published"' "$SUBMISSION_FILE" >/dev/null || {
  echo "Fetched submission is not a pending draft (Status=$(jq -r .Status "$SUBMISSION_FILE" | tr -d '\r')); aborting before touching metadata." >&2
  exit 1
}

jq -e '.Listings | type == "object"' "$SUBMISSION_FILE" >/dev/null || {
  echo "Submission JSON missing object 'Listings' (top-level keys: $(jq -r 'keys | join(", ")' "$SUBMISSION_FILE" | tr -d '\r')); refusing to guess." >&2
  exit 1
}

LISTING_KEYS="$(jq -r '.Listings | keys | join(", ")' "$SUBMISSION_FILE" | tr -d '\r')"
echo "Found submission listing locales: ${LISTING_KEYS:-<none>}"

PLAN_FILE="$WORK_DIR/plan.json"
jq -c --slurpfile notes "$NOTES_MAP_FILE" '
  ($notes[0]) as $notesMap
  | ($notesMap | with_entries(.key |= ascii_downcase)) as $lowerNotes
  | ($notesMap | keys | map({key: ascii_downcase, value: .}) | from_entries) as $canonicalKeys
  | .Listings
  | to_entries
  | map(
      .key as $rawKey
      | ($rawKey | ascii_downcase | gsub("_"; "-")) as $norm
      | if (.value.BaseListing | type != "object") then
          {listingKey: $rawKey, action: "skip", reason: "missing BaseListing"}
        elif ($norm | test("^[a-z]{2,3}(-[a-z0-9]{2,8})*$") | not) then
          {listingKey: $rawKey, action: "skip", reason: "malformed BCP-47 key"}
        else
          ($norm | split("-")) as $parts
          | $parts[0] as $primary
          | if $primary == "zh" then
              if ($parts[1:] | any(. == "hant" or . == "tw" or . == "hk" or . == "mo")) then
                if (($lowerNotes["zh-hant"] // "") != "") then
                  {listingKey: $rawKey, action: "patch", sourceLocale: $canonicalKeys["zh-hant"], fallback: false}
                else
                  {listingKey: $rawKey, action: "patch", sourceLocale: $canonicalKeys["en"], fallback: true}
                end
              else
                if (($lowerNotes["zh"] // "") != "") then
                  {listingKey: $rawKey, action: "patch", sourceLocale: $canonicalKeys["zh"], fallback: false}
                else
                  {listingKey: $rawKey, action: "patch", sourceLocale: $canonicalKeys["en"], fallback: true}
                end
              end
            elif (($lowerNotes[$norm] // "") != "") then
              {listingKey: $rawKey, action: "patch", sourceLocale: $canonicalKeys[$norm], fallback: false}
            elif (($lowerNotes[$primary] // "") != "") then
              {listingKey: $rawKey, action: "patch", sourceLocale: $canonicalKeys[$primary], fallback: false}
            else
              {listingKey: $rawKey, action: "patch", sourceLocale: $canonicalKeys["en"], fallback: true}
            end
        end
    )
' "$SUBMISSION_FILE" | tr -d '\r' > "$PLAN_FILE"

while IFS= read -r row; do
  row="${row%$'\r'}"
  [[ -n "$row" ]] || continue
  lkey="$(jq -r '.listingKey' <<<"$row" | tr -d '\r')"
  reason="$(jq -r '.reason' <<<"$row" | tr -d '\r')"
  echo "WARNING: skipping listing '$lkey' ($reason)." >&2
done < <(jq -c '.[] | select(.action == "skip")' "$PLAN_FILE" | tr -d '\r')

PATCH_COUNT="$(jq '[.[] | select(.action == "patch")] | length' "$PLAN_FILE" | tr -d '\r')"
if [[ "$PATCH_COUNT" -eq 0 ]]; then
  echo "No valid BCP-47 listing with BaseListing found in submission (found keys: ${LISTING_KEYS:-<none>}); refusing to guess." >&2
  exit 1
fi

while IFS= read -r row; do
  row="${row%$'\r'}"
  [[ -n "$row" ]] || continue
  lkey="$(jq -r '.listingKey' <<<"$row" | tr -d '\r')"
  src="$(jq -r '.sourceLocale' <<<"$row" | tr -d '\r')"
  fb="$(jq -r '.fallback' <<<"$row" | tr -d '\r')"
  if [[ "$fb" == "true" ]]; then
    echo "WARNING: no dedicated whats-new translation for listing '$lkey' — falling back to '$src'." >&2
  fi
  echo "Patching release notes: $lkey <- $src"
done < <(jq -c '.[] | select(.action == "patch")' "$PLAN_FILE" | tr -d '\r')

PATCHED_FILE="$WORK_DIR/patched-submission.json"
jq -c --slurpfile notes "$NOTES_MAP_FILE" --slurpfile plan "$PLAN_FILE" '
  ($notes[0]) as $notesMap
  | reduce ($plan[0][] | select(.action == "patch")) as $item (
      .;
      .Listings[$item.listingKey].BaseListing.ReleaseNotes = $notesMap[$item.sourceLocale]
    )
' "$SUBMISSION_FILE" | tr -d '\r' > "$PATCHED_FILE"

if command -v python3 >/dev/null 2>&1; then
  python3 - "$PATCHED_FILE" "$NOTES_MAP_FILE" "$PLAN_FILE" "$RELEASE_NOTES_MAX" <<'PY'
import json
import sys

patched_path, notes_path, plan_path, max_units_raw = sys.argv[1:5]
max_units = int(max_units_raw)
with open(notes_path, "r", encoding="utf-8") as fh:
    notes = json.load(fh)
with open(plan_path, "r", encoding="utf-8") as fh:
    plan = json.load(fh)
with open(patched_path, "r", encoding="utf-8") as fh:
    patched = json.load(fh)

for entry in plan:
    if entry["action"] != "patch":
        continue
    lkey = entry["listingKey"]
    expected = notes[entry["sourceLocale"]]
    actual = patched["Listings"][lkey]["BaseListing"]["ReleaseNotes"]
    if actual != expected:
        raise SystemExit(f"Release-notes patch did not take effect for listing '{lkey}'; aborting.")
    u16_len = len(actual.encode("utf-16-le")) // 2
    if u16_len > max_units:
        raise SystemExit(
            f"Release notes for listing '{lkey}' exceed {max_units} UTF-16 code units ({u16_len}); aborting."
        )
PY
else
  jq -e --slurpfile notes "$NOTES_MAP_FILE" --slurpfile plan "$PLAN_FILE" '
    . as $root
    | ($notes[0]) as $notesMap
    | all($plan[0][] | select(.action == "patch");
        . as $item | $root.Listings[$item.listingKey].BaseListing.ReleaseNotes == $notesMap[$item.sourceLocale]
      )
  ' "$PATCHED_FILE" >/dev/null || {
    echo "Release-notes patch verification failed; aborting." >&2
    exit 1
  }
fi

echo "Updating submission metadata (release notes) via stdin ..."
msstore submission updateMetadata "$PRODUCT_ID" - < "$PATCHED_FILE"

echo "Committing the submission ..."
msstore submission publish "$PRODUCT_ID"

echo "Polling submission status until the Store finishes processing ..."
msstore submission poll "$PRODUCT_ID"
