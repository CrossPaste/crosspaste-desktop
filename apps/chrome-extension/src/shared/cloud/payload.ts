/**
 * Versioned plaintext JSON manifest (`CloudItemPayloadV1`) carried inside `CloudEnvelope` v1
 * (`blobIdx = -1`) and optional large non-file payload body (`CloudLargePayloadBodyV1`, `blob 0`).
 *
 * Wire format matches `crates/crosspaste-crypto/src/cloud_envelope/payload.rs` and
 * `crates/crosspaste-crypto/tests/fixtures/cloud-envelope-vectors.json` byte for byte
 * (preserving field order and omitting `undefined`/`null` optional fields such as `extraInfo`).
 */

import type { PasteCollection } from "@/shared/models/paste-data";
import { PasteType, type PasteItem } from "@/shared/models/paste-item";
import { decodeStrictBase64 } from "./encoding";
import {
  CloudEnvelopeError,
  DEFAULT_CHUNK_SIZE_BYTES,
  MAX_PASTE_UUID_LENGTH,
  MAX_THUMBNAIL_BYTES,
  PAYLOAD_SCHEMA_VERSION,
  isValidSha256Hex,
  validateChunkSize,
} from "./envelope-types";
import {
  CLOUD_TARGET_SCOPE_ALL,
  EXTENSION_CLOUD_PLATFORM,
  matchesTargetScope,
  parseTargetScope,
  toWireTargetScope,
  type CloudTargetScope,
} from "./target-scope";

export type CloudBlobKind = "payload" | "file" | "image" | "archive";

const VALID_BLOB_KINDS = new Set<string>(["payload", "file", "image", "archive"]);

export interface CloudBlobDescriptor {
  idx: number;
  fileName: string;
  relativePath?: string;
  size: number;
  sha256: string;
  mimeType?: string;
  kind: CloudBlobKind;
  chunkSize: number;
}

export interface CloudItemPayloadV1 {
  schemaVersion: number;
  pasteUuid: string;
  pasteType: number;
  source?: string;
  size: number;
  hash: string;
  originCreateTime: number;
  targetScope?: CloudTargetScope;
  appearItem?: PasteItem;
  collection: PasteCollection;
  thumbnailBase64?: string;
  blobs: CloudBlobDescriptor[];
  contentRevision?: number;
}

export interface CloudLargePayloadBodyV1 {
  schemaVersion: number;
  appearItem: PasteItem;
  collection: PasteCollection;
}

export function validateCloudBlobDescriptor(blob: CloudBlobDescriptor): void {
  if (!Number.isInteger(blob.idx) || blob.idx < 0 || blob.idx > 0x7fffffff) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      `blob idx must be a non-negative 32-bit integer, got ${blob.idx}`,
    );
  }
  if (typeof blob.fileName !== "string" || blob.fileName.trim().length === 0) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      `blob fileName must not be blank (idx=${blob.idx})`,
    );
  }
  if (!Number.isSafeInteger(blob.size) || blob.size < 0) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      `blob size must be a non-negative integer, got ${blob.size} (idx=${blob.idx})`,
    );
  }
  if (typeof blob.sha256 !== "string" || !isValidSha256Hex(blob.sha256)) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      `blob sha256 must be 64 hex characters (idx=${blob.idx})`,
    );
  }
  if (!VALID_BLOB_KINDS.has(blob.kind)) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      `invalid blob kind: ${String(blob.kind)} (idx=${blob.idx})`,
    );
  }
  validateChunkSize(blob.chunkSize);
}

