import { createPublicKey, verify as nodeVerify } from "node:crypto";
import { beforeEach, describe, expect, it, vi } from "vitest";
import {
  ChromeStorageDeviceKeyStore,
  CloudDeviceIdentityProvider,
  CloudDeviceKey,
  EXTENSION_CLOUD_PLATFORM,
  base64Decode,
  base64UrlDecode,
  derSignatureToRaw,
  detectDefaultDeviceName,
  deviceProofMessage,
  ensureCloudAppInstanceId,
  hexEncode,
  rawSignatureToDer,
  utf8Encode,
} from "../index";

/**
 * Exact replica of `crosspaste-cloud/src/services/device-proof.ts` `derSignatureToRaw`
 * to verify byte-level interoperability with the production Cloudflare Worker backend.
 */
function serverDerSignatureToRaw(der: Uint8Array): Uint8Array<ArrayBuffer> {
  if (der[0] !== 0x30) throw new Error("not a DER sequence");
  let offset = 2;
  if (der[1] & 0x80) offset += der[1] & 0x7f;
  const out = new Uint8Array(64);
  for (let part = 0; part < 2; part++) {
    if (der[offset] !== 0x02) throw new Error("expected DER integer");
    const len = der[offset + 1];
    let start = offset + 2;
    const end = start + len;
    while (end - start > 32 && der[start] === 0) start++;
    if (end - start > 32) throw new Error("integer too long");
    out.set(der.subarray(start, end), part * 32 + (32 - (end - start)));
    offset = end;
  }
  if (offset !== der.length) throw new Error("trailing bytes");
  return out;
}

function makeRawSignature(rBytes: number[], sBytes: number[]): Uint8Array {
  const raw = new Uint8Array(64);
  raw.set(rBytes, 32 - rBytes.length);
  raw.set(sBytes, 64 - sBytes.length);
  return raw;
}

function installMockChrome(options: {
  initialStorage?: Record<string, unknown>;
  platformOs?: string;
} = {}) {
  const store: Record<string, unknown> = { ...(options.initialStorage ?? {}) };
  vi.stubGlobal("chrome", {
    storage: {
      local: {
        get: vi.fn(async (keys?: string | string[] | null) => {
          if (keys == null) return { ...store };
          const list = typeof keys === "string" ? [keys] : keys;
          const out: Record<string, unknown> = {};
          for (const k of list) {
            if (k in store) out[k] = store[k];
          }
          return out;
        }),
        set: vi.fn(async (items: Record<string, unknown>) => {
          Object.assign(store, items);
        }),
        remove: vi.fn(async (keys: string | string[]) => {
          for (const k of Array.isArray(keys) ? keys : [keys]) {
            delete store[k];
          }
        }),
      },
    },
    runtime: {
      getPlatformInfo: vi.fn(async () => ({
        os: options.platformOs ?? "mac",
        arch: "arm64",
      })),
    },
  });
  return { store };
}

