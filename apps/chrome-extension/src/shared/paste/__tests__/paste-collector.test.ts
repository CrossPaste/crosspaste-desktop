import { describe, expect, it } from "vitest";
import { CrossPasteHash } from "@/shared/core";
import { PasteTypeInt } from "@/shared/models/paste-item";
import { collectPasteItems } from "../paste-collector";

describe("collectPasteItems with pure TS CrossPasteHash", () => {
  it("hashes plain text using CrossPasteHash.hashText (matching crosspaste-core)", () => {
    const collected = collectPasteItems(
      {
        text: "a",
        html: null,
        htmlBackgroundColor: null,
        rtf: null,
        imageDataUrl: null,
        files: null,
      },
      CrossPasteHash.hashText,
      CrossPasteHash.hashBytes,
    );

    expect(collected).not.toBeNull();
    expect(collected!.pasteType).toBe(PasteTypeInt.TEXT);
    // Matches `kotlin_golden.json` hashArrays vector `["a"]`
    expect(collected!.hash).toBe("e5b5a38b54de6e62dd0a13f60a31e0a8");
    expect(collected!.pasteAppearItem.hash).toBe("e5b5a38b54de6e62dd0a13f60a31e0a8");
  });

  it("hashes image raw bytes using CrossPasteHash.hashBytes (matching crosspaste-core)", () => {
    // Raw bytes [0x07] -> base64 "Bw==" -> golden hash 71492c7f07e2681799d28ee688629173
    const collected = collectPasteItems(
      {
        text: null,
        html: null,
        htmlBackgroundColor: null,
        rtf: null,
        imageDataUrl: "data:image/png;base64,Bw==",
        files: null,
      },
      CrossPasteHash.hashText,
      CrossPasteHash.hashBytes,
    );

    expect(collected).not.toBeNull();
    expect(collected!.pasteType).toBe(PasteTypeInt.IMAGE);
    expect(collected!.hash).toBe("71492c7f07e2681799d28ee688629173");
    expect(collected!.fileBlobs).toHaveLength(1);
    expect(collected!.fileBlobs[0].hash).toBe("71492c7f07e2681799d28ee688629173");
  });

  it("returns null for an empty clipboard snapshot", () => {
    const collected = collectPasteItems(
      {
        text: null,
        html: null,
        htmlBackgroundColor: null,
        rtf: null,
        imageDataUrl: null,
        files: null,
      },
      CrossPasteHash.hashText,
      CrossPasteHash.hashBytes,
    );

    expect(collected).toBeNull();
  });
});
