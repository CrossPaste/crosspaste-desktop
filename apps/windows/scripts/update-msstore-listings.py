#!/usr/bin/env python3
"""Update Microsoft Store Partner Center listings and screenshots via Dev Center Ingestion API v1.0.

Pure Python 3 standard library implementation so CI runners need zero extra packages.
Leaves the submission as a PendingCommit draft unless --commit is explicitly passed.
"""

from __future__ import annotations

import argparse
import io
import json
import os
import posixpath
import re
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
import zipfile
from dataclasses import dataclass
from pathlib import Path
from typing import Any

TOKEN_URL_TEMPLATE = "https://login.microsoftonline.com/{tenant_id}/oauth2/token"
API_BASE = "https://manage.devcenter.microsoft.com/v1.0/my/applications"
PNG_MAGIC = b"\x89PNG\r\n\x1a\n"
BCP47_RE = re.compile(r"^[A-Za-z]{2,3}(-[A-Za-z0-9]{2,8})*$")
MAX_DESCRIPTION_LEN = 10_000
MAX_FEATURES = 20
MAX_FEATURE_LEN = 200
MAX_KEYWORDS = 7
MAX_KEYWORD_LEN = 30
MAX_RELEASE_NOTES_UTF16 = 1490
MAX_IMAGES = 10
MAX_CAPTION_LEN = 200
MAX_IMAGE_BYTES = 5 * 1024 * 1024
MAX_NOTES_FOR_CERTIFICATION_LEN = 10_000
ALLOWED_SUBMISSION_CONFIG_KEYS = frozenset({"hasExternalInAppProducts", "notesForCertification"})
DEFAULT_BASELINE_LOCALES = ("en", "zh", "zh-hant", "de", "es", "fa", "fr", "ja", "ko", "pt-br")
POLLING_COMMIT_STATUSES = frozenset({"commitstarted"})
CONFIRMED_COMMIT_STATUSES = frozenset(
    {"preprocessing", "certification", "release", "publishing", "published"}
)


@dataclass(frozen=True)
class ValidatedSubmissionConfig:
    has_external_in_app_products: bool | None = None
    notes_for_certification: str | None = None


@dataclass(frozen=True)
class ValidatedImage:
    zip_name: str
    caption: str
    source_path: str
    data: bytes


@dataclass(frozen=True)
class ValidatedListing:
    locale_key: str
    title: str
    description: str
    features: list[str]
    keywords: list[str]
    release_notes: str | None
    copyright_info: str | None
    dev_studio: str | None
    images: list[ValidatedImage] | None


@dataclass(frozen=True)
class PatchSummary:
    updated_locales: list[str]
    added_locales: list[str]
    deleted_screenshots: int
    uploaded_images: list[ValidatedImage]
    preserved_screenshot_locales: list[str]
    has_external_in_app_products: bool | None = None
    updated_notes_for_certification: bool = False


def utf16_len(text: str) -> int:
    return len(text.encode("utf-16-le")) // 2


def redact_url(url: str) -> str:
    parsed = urllib.parse.urlsplit(url)
    if not parsed.query:
        return url
    return urllib.parse.urlunsplit((parsed.scheme, parsed.netloc, parsed.path, "<redacted>", ""))


def redact_secrets(text: str, secrets: list[str]) -> str:
    out = text
    for secret in secrets:
        if secret:
            out = out.replace(secret, "<redacted>")
    return re.sub(r"([?&](?:sig|access_token)=)[^&\s\"']+", r"\1<redacted>", out, flags=re.I)


def encode_sas_query_pluses(url: str) -> str:
    """Encode literal '+' in URL query string to '%2B' without double-encoding existing '%2B'."""
    parsed = urllib.parse.urlsplit(url)
    if "+" not in parsed.query:
        return url
    query = parsed.query.replace("+", "%2B")
    return urllib.parse.urlunsplit((parsed.scheme, parsed.netloc, parsed.path, query, parsed.fragment))


def _check_safe_rel_path(raw: str) -> str:
    if not raw or "\x00" in raw or "\\" in raw:
        raise ValueError(f"Unsafe path in pack: {raw!r}")
    if raw.startswith("/"):
        raise ValueError(f"Absolute path not allowed in pack: {raw!r}")
    norm = posixpath.normpath(raw)
    if norm in (".", "..") or norm.startswith("../") or norm.startswith("/"):
        raise ValueError(f"Path traversal not allowed in pack: {raw!r}")
    return norm