describe("IEEE P1363 <-> ASN.1 DER signature conversion", () => {
  it("handles high-bit padding, leading-zero stripping, and boundary values", () => {
    // Both r and s have MSB set -> 33 bytes each -> total 2 + 35 + 35 = 72 bytes.
    const bothHigh = new Uint8Array(64);
    bothHigh[0] = 0x80;
    bothHigh[31] = 0x01;
    bothHigh[32] = 0xff;
    bothHigh[63] = 0xfe;
    const derBothHigh = rawSignatureToDer(bothHigh);
    expect(derBothHigh.byteLength).toBe(72);
    expect(derBothHigh[0]).toBe(0x30);
    expect(derBothHigh[1]).toBe(70);
    expect(derBothHigh[2]).toBe(0x02);
    expect(derBothHigh[3]).toBe(33);
    expect(derBothHigh[4]).toBe(0x00);
    expect(derBothHigh[5]).toBe(0x80);
    expect(hexEncode(derSignatureToRaw(derBothHigh))).toBe(hexEncode(bothHigh));
    expect(hexEncode(serverDerSignatureToRaw(derBothHigh))).toBe(
      hexEncode(bothHigh),
    );

    // Leading zeros before non-high-bit byte -> stripped cleanly.
    const leadingZeros = makeRawSignature(
      [0x00, 0x00, 0x7f, 0x12],
      [0x00, 0x80, 0xab],
    );
    const derLeading = rawSignatureToDer(leadingZeros);
    expect(derLeading).toEqual(
      new Uint8Array([
        0x30, 0x09,
        0x02, 0x02, 0x7f, 0x12,
        0x02, 0x03, 0x00, 0x80, 0xab,
      ]),
    );
    expect(derSignatureToRaw(derLeading)).toEqual(leadingZeros);
    expect(serverDerSignatureToRaw(derLeading)).toEqual(leadingZeros);

    // Minimal 1-byte integers including all-zero component.
    const minimal = makeRawSignature([0x00], [0x01]);
    const derMinimal = rawSignatureToDer(minimal);
    expect(derMinimal).toEqual(
      new Uint8Array([0x30, 0x06, 0x02, 0x01, 0x00, 0x02, 0x01, 0x01]),
    );
    expect(derSignatureToRaw(derMinimal)).toEqual(minimal);
    expect(serverDerSignatureToRaw(derMinimal)).toEqual(minimal);
  });

  it("rejects malformed raw and DER inputs", () => {
    expect(() => rawSignatureToDer(new Uint8Array(63))).toThrow();
    expect(() => rawSignatureToDer(new Uint8Array(65))).toThrow();

    expect(() => derSignatureToRaw(new Uint8Array([]))).toThrow();
    expect(() =>
      derSignatureToRaw(new Uint8Array([0x31, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x01])),
    ).toThrow();
    // Trailing byte
    expect(() =>
      derSignatureToRaw(
        new Uint8Array([0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x01, 0x00]),
      ),
    ).toThrow();
    // Negative ASN.1 integer (MSB=1 without 0x00 pad)
    expect(() =>
      derSignatureToRaw(
        new Uint8Array([0x30, 0x06, 0x02, 0x01, 0x80, 0x02, 0x01, 0x01]),
      ),
    ).toThrow();
    // Integer longer than 32 bytes (non-zero leading byte)
    const tooLong = new Uint8Array(2 + 2 + 33 + 3);
    tooLong[0] = 0x30;
    tooLong[1] = 2 + 33 + 3;
    tooLong[2] = 0x02;
    tooLong[3] = 33;
    tooLong[4] = 0x01;
    tooLong[37] = 0x02;
    tooLong[38] = 1;
    tooLong[39] = 1;
    expect(() => derSignatureToRaw(tooLong)).toThrow();
  });

  it("cross-verifies live WebCrypto ECDSA P-256 device proofs against crosspaste-cloud and OpenSSL DER", async () => {
    const deviceKey = await CloudDeviceKey.generate(false);
    const spkiDer = base64Decode(deviceKey.publicKeyBase64());
    expect(spkiDer.byteLength).toBe(91);
    expect(deviceKey.fingerprint()).toMatch(/^[0-9a-f]{64}$/);
    expect(deviceKey.privateKey.extractable).toBe(false);

    const serverPublicKey = await crypto.subtle.importKey(
      "spki",
      spkiDer,
      { name: "ECDSA", namedCurve: "P-256" },
      false,
      ["verify"],
    );
    const opensslKey = createPublicKey({
      key: Buffer.from(spkiDer),
      format: "der",
      type: "spki",
    });

    const deviceId = "11111111-2222-3333-4444-555555555555";
    for (let i = 0; i < 25; i++) {
      const timestamp = 1_766_716_800 + i;
      const nonce = CloudDeviceKey.randomNonce();
      expect(nonce.length).toBe(32);

      const sigBase64Url = await deviceKey.signProof(deviceId, timestamp, nonce);
      expect(sigBase64Url).not.toMatch(/[+/=]/);
      const der = base64UrlDecode(sigBase64Url);
      expect(der[0]).toBe(0x30);

      const message = deviceProofMessage(deviceId, timestamp, nonce);
      expect(message).toBe(`crosspaste-cloud-auth${deviceId}${timestamp}${nonce}`);

      // 1. Self verifyProof
      expect(
        await deviceKey.verifyProof(deviceId, timestamp, nonce, sigBase64Url),
      ).toBe(true);

      // 2. Exact crosspaste-cloud server verification path
      const serverRaw = serverDerSignatureToRaw(der);
      const serverValid = await crypto.subtle.verify(
        { name: "ECDSA", hash: "SHA-256" },
        serverPublicKey,
        serverRaw,
        utf8Encode(message),
      );
      expect(serverValid).toBe(true);

      // 3. OpenSSL strict ASN.1 DER verification
      const opensslValid = nodeVerify(
        "sha256",
        Buffer.from(message, "utf8"),
        opensslKey,
        Buffer.from(der),
      );
      expect(opensslValid).toBe(true);
    }

    // Tampered message must fail verification.
    const nonce = CloudDeviceKey.randomNonce();
    const sig = await deviceKey.signProof(deviceId, 1_766_716_999, nonce);
    expect(
      await deviceKey.verifyProof(deviceId, 1_766_717_000, nonce, sig),
    ).toBe(false);
  });
});