export function validateCloudItemPayloadV1(payload: CloudItemPayloadV1): void {
  if (payload.schemaVersion !== PAYLOAD_SCHEMA_VERSION) {
    throw new CloudEnvelopeError(
      "UnsupportedVersion",
      `unsupported CloudItemPayloadV1 schemaVersion=${payload.schemaVersion} (expected ${PAYLOAD_SCHEMA_VERSION})`,
    );
  }
  if (
    typeof payload.pasteUuid !== "string" ||
    payload.pasteUuid.trim().length === 0 ||
    payload.pasteUuid.length > MAX_PASTE_UUID_LENGTH
  ) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      `invalid pasteUuid length=${typeof payload.pasteUuid === "string" ? payload.pasteUuid.length : -1}`,
    );
  }
  if (!Number.isInteger(payload.pasteType)) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      `pasteType must be an integer, got ${payload.pasteType}`,
    );
  }
  if (!Number.isSafeInteger(payload.size) || payload.size < 0) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      `payload size must be non-negative, got ${payload.size}`,
    );
  }
  if (typeof payload.hash !== "string") {
    throw new CloudEnvelopeError("InvalidPayload", "payload hash must be a string");
  }
  if (
    !Number.isSafeInteger(payload.originCreateTime) ||
    payload.originCreateTime < 0
  ) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      `payload originCreateTime must be non-negative, got ${payload.originCreateTime}`,
    );
  }
  if (
    payload.contentRevision !== undefined &&
    (!Number.isSafeInteger(payload.contentRevision) || payload.contentRevision < 0)
  ) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      `payload contentRevision must be a non-negative integer, got ${payload.contentRevision}`,
    );
  }
  if (payload.thumbnailBase64 !== undefined) {
    const decoded = decodeStrictBase64(payload.thumbnailBase64);
    if (!decoded) {
      throw new CloudEnvelopeError(
        "InvalidPayload",
        "thumbnailBase64 is not valid Base64",
      );
    }
    if (decoded.byteLength > MAX_THUMBNAIL_BYTES) {
      throw new CloudEnvelopeError(
        "InvalidPayload",
        `thumbnailBase64 decoded size ${decoded.byteLength} exceeds max ${MAX_THUMBNAIL_BYTES} bytes`,
      );
    }
  }

  const seenIndices = new Set<number>();
  for (const blob of payload.blobs) {
    validateCloudBlobDescriptor(blob);
    if (seenIndices.has(blob.idx)) {
      throw new CloudEnvelopeError(
        "InvalidPayload",
        `duplicate blob idx=${blob.idx} in CloudItemPayloadV1`,
      );
    }
    seenIndices.add(blob.idx);
  }
}

export function getEffectiveTargetScope(
  payload: CloudItemPayloadV1,
): CloudTargetScope {
  return payload.targetScope ?? CLOUD_TARGET_SCOPE_ALL;
}

export function matchesPayloadTarget(
  payload: CloudItemPayloadV1,
  appInstanceId: string,
  platformName: string = EXTENSION_CLOUD_PLATFORM,
): boolean {
  return matchesTargetScope(
    getEffectiveTargetScope(payload),
    appInstanceId,
    platformName,
  );
}

/**
 * Returns the effective content revision carried by this manifest, preferring
 * top-level `contentRevision` and falling back to `appearItem.extraInfo.contentRevision`.
 */
export function getEffectiveContentRevision(payload: CloudItemPayloadV1): number {
  const top = payload.contentRevision ?? 0;
  let appear = 0;
  const extra = payload.appearItem?.extraInfo;
  if (extra && typeof extra === "object" && !Array.isArray(extra)) {
    const raw = (extra as Record<string, unknown>).contentRevision;
    if (typeof raw === "number" && Number.isSafeInteger(raw) && raw >= 0) {
      appear = raw;
    } else if (typeof raw === "string" && /^\d+$/.test(raw)) {
      const parsed = Number(raw);
      if (Number.isSafeInteger(parsed) && parsed >= 0) {
        appear = parsed;
      }
    }
  }
  return Math.max(top, appear);
}

// ─── Canonical Wire Serializers ─────────────────────────────────────────

function toWireFileInfoTree(node: unknown): Record<string, unknown> {
  if (!node || typeof node !== "object" || Array.isArray(node)) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      "fileInfoTreeMap node must be an object",
    );
  }
  const obj = node as Record<string, unknown>;
  if (obj.type === "file") {
    return {
      type: "file",
      size: obj.size,
      hash: obj.hash,
    };
  }
  if (obj.type === "dir") {
    return {
      type: "dir",
      tree: toWireFileInfoTreeMap(obj.tree as Record<string, unknown>),
      size: obj.size,
      hash: obj.hash,
    };
  }
  throw new CloudEnvelopeError(
    "InvalidPayload",
    `unsupported FileInfoTree type: ${String(obj.type)}`,
  );
}

function toWireFileInfoTreeMap(
  map: Record<string, unknown>,
): Record<string, unknown> {
  if (!map || typeof map !== "object" || Array.isArray(map)) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      "fileInfoTreeMap must be an object",
    );
  }
  const out: Record<string, unknown> = {};
  for (const [name, entry] of Object.entries(map)) {
    out[name] = toWireFileInfoTree(entry);
  }
  return out;
}