def _read_pack_entries(pack_path: Path) -> tuple[dict[str, Any], dict[str, bytes], dict[str, Any] | None]:
    """Read listings.json, optional submission.json, and referenced PNG bytes from a directory or .zip archive."""
    if not pack_path.exists():
        raise FileNotFoundError(f"Pack path does not exist: {pack_path}")

    if pack_path.is_dir():
        listings_path = pack_path / "listings.json"
        if not listings_path.is_file():
            raise ValueError(f"Missing listings.json in directory pack: {pack_path}")
        listings_obj = json.loads(listings_path.read_text(encoding="utf-8"))
        submission_path = pack_path / "submission.json"
        submission_obj = (
            json.loads(submission_path.read_text(encoding="utf-8"))
            if submission_path.is_file()
            else None
        )
        file_map: dict[str, bytes] = {}
        root_resolved = pack_path.resolve()
        for entry in _iter_image_paths(listings_obj):
            rel = _check_safe_rel_path(entry)
            target = (pack_path / rel).resolve()
            try:
                target.relative_to(root_resolved)
            except ValueError as exc:
                raise ValueError(f"Image path escapes pack directory: {entry!r}") from exc
            if not target.is_file():
                raise ValueError(f"Missing screenshot file in pack: {rel}")
            file_map[rel] = target.read_bytes()
        return listings_obj, file_map, submission_obj

    if not zipfile.is_zipfile(pack_path):
        raise ValueError(f"Pack must be a directory or valid .zip archive: {pack_path}")

    with zipfile.ZipFile(pack_path, "r") as zf:
        members: dict[str, zipfile.ZipInfo] = {}
        for info in zf.infolist():
            if info.is_dir():
                continue
            rel = _check_safe_rel_path(info.filename)
            members[rel] = info

        if "listings.json" in members:
            prefix = ""
        else:
            candidates = [name for name in members if name.endswith("/listings.json") and name.count("/") == 1]
            if len(candidates) != 1:
                raise ValueError(
                    "ZIP pack must contain listings.json at root or inside a single top-level directory"
                )
            prefix = candidates[0].rsplit("/", 1)[0] + "/"

        listings_raw = zf.read(members[prefix + "listings.json"])
        listings_obj = json.loads(listings_raw.decode("utf-8"))
        submission_member = prefix + "submission.json"
        submission_obj = (
            json.loads(zf.read(members[submission_member]).decode("utf-8"))
            if submission_member in members
            else None
        )
        file_map = {}
        for entry in _iter_image_paths(listings_obj):
            rel = _check_safe_rel_path(entry)
            member_name = prefix + rel
            if member_name not in members:
                raise ValueError(f"Missing screenshot file in ZIP pack: {rel}")
            file_map[rel] = zf.read(members[member_name])
        return listings_obj, file_map, submission_obj


def _iter_image_paths(listings_obj: Any) -> list[str]:
    if not isinstance(listings_obj, dict):
        raise ValueError("listings.json root must be a JSON object")
    paths: list[str] = []
    for key, spec in listings_obj.items():
        if not isinstance(spec, dict):
            raise ValueError(f"[{key}] listing entry must be a JSON object")
        images = spec.get("Images")
        if images is None:
            continue
        if not isinstance(images, list):
            raise ValueError(f"[{key}] Images must be a list or null")
        for img in images:
            if not isinstance(img, dict) or not isinstance(img.get("file"), str):
                raise ValueError(f"[{key}] each image entry must contain string field 'file'")
            paths.append(img["file"])
    return paths


def validate_submission_config(raw: Any) -> ValidatedSubmissionConfig:
    if not isinstance(raw, dict):
        raise ValueError("submission.json root must be a JSON object")
    unknown = sorted(set(raw.keys()) - ALLOWED_SUBMISSION_CONFIG_KEYS)
    if unknown:
        raise ValueError(f"Unsupported key(s) in submission config: {', '.join(unknown)}")

    has_ext_raw = raw.get("hasExternalInAppProducts")
    if has_ext_raw is not None and not isinstance(has_ext_raw, bool):
        raise ValueError("submission config 'hasExternalInAppProducts' must be a boolean")

    notes_raw = raw.get("notesForCertification")
    if notes_raw is not None:
        if not isinstance(notes_raw, str) or not notes_raw.strip():
            raise ValueError("submission config 'notesForCertification' must be a non-empty string")
        if len(notes_raw) > MAX_NOTES_FOR_CERTIFICATION_LEN:
            raise ValueError(
                f"submission config 'notesForCertification' length {len(notes_raw)} > {MAX_NOTES_FOR_CERTIFICATION_LEN}"
            )

    if has_ext_raw is None and notes_raw is None:
        raise ValueError("submission config must specify at least one supported field")

    return ValidatedSubmissionConfig(
        has_external_in_app_products=has_ext_raw,
        notes_for_certification=notes_raw,
    )


def _read_embedded_submission_config(pack_path: Path) -> dict[str, Any] | None:
    """Read optional submission.json from a directory or .zip pack without loading screenshot bytes."""
    if not pack_path.exists():
        raise FileNotFoundError(f"Pack path does not exist: {pack_path}")

    if pack_path.is_dir():
        submission_path = pack_path / "submission.json"
        if not submission_path.is_file():
            return None
        return json.loads(submission_path.read_text(encoding="utf-8"))

    if not zipfile.is_zipfile(pack_path):
        raise ValueError(f"Pack must be a directory or valid .zip archive: {pack_path}")

    with zipfile.ZipFile(pack_path, "r") as zf:
        members: dict[str, zipfile.ZipInfo] = {}
        for info in zf.infolist():
            if info.is_dir():
                continue
            rel = _check_safe_rel_path(info.filename)
            members[rel] = info

        if "listings.json" in members:
            prefix = ""
        else:
            candidates = [name for name in members if name.endswith("/listings.json") and name.count("/") == 1]
            if len(candidates) != 1:
                raise ValueError(
                    "ZIP pack must contain listings.json at root or inside a single top-level directory"
                )
            prefix = candidates[0].rsplit("/", 1)[0] + "/"

        submission_member = prefix + "submission.json"
        if submission_member not in members:
            return None
        return json.loads(zf.read(members[submission_member]).decode("utf-8"))


