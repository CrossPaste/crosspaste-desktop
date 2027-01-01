import { readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { PasteType, PasteTypeInt, type PasteItem } from "@/shared/models/paste-item";
import {
  AAD_DOMAIN,
  ALGORITHM,
  CLOUD_TARGET_SCOPE_ALL,
  CloudEnvelopeError,
  DEFAULT_CHUNK_SIZE_BYTES,
  INLINE_BLOB_IDX,
  KEY_SIZE_BYTES,
  MAX_CHUNK_SIZE_BYTES,
  MAX_INLINE_CIPHER_BYTES,
  MAX_THUMBNAIL_BYTES,
  NONCE_SIZE_BYTES,
  PAYLOAD_SCHEMA_VERSION,
  StreamingSha256,
  TAG_SIZE_BYTES,
  V1_OVERHEAD_BYTES,
  V2_HEADER_SIZE_BYTES,
  V2_NONCE_PREFIX_SIZE_BYTES,
  VERSION_V1,
  VERSION_V2,
  base64Decode,
  base64Encode,
  buildBaseAad,
  buildV2ChunkAad,
  buildV2ChunkNonce,
  computeEncryptedBlobSize,
  decodeCloudItemPayloadV1,
  decodeCloudLargePayloadBodyV1,
  decodeV2Header,
  decryptBlobV2,
  decryptBlobV2FromCheckpointStream,
  decryptBlobV2Stream,
  decryptPayloadV1,
  decryptV1,
  encodeCloudItemPayloadV1,
  encodeCloudLargePayloadBodyV1,
  encodeV2Header,
  encryptBlobV2,
  encryptBlobV2Stream,
  encryptPayloadV1,
  encryptV1,
  encryptV1WithNonce,
  getEffectiveTargetScope,
  hexDecode,
  hexEncode,
  matchesPayloadTarget,
  sha256Hex,
  validateCloudItemPayloadV1,
  verifyPlaintextSha256,
  type CloudBlobDownloadCheckpoint,
  type CloudEnvelopeErrorReason,
  type CloudItemPayloadV1,
  type CloudLargePayloadBodyV1,
} from "../index";

const CURRENT_DIR = path.dirname(fileURLToPath(import.meta.url));
const VECTORS_PATH = path.resolve(
  CURRENT_DIR,
  "../../../../../../crates/crosspaste-crypto/tests/fixtures/cloud-envelope-vectors.json",
);

interface VectorRoot {
  schemaVersion: number;
  constants: {
    aadDomain: string;
    algorithm: string;
    keySizeBytes: number;
    nonceSizeBytes: number;
    tagSizeBytes: number;
    v1Version: number;
    v1OverheadBytes: number;
    inlineBlobIdx: number;
    maxInlineCipherBytes: number;
    maxThumbnailBytes: number;
    v2Version: number;
    v2HeaderSizeBytes: number;
    v2NoncePrefixSizeBytes: number;
    v2DefaultChunkSizeBytes: number;
    v2MaxChunkSizeBytes: number;
    payloadSchemaVersion: number;
  };
  aadVectors: Array<{
    label: string;
    accountId: string;
    itemId: string;
    blobIdx: number;
    expectedAadHex: string;
  }>;
  v1Vectors: Array<{
    label: string;
    keyHex: string;
    keyBase64: string;
    accountId: string;
    itemId: string;
    blobIdx: number;
    nonceHex: string;
    plaintextHex: string;
    aadHex: string;
    ciphertextWithTagHex: string;
    envelopeHex: string;
    envelopeBase64: string;
    plaintextUtf8?: string;
  }>;
  v2Vectors: Array<{
    label: string;
    keyHex: string;
    keyBase64: string;
    accountId: string;
    itemId: string;
    blobIdx: number;
    chunkSize: number;
    noncePrefixHex: string;
    plaintextLength: number;
    plaintextHex: string;
    plaintextSha256Hex: string;
    headerHex: string;
    baseAadHex: string;
    chunks: Array<{
      chunkIndex: number;
      isFinal: boolean;
      plaintextLength: number;
      nonceHex: string;
      aadHex: string;
      ciphertextWithTagHex: string;
    }>;
    envelopeHex: string;
    envelopeBase64: string;
  }>;
  payloadWireExamples: {
    omittedTargetScopeDefaultsToAll: Record<string, unknown>;
    archiveBlobManifest: Record<string, unknown>;
  };
}

const vectors: VectorRoot = JSON.parse(readFileSync(VECTORS_PATH, "utf8"));

async function expectEnvelopeError(
  fn: () => unknown | Promise<unknown>,
  expectedReason: CloudEnvelopeErrorReason,
): Promise<void> {
  try {
    await fn();
    expect.unreachable(`Expected CloudEnvelopeError(${expectedReason})`);
  } catch (err) {
    expect(err).toBeInstanceOf(CloudEnvelopeError);
    expect((err as CloudEnvelopeError).reason).toBe(expectedReason);
  }
}

async function* yieldFragmented(
  bytes: Uint8Array,
  fragmentSize: number,
): AsyncGenerator<Uint8Array> {
  for (let i = 0; i < bytes.byteLength; i += fragmentSize) {
    yield bytes.subarray(i, Math.min(i + fragmentSize, bytes.byteLength));
  }
}

describe("CloudEnvelope v1/v2 & CloudItemPayloadV1 golden vectors", () => {
  it("matches every protocol constant in cloud-envelope-vectors.json", () => {
    const c = vectors.constants;
    expect(vectors.schemaVersion).toBe(1);
    expect(AAD_DOMAIN).toBe(c.aadDomain);
    expect(ALGORITHM).toBe(c.algorithm);
    expect(KEY_SIZE_BYTES).toBe(c.keySizeBytes);
    expect(NONCE_SIZE_BYTES).toBe(c.nonceSizeBytes);
    expect(TAG_SIZE_BYTES).toBe(c.tagSizeBytes);
    expect(VERSION_V1).toBe(c.v1Version);
    expect(V1_OVERHEAD_BYTES).toBe(c.v1OverheadBytes);
    expect(INLINE_BLOB_IDX).toBe(c.inlineBlobIdx);
    expect(MAX_INLINE_CIPHER_BYTES).toBe(c.maxInlineCipherBytes);
    expect(MAX_THUMBNAIL_BYTES).toBe(c.maxThumbnailBytes);
    expect(VERSION_V2).toBe(c.v2Version);
    expect(V2_HEADER_SIZE_BYTES).toBe(c.v2HeaderSizeBytes);
    expect(V2_NONCE_PREFIX_SIZE_BYTES).toBe(c.v2NoncePrefixSizeBytes);
    expect(DEFAULT_CHUNK_SIZE_BYTES).toBe(c.v2DefaultChunkSizeBytes);
    expect(MAX_CHUNK_SIZE_BYTES).toBe(c.v2MaxChunkSizeBytes);
    expect(PAYLOAD_SCHEMA_VERSION).toBe(c.payloadSchemaVersion);
  });

  it("matches every base AAD golden vector byte for byte", () => {
    expect(vectors.aadVectors.length).toBeGreaterThan(0);
    for (const v of vectors.aadVectors) {
      const actual = buildBaseAad(v.accountId, v.itemId, v.blobIdx);
      expect(hexEncode(actual), v.label).toBe(v.expectedAadHex);
    }
  });

  it("matches every v1 golden vector and re-encodes CloudItemPayloadV1 JSON byte for byte", async () => {
    expect(vectors.v1Vectors.length).toBeGreaterThan(0);

    for (const v of vectors.v1Vectors) {
      const key = hexDecode(v.keyHex);
      expect(hexEncode(base64Decode(v.keyBase64)), `${v.label}: key`).toBe(
        v.keyHex,
      );
      const nonce = hexDecode(v.nonceHex);
      const plaintext = hexDecode(v.plaintextHex);
      const expectedEnvelope = hexDecode(v.envelopeHex);
      expect(
        hexEncode(base64Decode(v.envelopeBase64)),
        `${v.label}: envelopeBase64`,
      ).toBe(v.envelopeHex);
      expect(
        hexEncode(expectedEnvelope.subarray(1 + NONCE_SIZE_BYTES)),
        `${v.label}: layout`,
      ).toBe(v.ciphertextWithTagHex);

      expect(
        hexEncode(buildBaseAad(v.accountId, v.itemId, v.blobIdx)),
        `${v.label}: aad`,
      ).toBe(v.aadHex);

      const encrypted = await encryptV1WithNonce(
        key,
        v.accountId,
        v.itemId,
        plaintext,
        nonce,
        v.blobIdx,
      );
      expect(hexEncode(encrypted), `${v.label}: encryptV1WithNonce`).toBe(
        v.envelopeHex,
      );

      const decrypted = await decryptV1(
        key,
        v.accountId,
        v.itemId,
        expectedEnvelope,
        v.blobIdx,
      );
      expect(hexEncode(decrypted), `${v.label}: decryptV1`).toBe(
        v.plaintextHex,
      );
      if (v.plaintextUtf8 !== undefined) {
        expect(new TextDecoder().decode(decrypted), `${v.label}: utf8`).toBe(
          v.plaintextUtf8,
        );
      }
    }

    // Decode AND re-encode both real CloudItemPayloadV1 manifests byte for byte.
    const textVec = vectors.v1Vectors.find(
      (v) => v.label === "inline-text-payload-v1",
    )!;
    const textPayload = await decryptPayloadV1(
      hexDecode(textVec.keyHex),
      textVec.accountId,
      textVec.itemId,
      hexDecode(textVec.envelopeHex),
    );
    expect(textPayload.schemaVersion).toBe(1);
    expect(textPayload.pasteUuid).toBe("019b58e0-1234-7abc-8def-0123456789ab");
    expect(textPayload.pasteType).toBe(PasteTypeInt.TEXT);
    expect(textPayload.source).toBe("Notes");
    expect(matchesPayloadTarget(textPayload, "mac-office-01", "macos")).toBe(
      true,
    );
    expect(matchesPayloadTarget(textPayload, "other-device", "extension")).toBe(
      false,
    );
    expect(encodeCloudItemPayloadV1(textPayload)).toBe(textVec.plaintextUtf8);

    const imageVec = vectors.v1Vectors.find(
      (v) => v.label === "inline-image-manifest-v1",
    )!;
    const imagePayload = await decryptPayloadV1(
      hexDecode(imageVec.keyHex),
      imageVec.accountId,
      imageVec.itemId,
      hexDecode(imageVec.envelopeHex),
    );
    expect(imagePayload.pasteType).toBe(PasteTypeInt.IMAGE);
    expect(matchesPayloadTarget(imagePayload, "mac-1", "macos")).toBe(false);
    expect(matchesPayloadTarget(imagePayload, "iphone-1", "ios")).toBe(false);
    expect(matchesPayloadTarget(imagePayload, "ext-1", "extension")).toBe(true);
    expect(imagePayload.appearItem?.type).toBe(PasteType.IMAGE);
    expect(
      new TextDecoder().decode(base64Decode(imagePayload.thumbnailBase64!)),
    ).toBe("fake-webp-thumbnail-bytes");
    expect(imagePayload.blobs).toHaveLength(1);
    expect(imagePayload.blobs[0].kind).toBe("image");
    expect(imagePayload.blobs[0].chunkSize).toBe(DEFAULT_CHUNK_SIZE_BYTES);
    expect(encodeCloudItemPayloadV1(imagePayload)).toBe(imageVec.plaintextUtf8);
  });

  it("matches every v2 golden vector byte for byte on both buffer and streaming APIs", async () => {
    expect(vectors.v2Vectors.length).toBeGreaterThan(0);

    for (const v of vectors.v2Vectors) {
      const key = hexDecode(v.keyHex);
      expect(hexEncode(base64Decode(v.keyBase64)), `${v.label}: key`).toBe(
        v.keyHex,
      );
      const noncePrefix = hexDecode(v.noncePrefixHex);
      const plaintext = hexDecode(v.plaintextHex);
      expect(plaintext.byteLength).toBe(v.plaintextLength);
      const expectedEnvelope = hexDecode(v.envelopeHex);
      expect(
        hexEncode(base64Decode(v.envelopeBase64)),
        `${v.label}: envelopeBase64`,
      ).toBe(v.envelopeHex);

      expect(
        hexEncode(encodeV2Header(v.chunkSize, noncePrefix)),
        `${v.label}: header`,
      ).toBe(v.headerHex);
      const parsedHeader = decodeV2Header(hexDecode(v.headerHex));
      expect(parsedHeader.chunkSize).toBe(v.chunkSize);
      expect(hexEncode(parsedHeader.noncePrefix)).toBe(v.noncePrefixHex);
      expect(
        computeEncryptedBlobSize(v.plaintextLength, v.chunkSize),
        `${v.label}: computeEncryptedBlobSize`,
      ).toBe(expectedEnvelope.byteLength);

      const baseAad = buildBaseAad(v.accountId, v.itemId, v.blobIdx);
      expect(hexEncode(baseAad), `${v.label}: baseAad`).toBe(v.baseAadHex);

      let cursor = V2_HEADER_SIZE_BYTES;
      for (const chunk of v.chunks) {
        expect(
          hexEncode(buildV2ChunkNonce(noncePrefix, chunk.chunkIndex)),
          `${v.label}: chunk ${chunk.chunkIndex} nonce`,
        ).toBe(chunk.nonceHex);
        expect(
          hexEncode(buildV2ChunkAad(baseAad, chunk.chunkIndex, chunk.isFinal)),
          `${v.label}: chunk ${chunk.chunkIndex} aad`,
        ).toBe(chunk.aadHex);
        const expectedChunkCt = hexDecode(chunk.ciphertextWithTagHex);
        expect(expectedChunkCt.byteLength).toBe(
          chunk.plaintextLength + TAG_SIZE_BYTES,
        );
        expect(
          hexEncode(
            expectedEnvelope.subarray(
              cursor,
              cursor + expectedChunkCt.byteLength,
            ),
          ),
        ).toBe(chunk.ciphertextWithTagHex);
        cursor += expectedChunkCt.byteLength;
      }
      expect(cursor).toBe(expectedEnvelope.byteLength);

      // Buffer API
      const enc = await encryptBlobV2(
        key,
        v.accountId,
        v.itemId,
        v.blobIdx,
        plaintext,
        { chunkSize: v.chunkSize, noncePrefix },
      );
      expect(hexEncode(enc.envelope), `${v.label}: encryptBlobV2`).toBe(
        v.envelopeHex,
      );
      expect(enc.result).toEqual({
        plaintextBytes: v.plaintextLength,
        ciphertextBytes: expectedEnvelope.byteLength,
        chunkCount: v.chunks.length,
        chunkSize: v.chunkSize,
        plaintextSha256Hex: v.plaintextSha256Hex,
      });

      const dec = await decryptBlobV2(
        key,
        v.accountId,
        v.itemId,
        v.blobIdx,
        expectedEnvelope,
        {
          expectedPlaintextSha256Hex: v.plaintextSha256Hex,
          expectedPlaintextBytes: v.plaintextLength,
        },
      );
      expect(hexEncode(dec.plaintext), `${v.label}: decryptBlobV2`).toBe(
        v.plaintextHex,
      );
      expect(dec.result).toEqual({
        plaintextBytes: v.plaintextLength,
        ciphertextBytes: expectedEnvelope.byteLength,
        chunkCount: v.chunks.length,
        chunkSize: v.chunkSize,
        plaintextSha256Hex: v.plaintextSha256Hex,
      });

      // Fragmented streaming API (3-byte irregular chunks)
      const streamCipherChunks: Uint8Array[] = [];
      const streamEnc = await encryptBlobV2Stream(
        key,
        v.accountId,
        v.itemId,
        v.blobIdx,
        yieldFragmented(plaintext, 3),
        (c) => {
          streamCipherChunks.push(c);
        },
        { chunkSize: v.chunkSize, noncePrefix },
      );
      const streamEnvelope = new Uint8Array(
        streamCipherChunks.reduce((n, c) => n + c.byteLength, 0),
      );
      let off = 0;
      for (const c of streamCipherChunks) {
        streamEnvelope.set(c, off);
        off += c.byteLength;
      }
      expect(hexEncode(streamEnvelope), `${v.label}: stream encrypt`).toBe(
        v.envelopeHex,
      );
      expect(streamEnc.plaintextSha256Hex).toBe(v.plaintextSha256Hex);

      const streamPlainChunks: Uint8Array[] = [];
      const streamDec = await decryptBlobV2Stream(
        key,
        v.accountId,
        v.itemId,
        v.blobIdx,
        yieldFragmented(streamEnvelope, 5),
        (c) => {
          streamPlainChunks.push(c);
        },
        {
          expectedPlaintextSha256Hex: v.plaintextSha256Hex,
          expectedPlaintextBytes: v.plaintextLength,
        },
      );
      const streamPlain = new Uint8Array(
        streamPlainChunks.reduce((n, c) => n + c.byteLength, 0),
      );
      off = 0;
      for (const c of streamPlainChunks) {
        streamPlain.set(c, off);
        off += c.byteLength;
      }
      expect(hexEncode(streamPlain), `${v.label}: stream decrypt`).toBe(
        v.plaintextHex,
      );
      expect(streamDec.plaintextSha256Hex).toBe(v.plaintextSha256Hex);
    }
  });

  it("handles payloadWireExamples and round-trips all seven PasteItem types cleanly", async () => {
    const omitted = decodeCloudItemPayloadV1(
      JSON.stringify(vectors.payloadWireExamples.omittedTargetScopeDefaultsToAll),
    );
    expect(omitted.targetScope).toBeUndefined();
    expect(getEffectiveTargetScope(omitted)).toEqual(CLOUD_TARGET_SCOPE_ALL);
    expect(matchesPayloadTarget(omitted, "ext-1", "extension")).toBe(true);
    expect(omitted.blobs).toEqual([]);
    expect(omitted.collection.pasteItems).toEqual([]);

    const archive = decodeCloudItemPayloadV1(
      JSON.stringify(vectors.payloadWireExamples.archiveBlobManifest),
    );
    expect(getEffectiveTargetScope(archive)).toEqual(CLOUD_TARGET_SCOPE_ALL);
    expect(archive.appearItem).toBeUndefined();
    expect(archive.blobs).toHaveLength(1);
    expect(archive.blobs[0].kind).toBe("archive");
    expect(archive.blobs[0].fileName).toBe("project-docs.zip");

    const key = new Uint8Array(32).map((_, i) => (i + 0x11) & 0xff);
    const allItems: PasteItem[] = [
      {
        type: PasteType.TEXT,
        identifiers: ["text/plain"],
        hash: "h1",
        size: 5,
        text: "hello",
        extraInfo: undefined,
      },
      {
        type: PasteType.URL,
        identifiers: ["public.url"],
        hash: "h2",
        size: 22,
        url: "https://crosspaste.com",
      },
      {
        type: PasteType.COLOR,
        identifiers: ["color"],
        hash: "h3",
        size: 8,
        color: -0xeeddcd,
      },
      {
        type: PasteType.HTML,
        identifiers: ["text/html"],
        hash: "h4",
        html: "<b>hi</b>",
        size: 9,
        extraInfo: { background: -1 },
      },
      {
        type: PasteType.RTF,
        identifiers: ["text/rtf"],
        hash: "h5",
        rtf: "{\\rtf1 hi}",
        size: 10,
      },
      {
        type: PasteType.IMAGE,
        identifiers: ["image/png"],
        count: 1,
        hash: "h6",
        size: 1024,
        basePath: "/local/should/not/serialize",
        dataUrl: "data:image/png;base64,AAAA",
        fileInfoTreeMap: {
          "a.png": { type: "file", size: 1024, hash: "h6" },
        },
        relativePathList: ["dev/2026-12-26/1/a.png"],
      },
      {
        type: PasteType.FILE,
        identifiers: ["application/octet-stream"],
        count: 2,
        hash: "h7",
        size: 4096,
        fileInfoTreeMap: {
          folder: {
            type: "dir",
            tree: {
              "a.txt": { type: "file", size: 4096, hash: "h7" },
            },
            size: 4096,
            hash: "h7",
          },
        },
        relativePathList: ["dev/2026-12-26/2/folder"],
      },
    ];

    const payload: CloudItemPayloadV1 = {
      schemaVersion: 1,
      pasteUuid: "019b58e0-feed-7000-8000-123456789abc",
      pasteType: PasteTypeInt.HTML,
      source: "Chrome",
      size: 1234,
      hash: "composite-hash",
      originCreateTime: 1_766_717_200_000,
      targetScope: { type: "exclude_platforms", platforms: ["ios"] },
      appearItem: allItems[3],
      collection: { pasteItems: allItems },
      blobs: [
        {
          idx: 0,
          fileName: "body.html",
          size: 9,
          sha256: "0".repeat(64),
          mimeType: "text/html",
          kind: "payload",
          chunkSize: DEFAULT_CHUNK_SIZE_BYTES,
        },
      ],
    };

    const json = encodeCloudItemPayloadV1(payload);
    // Undefined extraInfo and local-only fields must never appear on the wire.
    expect(json).not.toContain('"extraInfo":null');
    expect(json).not.toContain("basePath");
    expect(json).not.toContain("dataUrl");
    // HTML extraInfo is wire-encoded as a JSON string matching Rust/Kotlin.
    expect(json).toContain('"extraInfo":"{\\"background\\":-1}"');

    const encrypted = await encryptPayloadV1(
      key,
      "acc-1",
      payload,
      payload.pasteUuid,
      true,
    );
    expect(encrypted.byteLength).toBeLessThanOrEqual(MAX_INLINE_CIPHER_BYTES);

    const decrypted = await decryptPayloadV1(
      key,
      "acc-1",
      payload.pasteUuid,
      encrypted,
    );
    expect(decrypted.appearItem).toEqual(allItems[3]);
    // Local-only properties were stripped from image item.
    const imgItem = decrypted.collection.pasteItems[5];
    expect(imgItem.type).toBe(PasteType.IMAGE);
    expect("basePath" in imgItem).toBe(false);
    expect("dataUrl" in imgItem).toBe(false);

    const largeBody: CloudLargePayloadBodyV1 = {
      schemaVersion: 1,
      appearItem: allItems[3],
      collection: { pasteItems: [allItems[0], allItems[3]] },
    };
    const decodedLarge = decodeCloudLargePayloadBodyV1(
      encodeCloudLargePayloadBodyV1(largeBody),
    );
    expect(decodedLarge.appearItem).toEqual(allItems[3]);
    expect(decodedLarge.collection.pasteItems).toHaveLength(2);
  });

  it("rejects tampering, context mismatches, invalid inputs, and oversized payloads on v1", async () => {
    const key = new Uint8Array(32).map((_, i) => (i * 3 + 1) & 0xff);
    const wrongKey = new Uint8Array(key);
    wrongKey[0] ^= 0xff;
    const plain = new TextEncoder().encode("secret clipboard text");

    const env1 = await encryptV1(key, "acc-a", "item-1", plain);
    const env2 = await encryptV1(key, "acc-a", "item-1", plain);
    expect(hexEncode(env1)).not.toBe(hexEncode(env2));
    expect(await decryptV1(key, "acc-a", "item-1", env1)).toEqual(plain);

    await expectEnvelopeError(
      () => decryptV1(wrongKey, "acc-a", "item-1", env1),
      "AuthenticationFailed",
    );
    await expectEnvelopeError(
      () => decryptV1(key, "acc-b", "item-1", env1),
      "AuthenticationFailed",
    );
    await expectEnvelopeError(
      () => decryptV1(key, "acc-a", "item-2", env1),
      "AuthenticationFailed",
    );
    await expectEnvelopeError(
      () => decryptV1(key, "acc-a", "item-1", env1, 0),
      "AuthenticationFailed",
    );

    const badVer = new Uint8Array(env1);
    badVer[0] = VERSION_V2;
    await expectEnvelopeError(
      () => decryptV1(key, "acc-a", "item-1", badVer),
      "UnsupportedVersion",
    );

    for (const flipIdx of [5, 15, env1.byteLength - 1]) {
      const tampered = new Uint8Array(env1);
      tampered[flipIdx] ^= 0x01;
      await expectEnvelopeError(
        () => decryptV1(key, "acc-a", "item-1", tampered),
        "AuthenticationFailed",
      );
    }

    await expectEnvelopeError(
      () => decryptV1(key, "acc-a", "item-1", new Uint8Array(0)),
      "TruncatedData",
    );
    await expectEnvelopeError(
      () =>
        decryptV1(
          key,
          "acc-a",
          "item-1",
          env1.subarray(0, V1_OVERHEAD_BYTES - 1),
        ),
      "TruncatedData",
    );
    await expectEnvelopeError(
      () => encryptV1(new Uint8Array(16), "acc-a", "item-1", plain),
      "InvalidKey",
    );

    // Inline manifest > 64 KiB guard.
    const hugeText = "A".repeat(70 * 1024);
    const oversized: CloudItemPayloadV1 = {
      schemaVersion: 1,
      pasteUuid: "019b58e0-1234-7abc-8def-0123456789ab",
      pasteType: PasteTypeInt.TEXT,
      size: hugeText.length,
      hash: "huge",
      originCreateTime: 1,
      appearItem: {
        type: PasteType.TEXT,
        identifiers: ["text/plain"],
        hash: "huge",
        size: hugeText.length,
        text: hugeText,
      },
      collection: { pasteItems: [] },
      blobs: [],
    };
    await expectEnvelopeError(
      () => encryptPayloadV1(key, "acc-a", oversized, oversized.pasteUuid, true),
      "InvalidPayload",
    );

    await expectEnvelopeError(
      () =>
        decodeCloudItemPayloadV1(
          '{"schemaVersion":2,"pasteUuid":"u1","pasteType":0,"size":1,"hash":"h","originCreateTime":1}',
        ),
      "UnsupportedVersion",
    );

    const badThumb: CloudItemPayloadV1 = {
      schemaVersion: 1,
      pasteUuid: "u1",
      pasteType: PasteTypeInt.IMAGE,
      size: 10,
      hash: "h",
      originCreateTime: 1,
      collection: { pasteItems: [] },
      thumbnailBase64: base64Encode(new Uint8Array(MAX_THUMBNAIL_BYTES + 1)),
      blobs: [],
    };
    await expectEnvelopeError(
      () => validateCloudItemPayloadV1(badThumb),
      "InvalidPayload",
    );
  });

  it("rejects v2 truncation, appending, chunk swapping, header abuse, and supports checkpoint resume", async () => {
    const key = new Uint8Array(32).map((_, i) => (i + 5) & 0xff);
    const chunkSize = 16;
    const plaintext = new Uint8Array(50).map((_, i) => (i * 13 + 7) & 0xff);

    const { envelope: fullCipher, result: enc } = await encryptBlobV2(
      key,
      "acc-v2",
      "item-v2",
      0,
      plaintext,
      { chunkSize },
    );
    expect(enc.chunkCount).toBe(4);

    const chunkWireLen = chunkSize + TAG_SIZE_BYTES;

    // 1. Truncate final chunk -> chunk 2 fails auth with isFinal=1.
    await expectEnvelopeError(
      () =>
        decryptBlobV2(
          key,
          "acc-v2",
          "item-v2",
          0,
          fullCipher.subarray(0, V2_HEADER_SIZE_BYTES + 3 * chunkWireLen),
        ),
      "AuthenticationFailed",
    );

    // 2. Append trailing bytes after exact-multiple stream -> last chunk fails auth with isFinal=0.
    const exactPlain = new Uint8Array(32).map((_, i) => i);
    const { envelope: exactCipher } = await encryptBlobV2(
      key,
      "acc-v2",
      "item-exact",
      0,
      exactPlain,
      { chunkSize },
    );
    const withJunk = new Uint8Array(exactCipher.byteLength + 20);
    withJunk.set(exactCipher, 0);
    withJunk.fill(0x5a, exactCipher.byteLength);
    await expectEnvelopeError(
      () => decryptBlobV2(key, "acc-v2", "item-exact", 0, withJunk),
      "AuthenticationFailed",
    );

    // 3. Swap chunk 0 and chunk 1 -> chunkIndex mismatch fails auth.
    const swapped = new Uint8Array(fullCipher);
    const c0 = fullCipher.slice(
      V2_HEADER_SIZE_BYTES,
      V2_HEADER_SIZE_BYTES + chunkWireLen,
    );
    const c1 = fullCipher.slice(
      V2_HEADER_SIZE_BYTES + chunkWireLen,
      V2_HEADER_SIZE_BYTES + 2 * chunkWireLen,
    );
    swapped.set(c1, V2_HEADER_SIZE_BYTES);
    swapped.set(c0, V2_HEADER_SIZE_BYTES + chunkWireLen);
    await expectEnvelopeError(
      () => decryptBlobV2(key, "acc-v2", "item-v2", 0, swapped),
      "AuthenticationFailed",
    );

    // 4. Context mismatch (wrong blobIdx).
    await expectEnvelopeError(
      () => decryptBlobV2(key, "acc-v2", "item-v2", 1, fullCipher),
      "AuthenticationFailed",
    );

    // 5. SHA-256 mismatch.
    const wrongSha =
      (enc.plaintextSha256Hex.startsWith("0") ? "1" : "0") +
      enc.plaintextSha256Hex.slice(1);
    await expectEnvelopeError(
      () =>
        decryptBlobV2(key, "acc-v2", "item-v2", 0, fullCipher, {
          expectedPlaintextSha256Hex: wrongSha,
        }),
      "Sha256Mismatch",
    );

    // 6. Header-only stream (0 chunks).
    await expectEnvelopeError(
      () =>
        decryptBlobV2(
          key,
          "acc-v2",
          "item-v2",
          0,
          fullCipher.subarray(0, V2_HEADER_SIZE_BYTES),
        ),
      "TruncatedData",
    );

    // 7. Malicious oversized chunkSize (>16 MiB) & zero chunkSize.
    const hugeHeader = new Uint8Array([
      VERSION_V2, 0x7f, 0xff, 0xff, 0xff, 1, 2, 3, 4, 5, 6, 7, 8,
    ]);
    await expectEnvelopeError(
      () => decryptBlobV2(key, "acc-v2", "item-v2", 0, hugeHeader),
      "InvalidChunkSize",
    );
    const zeroHeader = new Uint8Array([
      VERSION_V2, 0, 0, 0, 0, 1, 2, 3, 4, 5, 6, 7, 8,
    ]);
    await expectEnvelopeError(
      () => decryptBlobV2(key, "acc-v2", "item-v2", 0, zeroHeader),
      "InvalidChunkSize",
    );

    // 8. Chunk-aligned checkpoint resume after stream interruption.
    const partialOut: Uint8Array[] = [];
    const checkpoints: CloudBlobDownloadCheckpoint[] = [];
    const firstTwoChunksEnd = V2_HEADER_SIZE_BYTES + 2 * chunkWireLen;

    await expectEnvelopeError(
      () =>
        decryptBlobV2Stream(
          key,
          "acc-v2",
          "item-v2",
          0,
          fullCipher.subarray(0, firstTwoChunksEnd),
          (chunk) => {
            partialOut.push(chunk);
          },
          {
            expectedPlaintextBytes: plaintext.byteLength,
            onChunkVerified: (cp) => {
              checkpoints.push(cp);
            },
          },
        ),
      "TruncatedData",
    );

    expect(checkpoints).toHaveLength(1);
    const cp = checkpoints[0];
    expect(cp.completedChunks).toBe(1);
    expect(cp.plaintextBytesWritten).toBe(chunkSize);

    const resumed = await decryptBlobV2FromCheckpointStream(
      key,
      "acc-v2",
      "item-v2",
      0,
      cp,
      fullCipher.subarray(cp.ciphertextBytesConsumed),
      (chunk) => {
        partialOut.push(chunk);
      },
      { expectedPlaintextBytes: plaintext.byteLength },
    );
    expect(resumed.plaintextBytes).toBe(plaintext.byteLength);
    expect(resumed.chunkCount).toBe(4);
    expect(resumed.plaintextSha256Hex).toBe("");

    const reconstructed = new Uint8Array(plaintext.byteLength);
    let offset = 0;
    for (const part of partialOut) {
      reconstructed.set(part, offset);
      offset += part.byteLength;
    }
    expect(reconstructed).toEqual(plaintext);
    verifyPlaintextSha256(sha256Hex(reconstructed), enc.plaintextSha256Hex);
  });

  it("matches WebCrypto SHA-256 across block boundaries in StreamingSha256", async () => {
    const lengths = [0, 1, 55, 56, 63, 64, 65, 119, 120, 127, 128, 129, 10_000];
    for (const len of lengths) {
      const data = new Uint8Array(len).map((_, i) => (i * 73 + 19) & 0xff);
      const subtleDigest = hexEncode(
        new Uint8Array(await crypto.subtle.digest("SHA-256", data)),
      );
      expect(sha256Hex(data), `one-shot len=${len}`).toBe(subtleDigest);

      const streaming = new StreamingSha256();
      for (let i = 0; i < data.byteLength; i += 17) {
        streaming.update(data.subarray(i, Math.min(i + 17, data.byteLength)));
      }
      expect(streaming.digestHex(), `streaming len=${len}`).toBe(subtleDigest);
    }
  });
});
