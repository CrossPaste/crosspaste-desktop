import { describe, expect, it } from "vitest";
import { CrossPasteHash } from "@/shared/core";
import { PasteType, PasteTypeInt } from "@/shared/models/paste-item";
import type { FilesPasteItem, TextPasteItem } from "@/shared/models/paste-item";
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
      CrossPasteHash.hashFileBytes,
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
      CrossPasteHash.hashFileBytes,
    );

    expect(collected).not.toBeNull();
    expect(collected!.pasteType).toBe(PasteTypeInt.IMAGE);
    expect(collected!.hash).toBe("71492c7f07e2681799d28ee688629173");
    expect(collected!.size).toBe(1);
    expect(collected!.fileBlobs).toHaveLength(1);
    expect(collected!.fileBlobs[0].hash).toBe("71492c7f07e2681799d28ee688629173");
  });

  it("distinguishes same-name same-size files by content and matches Rust create::files hashing", () => {
    const fileA = collectPasteItems({
      text: null,
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      files: [
        {
          name: "a.bin",
          size: 1,
          mimeType: "application/octet-stream",
          dataUrl: "data:application/octet-stream;base64,QQ==", // "A"
        },
      ],
    });
    const fileB = collectPasteItems({
      text: null,
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      files: [
        {
          name: "a.bin",
          size: 1,
          mimeType: "application/octet-stream",
          dataUrl: "data:application/octet-stream;base64,Qg==", // "B"
        },
      ],
    });

    expect(fileA).not.toBeNull();
    expect(fileB).not.toBeNull();
    expect(fileA!.hash).not.toBe(fileB!.hash);

    // Multi-file collection hash sorts filenames in UTF-16 order and applies hashStrings
    const multi = collectPasteItems({
      text: null,
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      files: [
        {
          name: "b.bin",
          size: 1,
          mimeType: "application/octet-stream",
          dataUrl: "data:application/octet-stream;base64,Qg==",
        },
        {
          name: "a.bin",
          size: 0,
          mimeType: "application/octet-stream",
          dataUrl: "data:application/octet-stream;base64,",
        },
      ],
    });

    expect(multi).not.toBeNull();
    const filesItem = multi!.pasteAppearItem as FilesPasteItem;
    const tree = filesItem.fileInfoTreeMap as Record<string, { hash: string }>;
    // Empty file matches `kotlin_file_hash_golden.json` case size=0
    const emptyFileHash = "6f6c03cdf5a6bf187fe5044e66076bc5";
    const bFileHash = CrossPasteHash.hashFileBytes(new Uint8Array([0x42]));
    expect(tree["a.bin"].hash).toBe(emptyFileHash);
    expect(tree["b.bin"].hash).toBe(bFileHash);
    expect(multi!.hash).toBe(CrossPasteHash.hashStrings([emptyFileHash, bFileHash]));
    expect(multi!.fileBlobs.every((b) => b.hash === multi!.hash)).toBe(true);
  });

  it("preserves original text sibling and raw whitespace hash alongside color preview item", () => {
    for (const raw of ["123456", "#FF000080", "rgba(255,0,0,0.5)"]) {
      const collected = collectPasteItems({
        text: raw,
        html: null,
        htmlBackgroundColor: null,
        rtf: null,
        imageDataUrl: null,
        files: null,
      });

      expect(collected, raw).not.toBeNull();
      expect(collected!.pasteType, raw).toBe(PasteTypeInt.COLOR);
      expect(collected!.pasteAppearItem.type, raw).toBe(PasteType.COLOR);
      const textSibling = collected!.pasteCollection.pasteItems.find(
        (item) => item.type === PasteType.TEXT,
      ) as TextPasteItem | undefined;
      expect(textSibling?.text, raw).toBe(raw);
    }

    // Leading/trailing whitespace variants must keep distinct hashes so they are not merged.
    const withNewline = collectPasteItems({
      text: "123456\n",
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      files: null,
    })!;
    const withoutNewline = collectPasteItems({
      text: "123456",
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      files: null,
    })!;
    expect(withNewline.pasteType).toBe(PasteTypeInt.COLOR);
    expect(withoutNewline.pasteType).toBe(PasteTypeInt.COLOR);
    expect(withNewline.hash).not.toBe(withoutNewline.hash);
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
      CrossPasteHash.hashFileBytes,
    );

    expect(collected).toBeNull();
  });
});