def load_and_validate_submission_config(
    pack_path: Path,
    explicit_path: Path | None = None,
) -> ValidatedSubmissionConfig | None:
    if explicit_path is not None:
        if not explicit_path.is_file():
            raise FileNotFoundError(f"Submission config file does not exist: {explicit_path}")
        raw = json.loads(explicit_path.read_text(encoding="utf-8"))
        return validate_submission_config(raw)

    embedded = _read_embedded_submission_config(pack_path)
    if embedded is None:
        return None
    return validate_submission_config(embedded)


def load_and_validate_pack(pack_path: Path) -> list[ValidatedListing]:
    listings_obj, file_map, _ = _read_pack_entries(pack_path)
    if not listings_obj:
        raise ValueError("listings.json contains no locales")

    seen_zip_names: set[str] = set()
    seen_locale_keys: set[str] = set()
    result: list[ValidatedListing] = []

    for locale_key, spec in listings_obj.items():
        if not isinstance(locale_key, str) or not BCP47_RE.match(locale_key):
            raise ValueError(f"Invalid BCP-47 locale key: {locale_key!r}")
        lower_key = locale_key.lower()
        if lower_key in seen_locale_keys:
            raise ValueError(f"Duplicate locale key (case-insensitive): {locale_key!r}")
        seen_locale_keys.add(lower_key)

        desc = spec.get("Description")
        if not isinstance(desc, str) or not desc.strip():
            raise ValueError(f"[{locale_key}] Description must be a non-empty string")
        if len(desc) > MAX_DESCRIPTION_LEN:
            raise ValueError(f"[{locale_key}] Description length {len(desc)} > {MAX_DESCRIPTION_LEN}")

        features = spec.get("Features")
        if not isinstance(features, list) or not (1 <= len(features) <= MAX_FEATURES):
            raise ValueError(f"[{locale_key}] Features must contain 1..{MAX_FEATURES} items")
        clean_features: list[str] = []
        for feat in features:
            if not isinstance(feat, str) or not feat.strip():
                raise ValueError(f"[{locale_key}] Feature must be a non-empty string")
            if len(feat) > MAX_FEATURE_LEN:
                raise ValueError(f"[{locale_key}] Feature length {len(feat)} > {MAX_FEATURE_LEN}")
            clean_features.append(feat)

        keywords = spec.get("Keywords", [])
        if not isinstance(keywords, list) or len(keywords) > MAX_KEYWORDS:
            raise ValueError(f"[{locale_key}] Keywords must contain 0..{MAX_KEYWORDS} items")
        clean_keywords: list[str] = []
        seen_kw: set[str] = set()
        for kw in keywords:
            if not isinstance(kw, str) or not kw.strip():
                raise ValueError(f"[{locale_key}] Keyword must be a non-empty string")
            if len(kw) > MAX_KEYWORD_LEN:
                raise ValueError(f"[{locale_key}] Keyword length {len(kw)} > {MAX_KEYWORD_LEN}")
            kw_low = kw.lower()
            if kw_low in seen_kw:
                raise ValueError(f"[{locale_key}] Duplicate keyword: {kw!r}")
            seen_kw.add(kw_low)
            clean_keywords.append(kw)

        release_notes: str | None
        if "ReleaseNotes" not in spec or spec.get("ReleaseNotes") is None:
            release_notes = None
        else:
            raw_rn = spec.get("ReleaseNotes")
            if not isinstance(raw_rn, str):
                raise ValueError(f"[{locale_key}] ReleaseNotes must be a string or null")
            rn_u16 = utf16_len(raw_rn)
            if rn_u16 > MAX_RELEASE_NOTES_UTF16:
                raise ValueError(
                    f"[{locale_key}] ReleaseNotes UTF-16 length {rn_u16} > {MAX_RELEASE_NOTES_UTF16}"
                )
            release_notes = raw_rn

        title = spec.get("Title") or "CrossPaste"
        if not isinstance(title, str) or not title.strip():
            raise ValueError(f"[{locale_key}] Title must be a non-empty string")

        copyright_info = spec.get("CopyrightAndTrademarkInfo")
        if copyright_info is not None and not isinstance(copyright_info, str):
            raise ValueError(f"[{locale_key}] CopyrightAndTrademarkInfo must be string or null")
        dev_studio = spec.get("DevStudio")
        if dev_studio is not None and not isinstance(dev_studio, str):
            raise ValueError(f"[{locale_key}] DevStudio must be string or null")

        raw_images = spec.get("Images")
        validated_images: list[ValidatedImage] | None
        if raw_images is None:
            validated_images = None
        else:
            if not isinstance(raw_images, list) or not (1 <= len(raw_images) <= MAX_IMAGES):
                raise ValueError(f"[{locale_key}] Images must contain 1..{MAX_IMAGES} items (or omit/null to preserve existing screenshots)")

            validated_images = []
            for img in raw_images:
                rel = _check_safe_rel_path(img["file"])
                caption = img.get("caption", "")
                if not isinstance(caption, str):
                    raise ValueError(f"[{locale_key}] caption must be a string")
                if len(caption) > MAX_CAPTION_LEN:
                    raise ValueError(f"[{locale_key}] caption length {len(caption)} > {MAX_CAPTION_LEN}")
                data = file_map[rel]
                if not (1 <= len(data) <= MAX_IMAGE_BYTES):
                    raise ValueError(f"[{locale_key}] image size {len(data)} out of range for {rel}")
                if not data.startswith(PNG_MAGIC):
                    raise ValueError(f"[{locale_key}] file is not a valid PNG: {rel}")

                base = posixpath.basename(rel)
                zip_name = f"msstore-v3-{lower_key}-{base}"
                if zip_name in seen_zip_names:
                    raise ValueError(f"Duplicate upload ZIP image name: {zip_name}")
                seen_zip_names.add(zip_name)
                validated_images.append(
                    ValidatedImage(zip_name=zip_name, caption=caption, source_path=rel, data=data)
                )

        result.append(
            ValidatedListing(
                locale_key=locale_key,
                title=title,
                description=desc,
                features=clean_features,
                keywords=clean_keywords,
                release_notes=release_notes,
                copyright_info=copyright_info,
                dev_studio=dev_studio,
                images=validated_images,
            )
        )

    return result