/**
 * Serializes a `PasteItem` in canonical CrossPaste wire field order, omitting
 * `undefined`/`null` `extraInfo` and stripping local-only fields (`basePath`, `dataUrl`).
 */
export function toWirePasteItem(item: PasteItem): Record<string, unknown> {
  const hasExtra = item.extraInfo !== undefined && item.extraInfo !== null;
  switch (item.type) {
    case PasteType.TEXT: {
      const out: Record<string, unknown> = {
        type: item.type,
        identifiers: [...item.identifiers],
        hash: item.hash,
        size: item.size,
        text: item.text,
      };
      if (hasExtra) out.extraInfo = item.extraInfo;
      return out;
    }
    case PasteType.URL: {
      const out: Record<string, unknown> = {
        type: item.type,
        identifiers: [...item.identifiers],
        hash: item.hash,
        size: item.size,
        url: item.url,
      };
      if (hasExtra) out.extraInfo = item.extraInfo;
      return out;
    }
    case PasteType.COLOR: {
      const out: Record<string, unknown> = {
        type: item.type,
        identifiers: [...item.identifiers],
        hash: item.hash,
        size: item.size,
        color: item.color,
      };
      if (hasExtra) out.extraInfo = item.extraInfo;
      return out;
    }
    case PasteType.HTML: {
      // Wire order matches Kotlin/Rust: `html` precedes `size`, and `extraInfo` is a JSON string.
      const out: Record<string, unknown> = {
        type: item.type,
        identifiers: [...item.identifiers],
        hash: item.hash,
        html: item.html,
        size: item.size,
      };
      if (hasExtra) {
        out.extraInfo =
          typeof item.extraInfo === "string"
            ? item.extraInfo
            : JSON.stringify(item.extraInfo);
      }
      return out;
    }
    case PasteType.RTF: {
      // Wire order matches Kotlin/Rust: `rtf` precedes `size`, and `extraInfo` is a JSON string.
      const out: Record<string, unknown> = {
        type: item.type,
        identifiers: [...item.identifiers],
        hash: item.hash,
        rtf: item.rtf,
        size: item.size,
      };
      if (hasExtra) {
        out.extraInfo =
          typeof item.extraInfo === "string"
            ? item.extraInfo
            : JSON.stringify(item.extraInfo);
      }
      return out;
    }
    case PasteType.FILE:
    case PasteType.IMAGE: {
      // Wire order matches Kotlin/Rust: `fileInfoTreeMap` precedes `relativePathList`;
      // local-only `basePath` and `dataUrl` are omitted.
      const out: Record<string, unknown> = {
        type: item.type,
        identifiers: [...item.identifiers],
        count: item.count,
        hash: item.hash,
        size: item.size,
        fileInfoTreeMap: toWireFileInfoTreeMap(item.fileInfoTreeMap),
        relativePathList: [...item.relativePathList],
      };
      if (hasExtra) out.extraInfo = item.extraInfo;
      return out;
    }
  }
}

function toWireBlobDescriptor(
  blob: CloudBlobDescriptor,
): Record<string, unknown> {
  const out: Record<string, unknown> = {
    idx: blob.idx,
    fileName: blob.fileName,
  };
  if (blob.relativePath !== undefined) {
    out.relativePath = blob.relativePath;
  }
  out.size = blob.size;
  out.sha256 = blob.sha256;
  if (blob.mimeType !== undefined) {
    out.mimeType = blob.mimeType;
  }
  out.kind = blob.kind;
  out.chunkSize = blob.chunkSize;
  return out;
}

/** Validates and encodes a `CloudItemPayloadV1` to canonical wire JSON. */
export function encodeCloudItemPayloadV1(payload: CloudItemPayloadV1): string {
  validateCloudItemPayloadV1(payload);
  const out: Record<string, unknown> = {
    schemaVersion: payload.schemaVersion,
    pasteUuid: payload.pasteUuid,
    pasteType: payload.pasteType,
  };
  if (payload.source !== undefined) {
    out.source = payload.source;
  }
  out.size = payload.size;
  out.hash = payload.hash;
  out.originCreateTime = payload.originCreateTime;
  if (payload.targetScope !== undefined) {
    out.targetScope = toWireTargetScope(payload.targetScope);
  }
  if (payload.appearItem !== undefined) {
    out.appearItem = toWirePasteItem(payload.appearItem);
  }
  out.collection = {
    pasteItems: (payload.collection?.pasteItems ?? []).map(toWirePasteItem),
  };
  if (payload.thumbnailBase64 !== undefined) {
    out.thumbnailBase64 = payload.thumbnailBase64;
  }
  out.blobs = payload.blobs.map(toWireBlobDescriptor);
  if (payload.contentRevision !== undefined) {
    out.contentRevision = payload.contentRevision;
  }
  return JSON.stringify(out);
}