describe("CloudDeviceIdentityProvider and device metadata", () => {
  beforeEach(() => {
    vi.unstubAllGlobals();
  });

  it("persists appInstanceId <= 64 chars, detects OS device names, and builds extension registration", async () => {
    installMockChrome({
      initialStorage: { local_app_instance_id: "x".repeat(80) },
      platformOs: "mac",
    });

    const id = await ensureCloudAppInstanceId();
    expect(id.length).toBe(64);
    expect(await detectDefaultDeviceName()).toBe("Chrome on macOS");

    installMockChrome({ platformOs: "win" });
    expect(await detectDefaultDeviceName()).toBe("Chrome on Windows");

    installMockChrome({ platformOs: "linux" });
    expect(await detectDefaultDeviceName()).toBe("Chrome on Linux");

    installMockChrome({ platformOs: "cros" });
    expect(await detectDefaultDeviceName()).toBe("Chrome on ChromeOS");

    const { store } = installMockChrome({
      initialStorage: { local_app_instance_id: "ext-instance-01" },
      platformOs: "mac",
    });
    const keyStore = new ChromeStorageDeviceKeyStore();
    const provider = new CloudDeviceIdentityProvider({ keyStore });

    // Concurrent key generation must coalesce onto one persisted keypair.
    const [k1, k2] = await Promise.all([
      provider.getOrCreateDeviceKey(),
      provider.getOrCreateDeviceKey(),
    ]);
    expect(k1.fingerprint()).toBe(k2.fingerprint());
    expect(store.cloud_device_signing_key_v1).toBeDefined();

    // Reloading in a fresh provider instance (SW restart) recovers the exact same key.
    const restartedProvider = new CloudDeviceIdentityProvider({
      keyStore: new ChromeStorageDeviceKeyStore(),
    });
    const { device, deviceKey } = await restartedProvider.buildDeviceRegistration();
    expect(deviceKey.fingerprint()).toBe(k1.fingerprint());
    expect(deviceKey.privateKey.extractable).toBe(false);
    expect(device.appInstanceId).toBe("ext-instance-01");
    expect(device.name).toBe("Chrome on macOS");
    expect(device.platform).toBe(EXTENSION_CLOUD_PLATFORM);
    expect(device.signPublicKey).toBe(k1.publicKeyBase64());
  });
});