def _is_pascal_case(submission: dict[str, Any]) -> bool:
    for key in ("Listings", "ApplicationPackages", "FileUploadUrl", "Status"):
        if key in submission:
            return True
    return False


def _k(pascal: bool, camel_name: str) -> str:
    return camel_name[0].upper() + camel_name[1:] if pascal else camel_name


def get_field(obj: dict[str, Any], camel_name: str, default: Any = None) -> Any:
    if camel_name in obj:
        return obj[camel_name]
    pascal_name = camel_name[0].upper() + camel_name[1:]
    if pascal_name in obj:
        return obj[pascal_name]
    return default


def assert_no_pending_package_uploads(submission: dict[str, Any]) -> None:
    packages = get_field(submission, "applicationPackages")
    if not isinstance(packages, list):
        return
    for pkg in packages:
        if not isinstance(pkg, dict):
            continue
        status = str(get_field(pkg, "fileStatus", "") or "")
        if status.lower() == "pendingupload":
            name = get_field(pkg, "fileName", "<unknown>")
            raise RuntimeError(
                f"Refusing to overwrite submission fileUploadUrl because package '{name}' "
                f"has fileStatus='{status}'. Finish or delete the pending package submission first."
            )


def _check_pending_images(images: Any, label: str, uploaded_zip_names: set[str], missing: list[str]) -> None:
    if not isinstance(images, list):
        return
    for img_obj in images:
        if not isinstance(img_obj, dict):
            continue
        img_status = str(get_field(img_obj, "fileStatus", "") or "")
        if img_status.lower() != "pendingupload":
            continue
        file_name = str(get_field(img_obj, "fileName", "") or "")
        if not file_name or file_name not in uploaded_zip_names:
            missing.append(f"{label}:{file_name or '<unnamed>'}")


def assert_all_pending_upload_assets_covered(
    submission: dict[str, Any],
    uploaded_zip_names: set[str],
) -> None:
    """Fail closed if any retained PendingUpload asset reference would be omitted from the upload ZIP."""
    missing: list[str] = []
    listings = get_field(submission, "listings")
    if isinstance(listings, dict):
        for locale_key, entry in listings.items():
            if not isinstance(entry, dict):
                continue
            base = get_field(entry, "baseListing")
            if isinstance(base, dict):
                _check_pending_images(
                    get_field(base, "images"),
                    f"listings.{locale_key}.baseListing",
                    uploaded_zip_names,
                    missing,
                )
            overrides = get_field(entry, "platformOverrides")
            if isinstance(overrides, dict):
                for platform_name, override in overrides.items():
                    if isinstance(override, dict):
                        _check_pending_images(
                            get_field(override, "images"),
                            f"listings.{locale_key}.platformOverrides.{platform_name}",
                            uploaded_zip_names,
                            missing,
                        )

    trailers = get_field(submission, "trailers")
    if isinstance(trailers, list):
        for idx, trailer in enumerate(trailers):
            if not isinstance(trailer, dict):
                continue
            video_file_id = get_field(trailer, "videoFileId")
            video_file_name = get_field(trailer, "videoFileName")
            trailer_status = str(get_field(trailer, "fileStatus", "") or "").lower()
            has_video_id = isinstance(video_file_id, str) and bool(video_file_id.strip())
            has_video_name = isinstance(video_file_name, str) and bool(video_file_name.strip())
            video_is_pending = trailer_status != "pendingdelete" and (
                trailer_status == "pendingupload" or (has_video_name and not has_video_id)
            )
            if video_is_pending and (
                not has_video_name or video_file_name not in uploaded_zip_names
            ):
                missing.append(f"trailers[{idx}]:{video_file_name or '<unnamed>'}")
            trailer_assets = get_field(trailer, "trailerAssets")
            if isinstance(trailer_assets, dict):
                for lang_key, asset_obj in trailer_assets.items():
                    if not isinstance(asset_obj, dict):
                        continue
                    image_list = get_field(asset_obj, "imageList")
                    if not isinstance(image_list, list):
                        continue
                    for img_obj in image_list:
                        if not isinstance(img_obj, dict):
                            continue
                        img_id = get_field(img_obj, "id")
                        img_file = get_field(img_obj, "fileName")
                        img_status = str(get_field(img_obj, "fileStatus", "") or "").lower()
                        has_img_id = isinstance(img_id, str) and bool(img_id.strip())
                        has_img_file = isinstance(img_file, str) and bool(img_file.strip())
                        img_is_pending = img_status != "pendingdelete" and (
                            img_status == "pendingupload" or (has_img_file and not has_img_id)
                        )
                        if img_is_pending and (
                            not has_img_file or img_file not in uploaded_zip_names
                        ):
                            missing.append(
                                f"trailers[{idx}].trailerAssets.{lang_key}:{img_file or '<unnamed>'}"
                            )

    if missing:
        raise RuntimeError(
            "Refusing to overwrite submission fileUploadUrl because retained PendingUpload asset(s) "
            f"are not present in the new upload ZIP: {', '.join(missing)}"
        )