/** Validates and encodes a `CloudLargePayloadBodyV1` to canonical wire JSON. */
export function encodeCloudLargePayloadBodyV1(
  body: CloudLargePayloadBodyV1,
): string {
  if (body.schemaVersion !== PAYLOAD_SCHEMA_VERSION) {
    throw new CloudEnvelopeError(
      "UnsupportedVersion",
      `unsupported CloudLargePayloadBodyV1 schemaVersion=${body.schemaVersion}`,
    );
  }
  return JSON.stringify({
    schemaVersion: body.schemaVersion,
    appearItem: toWirePasteItem(body.appearItem),
    collection: {
      pasteItems: (body.collection?.pasteItems ?? []).map(toWirePasteItem),
    },
  });
}

// ─── Wire Deserializers ─────────────────────────────────────────────────

function expectObject(value: unknown, label: string): Record<string, unknown> {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    throw new CloudEnvelopeError("InvalidPayload", `${label} must be an object`);
  }
  return value as Record<string, unknown>;
}

function expectString(value: unknown, label: string): string {
  if (typeof value !== "string") {
    throw new CloudEnvelopeError("InvalidPayload", `${label} must be a string`);
  }
  return value;
}

function expectStringArray(value: unknown, label: string): string[] {
  if (!Array.isArray(value) || value.some((v) => typeof v !== "string")) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      `${label} must be a string array`,
    );
  }
  return [...(value as string[])];
}

function expectSafeInt(value: unknown, label: string): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value)) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      `${label} must be an integer`,
    );
  }
  return value;
}

function parseExtraInfo(
  raw: unknown,
  allowJsonString: boolean,
): Record<string, unknown> | undefined {
  if (raw === undefined || raw === null) return undefined;
  if (typeof raw === "object" && !Array.isArray(raw)) {
    return raw as Record<string, unknown>;
  }
  if (allowJsonString && typeof raw === "string") {
    try {
      const parsed: unknown = JSON.parse(raw);
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        return parsed as Record<string, unknown>;
      }
    } catch {
      return undefined;
    }
  }
  return undefined;
}

function parseFileInfoTree(raw: unknown): Record<string, unknown> {
  const obj = expectObject(raw, "FileInfoTree");
  if (obj.type === "file") {
    return {
      type: "file",
      size: expectSafeInt(obj.size, "FileInfoTree.size"),
      hash: expectString(obj.hash, "FileInfoTree.hash"),
    };
  }
  if (obj.type === "dir") {
    return {
      type: "dir",
      tree: parseFileInfoTreeMap(obj.tree),
      size: expectSafeInt(obj.size, "FileInfoTree.size"),
      hash: expectString(obj.hash, "FileInfoTree.hash"),
    };
  }
  throw new CloudEnvelopeError(
    "InvalidPayload",
    `unsupported FileInfoTree type: ${String(obj.type)}`,
  );
}

function parseFileInfoTreeMap(raw: unknown): Record<string, unknown> {
  const obj = expectObject(raw, "fileInfoTreeMap");
  const out: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(obj)) {
    out[k] = parseFileInfoTree(v);
  }
  return out;
}

