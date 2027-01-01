/**
 * IEEE P1363 64-byte (`r || s`) <-> ASN.1 DER `SEQUENCE { INTEGER r, INTEGER s }`
 * signature conversion for ECDSA P-256 device authentication proofs.
 *
 * WebCrypto's `crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" })` emits
 * 64-byte IEEE P1363 `r || s`, whereas `crosspaste-cloud`'s `verifyDeviceProof`
 * (`src/services/device-proof.ts`) requires ASN.1 DER base64url.
 */

export const DEVICE_PROOF_PREFIX = "crosspaste-cloud-auth";
export const P256_COMPONENT_BYTES = 32;
export const P256_RAW_SIGNATURE_BYTES = P256_COMPONENT_BYTES * 2;

/** Builds the canonical UTF-8 proof message signed by `POST /v1/auth/device-token`. */
export function deviceProofMessage(
  deviceId: string,
  timestamp: number,
  nonce: string,
): string {
  return `${DEVICE_PROOF_PREFIX}${deviceId}${timestamp}${nonce}`;
}

/** Encodes a 32-byte unsigned big-endian integer as a canonical positive ASN.1 DER INTEGER TLV. */
function encodeDerPositiveInteger(component: Uint8Array): Uint8Array {
  let start = 0;
  while (start < component.length - 1 && component[start] === 0) {
    start++;
  }
  const needsSignPad = (component[start] & 0x80) !== 0;
  const valueLen = component.length - start + (needsSignPad ? 1 : 0);
  const out = new Uint8Array(2 + valueLen);
  out[0] = 0x02; // INTEGER tag
  out[1] = valueLen; // <= 33, always short-form DER length
  if (needsSignPad) {
    out[2] = 0x00;
    out.set(component.subarray(start), 3);
  } else {
    out.set(component.subarray(start), 2);
  }
  return out;
}

/**
 * Converts a 64-byte IEEE P1363 ECDSA P-256 signature (`r || s`) produced by WebCrypto
 * into a canonical ASN.1 DER `SEQUENCE { INTEGER r, INTEGER s }`.
 */
export function rawSignatureToDer(raw: Uint8Array): Uint8Array<ArrayBuffer> {
  if (raw.byteLength !== P256_RAW_SIGNATURE_BYTES) {
    throw new Error(
      `Expected ${P256_RAW_SIGNATURE_BYTES}-byte IEEE P1363 P-256 signature, got ${raw.byteLength}`,
    );
  }
  const rTlv = encodeDerPositiveInteger(raw.subarray(0, P256_COMPONENT_BYTES));
  const sTlv = encodeDerPositiveInteger(
    raw.subarray(P256_COMPONENT_BYTES, P256_RAW_SIGNATURE_BYTES),
  );
  const seqLen = rTlv.length + sTlv.length; // 6..70, always short-form DER length (< 128)
  const out = new Uint8Array(2 + seqLen);
  out[0] = 0x30; // SEQUENCE tag
  out[1] = seqLen;
  out.set(rTlv, 2);
  out.set(sTlv, 2 + rTlv.length);
  return out;
}

/**
 * Converts an ASN.1 DER `SEQUENCE { INTEGER r, INTEGER s }` ECDSA P-256 signature
 * into a 64-byte IEEE P1363 `r || s` buffer for WebCrypto `verify()`, matching
 * `crosspaste-cloud/src/services/device-proof.ts` `derSignatureToRaw` semantics
 * with strict bounds and non-negative integer validation.
 */
export function derSignatureToRaw(der: Uint8Array): Uint8Array<ArrayBuffer> {
  if (der.byteLength < 8 || der[0] !== 0x30) {
    throw new Error("not a DER sequence");
  }
  let offset = 2;
  let seqLen: number;
  if ((der[1] & 0x80) !== 0) {
    const numLenBytes = der[1] & 0x7f;
    if (numLenBytes === 0 || numLenBytes > 2 || offset + numLenBytes > der.byteLength) {
      throw new Error("invalid DER sequence length");
    }
    seqLen = 0;
    for (let i = 0; i < numLenBytes; i++) {
      seqLen = (seqLen << 8) | der[offset + i];
    }
    offset += numLenBytes;
  } else {
    seqLen = der[1];
  }
  if (offset + seqLen !== der.byteLength) {
    throw new Error("DER sequence length mismatch");
  }

  const out = new Uint8Array(P256_RAW_SIGNATURE_BYTES);
  for (let part = 0; part < 2; part++) {
    if (offset + 2 > der.byteLength || der[offset] !== 0x02) {
      throw new Error("expected DER integer");
    }
    const len = der[offset + 1];
    if (len === 0 || (len & 0x80) !== 0) {
      throw new Error("invalid DER integer length");
    }
    let start = offset + 2;
    const end = start + len;
    if (end > der.byteLength) {
      throw new Error("truncated DER integer");
    }
    if ((der[start] & 0x80) !== 0) {
      throw new Error("negative DER integer");
    }
    while (end - start > P256_COMPONENT_BYTES && der[start] === 0) {
      start++;
    }
    if (end - start > P256_COMPONENT_BYTES) {
      throw new Error("integer too long");
    }
    out.set(
      der.subarray(start, end),
      part * P256_COMPONENT_BYTES + (P256_COMPONENT_BYTES - (end - start)),
    );
    offset = end;
  }

  if (offset !== der.byteLength) {
    throw new Error("trailing bytes");
  }
  return out;
}