def patch_submission_listings(
    submission: dict[str, Any],
    listings: list[ValidatedListing],
    submission_config: ValidatedSubmissionConfig | None = None,
) -> tuple[dict[str, Any], PatchSummary]:
    """Return a deep-copied patched submission dict and summary (preserving key casing)."""
    assert_no_pending_package_uploads(submission)

    patched = json.loads(json.dumps(submission))
    pascal = _is_pascal_case(patched)
    listings_key = _k(pascal, "listings")
    existing_listings = patched.get(listings_key)
    if existing_listings is None:
        existing_listings = {}
        patched[listings_key] = existing_listings
    if not isinstance(existing_listings, dict):
        raise ValueError(f"Submission field '{listings_key}' must be a JSON object")

    key_lookup = {k.lower(): k for k in existing_listings}
    base_listing_k = _k(pascal, "baseListing")
    platform_overrides_k = _k(pascal, "platformOverrides")
    desc_k = _k(pascal, "description")
    features_k = _k(pascal, "features")
    keywords_k = _k(pascal, "keywords")
    release_notes_k = _k(pascal, "releaseNotes")
    title_k = _k(pascal, "title")
    copyright_k = _k(pascal, "copyrightAndTrademarkInfo")
    dev_studio_k = _k(pascal, "devStudio")
    images_k = _k(pascal, "images")
    file_name_k = _k(pascal, "fileName")
    file_status_k = _k(pascal, "fileStatus")
    image_type_k = _k(pascal, "imageType")

    updated_locales: list[str] = []
    added_locales: list[str] = []
    deleted_screenshots = 0
    uploaded_images: list[ValidatedImage] = []
    preserved_screenshot_locales: list[str] = []

    for item in listings:
        existing_key = key_lookup.get(item.locale_key.lower())
        if existing_key is not None:
            entry = existing_listings[existing_key]
            if not isinstance(entry, dict):
                raise ValueError(f"Existing listing '{existing_key}' must be a JSON object")
            base = entry.get(base_listing_k)
            if not isinstance(base, dict):
                base = {}
                entry[base_listing_k] = base
            # Preserve existing Title verbatim (e.g. null on "en", "CrossPaste" on "zh").
            if title_k not in base:
                base[title_k] = item.title
            updated_locales.append(existing_key)
        else:
            if item.images is None:
                raise ValueError(
                    f"Cannot add new locale '{item.locale_key}' without Images; "
                    "Microsoft Store requires at least 1 screenshot for new locales."
                )
            existing_key = item.locale_key
            base = {
                title_k: item.title,
                _k(pascal, "shortDescription"): None,
                _k(pascal, "shortTitle"): None,
                _k(pascal, "voiceTitle"): None,
                _k(pascal, "licenseTerms"): "",
                _k(pascal, "recommendedHardware"): [],
                _k(pascal, "minimumHardware"): [],
                release_notes_k: "",
                images_k: [],
            }
            existing_listings[existing_key] = {
                base_listing_k: base,
                platform_overrides_k: {},
            }
            added_locales.append(existing_key)

        base[desc_k] = item.description
        base[features_k] = list(item.features)
        base[keywords_k] = list(item.keywords)
        if item.release_notes is not None:
            base[release_notes_k] = item.release_notes
        if item.copyright_info is not None:
            base[copyright_k] = item.copyright_info
        if item.dev_studio is not None:
            base[dev_studio_k] = item.dev_studio

        if item.images is None:
            preserved_screenshot_locales.append(existing_key)
            continue

        existing_images = base.get(images_k)
        if existing_images is None:
            existing_images = []
        if not isinstance(existing_images, list):
            raise ValueError(f"Listing '{existing_key}' images field must be a list")

        next_images: list[dict[str, Any]] = []
        for img_obj in existing_images:
            if not isinstance(img_obj, dict):
                continue
            img_type = str(get_field(img_obj, "imageType", "") or "")
            img_status = str(get_field(img_obj, "fileStatus", "") or "")
            if img_type.lower() != "screenshot":
                next_images.append(img_obj)
                continue
            if img_status.lower() == "pendingupload":
                # Drop prior PendingUpload screenshots so rerunning on the same draft is idempotent.
                continue
            if img_status.lower() in ("uploaded", "none", ""):
                updated_obj = dict(img_obj)
                updated_obj[file_status_k] = "PendingDelete"
                next_images.append(updated_obj)
                deleted_screenshots += 1
            else:
                next_images.append(img_obj)

        for new_img in item.images:
            entry_obj: dict[str, Any] = {
                file_name_k: new_img.zip_name,
                file_status_k: "PendingUpload",
                image_type_k: "Screenshot",
            }
            if new_img.caption:
                entry_obj[desc_k] = new_img.caption
            next_images.append(entry_obj)
            uploaded_images.append(new_img)

        base[images_k] = next_images

    has_ext_applied: bool | None = None
    updated_notes = False
    if submission_config is not None:
        if submission_config.has_external_in_app_products is not None:
            patched[_k(pascal, "hasExternalInAppProducts")] = (
                submission_config.has_external_in_app_products
            )
            has_ext_applied = submission_config.has_external_in_app_products
        if submission_config.notes_for_certification is not None:
            patched[_k(pascal, "notesForCertification")] = submission_config.notes_for_certification
            updated_notes = True

    assert_all_pending_upload_assets_covered(patched, {img.zip_name for img in uploaded_images})

    return patched, PatchSummary(
        updated_locales=updated_locales,
        added_locales=added_locales,
        deleted_screenshots=deleted_screenshots,
        uploaded_images=uploaded_images,
        preserved_screenshot_locales=preserved_screenshot_locales,
        has_external_in_app_products=has_ext_applied,
        updated_notes_for_certification=updated_notes,
    )