export function parseWirePasteItem(raw: unknown): PasteItem {
  const obj = expectObject(raw, "PasteItem");
  const type = expectString(obj.type, "PasteItem.type");
  switch (type) {
    case PasteType.TEXT: {
      const item: PasteItem = {
        type: PasteType.TEXT,
        identifiers: expectStringArray(obj.identifiers, "text.identifiers"),
        hash: expectString(obj.hash, "text.hash"),
        size: expectSafeInt(obj.size, "text.size"),
        text: expectString(obj.text, "text.text"),
      };
      const extra = parseExtraInfo(obj.extraInfo, false);
      if (extra !== undefined) item.extraInfo = extra;
      return item;
    }
    case PasteType.URL: {
      const item: PasteItem = {
        type: PasteType.URL,
        identifiers: expectStringArray(obj.identifiers, "url.identifiers"),
        hash: expectString(obj.hash, "url.hash"),
        size: expectSafeInt(obj.size, "url.size"),
        url: expectString(obj.url, "url.url"),
      };
      const extra = parseExtraInfo(obj.extraInfo, false);
      if (extra !== undefined) item.extraInfo = extra;
      return item;
    }
    case PasteType.COLOR: {
      const item: PasteItem = {
        type: PasteType.COLOR,
        identifiers: expectStringArray(obj.identifiers, "color.identifiers"),
        hash: expectString(obj.hash, "color.hash"),
        size: expectSafeInt(obj.size, "color.size"),
        color: expectSafeInt(obj.color, "color.color"),
      };
      const extra = parseExtraInfo(obj.extraInfo, false);
      if (extra !== undefined) item.extraInfo = extra;
      return item;
    }
    case PasteType.HTML: {
      const item: PasteItem = {
        type: PasteType.HTML,
        identifiers:
          obj.identifiers !== undefined
            ? expectStringArray(obj.identifiers, "html.identifiers")
            : [],
        hash: obj.hash !== undefined ? expectString(obj.hash, "html.hash") : "",
        html: obj.html !== undefined ? expectString(obj.html, "html.html") : "",
        size: obj.size !== undefined ? expectSafeInt(obj.size, "html.size") : 0,
      };
      const extra = parseExtraInfo(obj.extraInfo, true);
      if (extra !== undefined) item.extraInfo = extra;
      return item;
    }
    case PasteType.RTF: {
      const item: PasteItem = {
        type: PasteType.RTF,
        identifiers:
          obj.identifiers !== undefined
            ? expectStringArray(obj.identifiers, "rtf.identifiers")
            : [],
        hash: obj.hash !== undefined ? expectString(obj.hash, "rtf.hash") : "",
        rtf: obj.rtf !== undefined ? expectString(obj.rtf, "rtf.rtf") : "",
        size: obj.size !== undefined ? expectSafeInt(obj.size, "rtf.size") : 0,
      };
      const extra = parseExtraInfo(obj.extraInfo, true);
      if (extra !== undefined) item.extraInfo = extra;
      return item;
    }
    case PasteType.FILE:
    case PasteType.IMAGE: {
      const item: PasteItem = {
        type,
        identifiers: expectStringArray(obj.identifiers, `${type}.identifiers`),
        count: expectSafeInt(obj.count, `${type}.count`),
        hash: expectString(obj.hash, `${type}.hash`),
        size: expectSafeInt(obj.size, `${type}.size`),
        fileInfoTreeMap: parseFileInfoTreeMap(obj.fileInfoTreeMap),
        relativePathList: expectStringArray(
          obj.relativePathList,
          `${type}.relativePathList`,
        ),
      };
      const extra = parseExtraInfo(obj.extraInfo, false);
      if (extra !== undefined) item.extraInfo = extra;
      return item;
    }
    default:
      throw new CloudEnvelopeError(
        "InvalidPayload",
        `unsupported PasteItem type: ${type}`,
      );
  }
}

function parseBlobDescriptor(raw: unknown): CloudBlobDescriptor {
  const obj = expectObject(raw, "CloudBlobDescriptor");
  const kind = expectString(obj.kind, "blob.kind");
  if (!VALID_BLOB_KINDS.has(kind)) {
    throw new CloudEnvelopeError("InvalidPayload", `invalid blob kind: ${kind}`);
  }
  const descriptor: CloudBlobDescriptor = {
    idx: expectSafeInt(obj.idx, "blob.idx"),
    fileName: expectString(obj.fileName, "blob.fileName"),
    size: expectSafeInt(obj.size, "blob.size"),
    sha256: expectString(obj.sha256, "blob.sha256"),
    kind: kind as CloudBlobKind,
    chunkSize:
      obj.chunkSize !== undefined && obj.chunkSize !== null
        ? expectSafeInt(obj.chunkSize, "blob.chunkSize")
        : DEFAULT_CHUNK_SIZE_BYTES,
  };
  if (obj.relativePath !== undefined && obj.relativePath !== null) {
    descriptor.relativePath = expectString(obj.relativePath, "blob.relativePath");
  }
  if (obj.mimeType !== undefined && obj.mimeType !== null) {
    descriptor.mimeType = expectString(obj.mimeType, "blob.mimeType");
  }
  validateCloudBlobDescriptor(descriptor);
  return descriptor;
}

