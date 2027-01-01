import { formatHex128, hash128x64, StreamingMurmurHash3 } from "./murmur3";

/** Seed of the CrossPaste content hash (matches `crosspaste_core::codec::CROSSPASTE_SEED`). */
export const CROSSPASTE_SEED = 13_043_025;

const textEncoder = new TextEncoder();

function toUint8Array(bytes: Uint8Array | Int8Array): Uint8Array {
  if (bytes instanceof Uint8Array) return bytes;
  return new Uint8Array(bytes.buffer, bytes.byteOffset, bytes.byteLength);
}

/**
 * Content hash: MurmurHash3 x64 128-bit with `CROSSPASTE_SEED`, rendered as 32 lowercase
 * hex characters (each half little-endian). Empty input returns `""`.
 * Matches `crosspaste_core::codec::hash`.
 */
export function hashBytes(bytes: Uint8Array | Int8Array): string {
  const view = toUint8Array(bytes);
  if (view.byteLength === 0) return "";
  const [h1, h2] = hash128x64(view, CROSSPASTE_SEED);
  return formatHex128(h1, h2);
}

/**
 * Content hash of UTF-8 encoded text. Empty string returns `""`.
 * Matches `crosspaste_core::codec::hash_str`.
 */
export function hashText(text: string): string {
  if (text.length === 0) return "";
  return hashBytes(textEncoder.encode(text));
}

/**
 * Content hash of the UTF-8 concatenation of `parts`.
 * Matches `crosspaste_core::codec::hash_strings`.
 */
export function hashStrings(parts: readonly string[]): string {
  if (parts.length === 0) return "";
  if (parts.length === 1) return hashText(parts[0]);
  return hashText(parts.join(""));
}

/**
 * File content hash matching `crosspaste_core::codec::hash_file` / `hash_reader`.
 * Unlike `hashBytes`, an empty file hashes to its MurmurHash3 digest instead of `""`.
 */
export function hashFileBytes(bytes: Uint8Array | Int8Array): string {
  const streaming = new StreamingMurmurHash3(CROSSPASTE_SEED);
  streaming.update(toUint8Array(bytes));
  const [h1, h2] = streaming.finish();
  return formatHex128(h1, h2);
}

/** Standard Base64 encode raw bytes. */
export function base64Encode(bytes: Uint8Array): string {
  const CHUNK = 0x8000;
  let binary = "";
  for (let i = 0; i < bytes.byteLength; i += CHUNK) {
    binary += String.fromCharCode(...bytes.subarray(i, i + CHUNK));
  }
  return btoa(binary);
}

/** Standard Base64 decode string to raw bytes. */
export function base64Decode(encoded: string): Uint8Array {
  const binary = atob(encoded);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

/**
 * Pure TypeScript CrossPaste hashing & codec facade (detached from Kotlin/JS).
 * Safe to destructure or pass methods as unbound callbacks.
 */
export const CrossPasteHash = {
  hashText,
  hashBytes,
  hashStrings,
  hashFileBytes,
  base64Encode,
  base64Decode,
} as const;