def build_upload_zip(images: list[ValidatedImage], dest_path: Path) -> int:
    """Write a flat ZIP archive containing all validated PendingUpload PNGs."""
    with zipfile.ZipFile(dest_path, "w", compression=zipfile.ZIP_STORED) as zf:
        for img in images:
            zf.writestr(img.zip_name, img.data)
    return dest_path.stat().st_size


def _http_request(
    method: str,
    url: str,
    *,
    headers: dict[str, str] | None = None,
    data: bytes | io.BufferedReader | None = None,
    secrets_to_redact: list[str] | None = None,
    timeout: int = 120,
) -> tuple[int, str]:
    req = urllib.request.Request(url, data=data, method=method, headers=headers or {})
    redacted_list = secrets_to_redact or []
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            body = resp.read().decode("utf-8", errors="replace")
            return resp.status, body
    except urllib.error.HTTPError as exc:
        body = exc.read().decode("utf-8", errors="replace")
        safe_url = redact_secrets(redact_url(url), redacted_list)
        safe_body = redact_secrets(body, redacted_list)[:2000]
        raise RuntimeError(f"HTTP {exc.code} {method} {safe_url}: {safe_body}") from None
    except urllib.error.URLError as exc:
        safe_url = redact_secrets(redact_url(url), redacted_list)
        safe_reason = redact_secrets(str(exc.reason), redacted_list)
        raise RuntimeError(f"Network error {method} {safe_url}: {safe_reason}") from None


def acquire_access_token(tenant_id: str, client_id: str, client_secret: str) -> str:
    url = TOKEN_URL_TEMPLATE.format(tenant_id=urllib.parse.quote(tenant_id, safe=""))
    payload = urllib.parse.urlencode(
        {
            "grant_type": "client_credentials",
            "client_id": client_id,
            "client_secret": client_secret,
            "resource": "https://manage.devcenter.microsoft.com",
        }
    ).encode("utf-8")
    _, body = _http_request(
        "POST",
        url,
        headers={"Content-Type": "application/x-www-form-urlencoded"},
        data=payload,
        secrets_to_redact=[client_secret],
    )
    obj = json.loads(body)
    token = obj.get("access_token")
    if not isinstance(token, str) or not token:
        raise RuntimeError("OAuth2 token response did not include access_token")
    return token


def _resolve_secret(primary: str, fallback: str) -> str:
    return (os.environ.get(primary) or os.environ.get(fallback) or "").strip()