function parseCollection(raw: unknown): PasteCollection {
  if (raw === undefined || raw === null) {
    return { pasteItems: [] };
  }
  const obj = expectObject(raw, "collection");
  if (obj.pasteItems === undefined || obj.pasteItems === null) {
    return { pasteItems: [] };
  }
  if (!Array.isArray(obj.pasteItems)) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      "collection.pasteItems must be an array",
    );
  }
  return {
    pasteItems: obj.pasteItems.map(parseWirePasteItem),
  };
}

/** Parses and validates a `CloudItemPayloadV1` JSON string. */
export function decodeCloudItemPayloadV1(raw: string): CloudItemPayloadV1 {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch (cause) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      "failed to parse CloudItemPayloadV1 JSON",
      { cause },
    );
  }
  const obj = expectObject(parsed, "CloudItemPayloadV1");
  const schemaVersion =
    obj.schemaVersion !== undefined && obj.schemaVersion !== null
      ? expectSafeInt(obj.schemaVersion, "schemaVersion")
      : PAYLOAD_SCHEMA_VERSION;
  if (schemaVersion !== PAYLOAD_SCHEMA_VERSION) {
    throw new CloudEnvelopeError(
      "UnsupportedVersion",
      `unsupported CloudItemPayloadV1 schemaVersion=${schemaVersion} (expected ${PAYLOAD_SCHEMA_VERSION})`,
    );
  }

  let targetScope: CloudTargetScope | undefined;
  if (obj.targetScope !== undefined && obj.targetScope !== null) {
    try {
      targetScope = parseTargetScope(obj.targetScope);
    } catch (cause) {
      throw new CloudEnvelopeError(
        "InvalidPayload",
        cause instanceof Error ? cause.message : "invalid targetScope",
        { cause },
      );
    }
  }

  let blobs: CloudBlobDescriptor[] = [];
  if (obj.blobs !== undefined && obj.blobs !== null) {
    if (!Array.isArray(obj.blobs)) {
      throw new CloudEnvelopeError("InvalidPayload", "blobs must be an array");
    }
    blobs = obj.blobs.map(parseBlobDescriptor);
  }

  const payload: CloudItemPayloadV1 = {
    schemaVersion,
    pasteUuid: expectString(obj.pasteUuid, "pasteUuid"),
    pasteType: expectSafeInt(obj.pasteType, "pasteType"),
    size: expectSafeInt(obj.size, "size"),
    hash: expectString(obj.hash, "hash"),
    originCreateTime: expectSafeInt(obj.originCreateTime, "originCreateTime"),
    collection: parseCollection(obj.collection),
    blobs,
  };
  if (obj.source !== undefined && obj.source !== null) {
    payload.source = expectString(obj.source, "source");
  }
  if (targetScope !== undefined) {
    payload.targetScope = targetScope;
  }
  if (obj.appearItem !== undefined && obj.appearItem !== null) {
    payload.appearItem = parseWirePasteItem(obj.appearItem);
  }
  if (obj.thumbnailBase64 !== undefined && obj.thumbnailBase64 !== null) {
    payload.thumbnailBase64 = expectString(obj.thumbnailBase64, "thumbnailBase64");
  }
  if (obj.contentRevision !== undefined && obj.contentRevision !== null) {
    payload.contentRevision = expectSafeInt(obj.contentRevision, "contentRevision");
  }

  validateCloudItemPayloadV1(payload);
  return payload;
}

/** Parses and validates a `CloudLargePayloadBodyV1` JSON string. */
export function decodeCloudLargePayloadBodyV1(
  raw: string,
): CloudLargePayloadBodyV1 {
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch (cause) {
    throw new CloudEnvelopeError(
      "InvalidPayload",
      "failed to parse CloudLargePayloadBodyV1 JSON",
      { cause },
    );
  }
  const obj = expectObject(parsed, "CloudLargePayloadBodyV1");
  const schemaVersion =
    obj.schemaVersion !== undefined && obj.schemaVersion !== null
      ? expectSafeInt(obj.schemaVersion, "schemaVersion")
      : PAYLOAD_SCHEMA_VERSION;
  if (schemaVersion !== PAYLOAD_SCHEMA_VERSION) {
    throw new CloudEnvelopeError(
      "UnsupportedVersion",
      `unsupported CloudLargePayloadBodyV1 schemaVersion=${schemaVersion}`,
    );
  }
  return {
    schemaVersion,
    appearItem: parseWirePasteItem(obj.appearItem),
    collection: parseCollection(obj.collection),
  };
}