def run_live_update(
    *,
    product_id: str,
    listings: list[ValidatedListing],
    commit: bool,
    poll_interval_seconds: int,
    poll_timeout_seconds: int,
    tenant_id: str,
    client_id: str,
    client_secret: str,
    submission_config: ValidatedSubmissionConfig | None = None,
) -> dict[str, Any]:
    token = acquire_access_token(tenant_id, client_id, client_secret)
    secrets = [client_secret, token]
    auth_headers = {
        "Authorization": f"Bearer {token}",
        "Accept": "application/json",
    }
    app_url = f"{API_BASE}/{urllib.parse.quote(product_id, safe='')}"

    _, app_body = _http_request("GET", app_url, headers=auth_headers, secrets_to_redact=secrets)
    app_obj = json.loads(app_body)

    pending = get_field(app_obj, "pendingApplicationSubmission")
    created_new = False
    if isinstance(pending, dict) and get_field(pending, "id"):
        submission_id = str(get_field(pending, "id"))
        sub_url = f"{app_url}/submissions/{urllib.parse.quote(submission_id, safe='')}"
        _, sub_body = _http_request("GET", sub_url, headers=auth_headers, secrets_to_redact=secrets)
        submission = json.loads(sub_body)
        status = str(get_field(submission, "status", "") or "")
        if status.lower() != "pendingcommit":
            details = get_field(submission, "statusDetails")
            raise RuntimeError(
                f"Existing pending submission {submission_id} has status '{status}' "
                f"(expected 'PendingCommit'). Refusing to delete or modify an active submission. "
                f"statusDetails={json.dumps(details, ensure_ascii=False)}"
            )
        print(f"Reusing existing PendingCommit draft submission: {submission_id}")
    else:
        _, sub_body = _http_request(
            "POST",
            f"{app_url}/submissions",
            headers={**auth_headers, "Content-Type": "application/json"},
            data=b"",
            secrets_to_redact=secrets,
        )
        submission = json.loads(sub_body)
        submission_id = str(get_field(submission, "id", "") or "")
        if not submission_id:
            raise RuntimeError("POST /submissions did not return a submission ID")
        sub_url = f"{app_url}/submissions/{urllib.parse.quote(submission_id, safe='')}"
        created_new = True
        print(f"Created fresh PendingCommit draft submission: {submission_id}")

    patched, summary = patch_submission_listings(submission, listings, submission_config=submission_config)
    put_headers = {**auth_headers, "Content-Type": "application/json"}
    _, put_body = _http_request(
        "PUT",
        sub_url,
        headers=put_headers,
        data=json.dumps(patched, ensure_ascii=False).encode("utf-8"),
        secrets_to_redact=secrets,
    )
    put_resp = json.loads(put_body)

    zip_size = 0
    if summary.uploaded_images:
        upload_url = get_field(put_resp, "fileUploadUrl") or get_field(submission, "fileUploadUrl")
        if not isinstance(upload_url, str) or not upload_url.startswith("https://"):
            raise RuntimeError("Submission response did not include a valid HTTPS fileUploadUrl")
        encoded_upload_url = encode_sas_query_pluses(upload_url)

        with tempfile.TemporaryDirectory(prefix="msstore-upload-") as tmp:
            zip_path = Path(tmp) / "assets.zip"
            zip_size = build_upload_zip(summary.uploaded_images, zip_path)
            print(
                f"Uploading {len(summary.uploaded_images)} PNG screenshot(s) "
                f"({zip_size} bytes) to {redact_url(encoded_upload_url)} ..."
            )
            with zip_path.open("rb") as fh:
                _http_request(
                    "PUT",
                    encoded_upload_url,
                    headers={
                        "x-ms-blob-type": "BlockBlob",
                        "Content-Type": "application/zip",
                        "Content-Length": str(zip_size),
                    },
                    data=fh,
                    secrets_to_redact=[*secrets, upload_url, encoded_upload_url],
                    timeout=300,
                )
    else:
        print("No PendingUpload screenshots to upload; preserving existing Partner Center screenshots.")

    final_status = str(get_field(put_resp, "status", "PendingCommit") or "PendingCommit")
    if commit:
        print(f"Committing submission {submission_id} ...")
        _http_request(
            "POST",
            f"{sub_url}/commit",
            headers={**auth_headers, "Content-Type": "application/json"},
            data=b"",
            secrets_to_redact=secrets,
        )
        deadline = time.monotonic() + poll_timeout_seconds
        while True:
            _, st_body = _http_request(
                "GET",
                f"{sub_url}/status",
                headers=auth_headers,
                secrets_to_redact=secrets,
            )
            st_obj = json.loads(st_body)
            final_status = str(get_field(st_obj, "status", "") or "")
            details = get_field(st_obj, "statusDetails") or {}
            errors = get_field(details, "errors") if isinstance(details, dict) else []
            print(f"Submission {submission_id} status: {final_status}")
            status_lower = final_status.lower()
            if errors:
                raise RuntimeError(
                    f"Submission {submission_id} commit failed with status='{final_status}', "
                    f"errors={json.dumps(errors, ensure_ascii=False)}"
                )
            if status_lower in CONFIRMED_COMMIT_STATUSES:
                break
            if status_lower not in POLLING_COMMIT_STATUSES:
                raise RuntimeError(
                    f"Submission {submission_id} did not reach a confirmed committed state: "
                    f"status='{final_status}', statusDetails={json.dumps(details, ensure_ascii=False)}"
                )
            if time.monotonic() >= deadline:
                raise RuntimeError(
                    f"Timed out waiting for submission {submission_id} commit to finish "
                    f"(last status='{final_status}')"
                )
            time.sleep(poll_interval_seconds)

    print(
        f"SUCCESS: submission_id={submission_id} created_new={created_new} "
        f"status={final_status} committed={commit} "
        f"updated_locales={','.join(summary.updated_locales) or '<none>'} "
        f"added_locales={','.join(summary.added_locales) or '<none>'} "
        f"preserved_screenshot_locales={','.join(summary.preserved_screenshot_locales) or '<none>'} "
        f"deleted_screenshots={summary.deleted_screenshots} "
        f"uploaded_screenshots={len(summary.uploaded_images)} "
        f"has_external_in_app_products={summary.has_external_in_app_products} "
        f"updated_notes_for_certification={summary.updated_notes_for_certification} "
        f"zip_bytes={zip_size}"
    )
    return {
        "submission_id": submission_id,
        "created_new": created_new,
        "status": final_status,
        "committed": commit,
        "updated_locales": summary.updated_locales,
        "added_locales": summary.added_locales,
        "preserved_screenshot_locales": summary.preserved_screenshot_locales,
        "deleted_screenshots": summary.deleted_screenshots,
        "uploaded_screenshots": len(summary.uploaded_images),
        "has_external_in_app_products": summary.has_external_in_app_products,
        "updated_notes_for_certification": summary.updated_notes_for_certification,
        "zip_bytes": zip_size,
    }


def _synthetic_baseline() -> dict[str, Any]:
    listings: dict[str, Any] = {}
    for idx, loc in enumerate(DEFAULT_BASELINE_LOCALES, start=1):
        listings[loc] = {
            "baseListing": {
                "title": None if loc == "en" else "CrossPaste",
                "releaseNotes": "v3.0.0",
                "images": [
                    {
                        "fileName": f"crosspaste-marketing-{loc}-1.png",
                        "fileStatus": "Uploaded",
                        "id": str(idx),
                        "imageType": "Screenshot",
                    }
                ],
            },
            "platformOverrides": {},
        }
    return {
        "id": "dry-run-submission",
        "status": "PendingCommit",
        "hasExternalInAppProducts": False,
        "notesForCertification": "",
        "applicationPackages": [],
        "listings": listings,
    }


def parse_args(argv: list[str] | None = None) -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pack", required=True, type=Path, help="Pack directory or .zip archive")
    parser.add_argument(
        "--submission-config",
        type=Path,
        help="Optional submission.json path overriding root submission compliance fields",
    )
    parser.add_argument(
        "--product-id",
        default=os.environ.get("WINDOWS_STORE_ID", ""),
        help="Microsoft Store product ID (defaults to WINDOWS_STORE_ID)",
    )
    parser.add_argument("--commit", action="store_true", help="Commit submission after uploading assets")
    parser.add_argument("--dry-run", action="store_true", help="Validate pack and patch offline without API calls")
    parser.add_argument("--submission-json", type=Path, help="Optional local submission JSON for --dry-run")
    parser.add_argument("--poll-interval-seconds", type=int, default=30)
    parser.add_argument("--poll-timeout-seconds", type=int, default=900)
    return parser.parse_args(argv)


def main(argv: list[str] | None = None) -> int:
    args = parse_args(argv)
    if args.dry_run and args.commit:
        print("ERROR: --dry-run and --commit cannot be used together", file=sys.stderr)
        return 2

    listings = load_and_validate_pack(args.pack)
    submission_config = load_and_validate_submission_config(args.pack, explicit_path=args.submission_config)
    total_images = sum(len(item.images) for item in listings if item.images is not None)
    preserved_count = sum(1 for item in listings if item.images is None)
    print(
        f"Validated pack: {len(listings)} locale(s), {total_images} PNG screenshot(s) to upload, "
        f"{preserved_count} locale(s) preserving existing screenshots"
        + (
            f", submission_config(hasExternalInAppProducts={submission_config.has_external_in_app_products}, "
            f"notesForCertification={'set' if submission_config.notes_for_certification else 'unset'})"
            if submission_config is not None
            else ""
        )
        + "."
    )

    if args.dry_run:
        baseline = (
            json.loads(args.submission_json.read_text(encoding="utf-8"))
            if args.submission_json
            else _synthetic_baseline()
        )
        _, summary = patch_submission_listings(baseline, listings, submission_config=submission_config)
        zip_size = 0
        if summary.uploaded_images:
            with tempfile.TemporaryDirectory(prefix="msstore-dryrun-") as tmp:
                zip_size = build_upload_zip(summary.uploaded_images, Path(tmp) / "assets.zip")
        print(
            f"DRY RUN OK: updated_locales={','.join(summary.updated_locales) or '<none>'} "
            f"added_locales={','.join(summary.added_locales) or '<none>'} "
            f"preserved_screenshot_locales={','.join(summary.preserved_screenshot_locales) or '<none>'} "
            f"deleted_screenshots={summary.deleted_screenshots} "
            f"uploaded_screenshots={len(summary.uploaded_images)} "
            f"has_external_in_app_products={summary.has_external_in_app_products} "
            f"updated_notes_for_certification={summary.updated_notes_for_certification} "
            f"zip_bytes={zip_size}"
        )
        return 0

    product_id = args.product_id.strip()
    tenant_id = _resolve_secret("MSSTORE_TENANT_ID", "WINDOWS_TENANT_ID")
    client_id = _resolve_secret("MSSTORE_CLIENT_ID", "WINDOWS_CLIENT_ID")
    client_secret = _resolve_secret("MSSTORE_CLIENT_SECRET", "WINDOWS_CLIENT_SECRET")

    missing = []
    if not product_id:
        missing.append("WINDOWS_STORE_ID (or --product-id)")
    if not tenant_id:
        missing.append("MSSTORE_TENANT_ID (or WINDOWS_TENANT_ID)")
    if not client_id:
        missing.append("MSSTORE_CLIENT_ID (or WINDOWS_CLIENT_ID)")
    if not client_secret:
        missing.append("MSSTORE_CLIENT_SECRET (or WINDOWS_CLIENT_SECRET)")
    if missing:
        print(f"ERROR: missing required Microsoft Store credential(s): {', '.join(missing)}", file=sys.stderr)
        return 2

    run_live_update(
        product_id=product_id,
        listings=listings,
        commit=args.commit,
        poll_interval_seconds=args.poll_interval_seconds,
        poll_timeout_seconds=args.poll_timeout_seconds,
        tenant_id=tenant_id,
        client_id=client_id,
        client_secret=client_secret,
        submission_config=submission_config,
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
