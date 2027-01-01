import "fake-indexeddb/auto";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { collectPasteItems } from "@/shared/paste/paste-collector";
import { PasteState, type PasteData } from "@/shared/models/paste-data";
import { PasteType, PasteTypeInt } from "@/shared/models/paste-item";
import { BlobStore } from "@/shared/storage/blob-store";
import { canCopyPasteData, copyPasteData } from "../clipboard-writer";

class MockClipboardItem {
  readonly items: Record<string, Blob>;
  constructor(items: Record<string, Blob>) {
    this.items = items;
  }
}

describe("clipboard-writer", () => {
  const writeMock = vi.fn();
  const sendMessageMock = vi.fn();

  beforeEach(() => {
    vi.unstubAllGlobals();
    writeMock.mockReset();
    sendMessageMock.mockReset();
    sendMessageMock.mockResolvedValue({ success: true });
    vi.stubGlobal("ClipboardItem", MockClipboardItem);
    vi.stubGlobal("navigator", {
      clipboard: {
        write: writeMock,
      },
    });
    vi.stubGlobal("chrome", {
      runtime: {
        sendMessage: sendMessageMock,
      },
    });
  });

  it("writes verbatim original text for color-detected items instead of normalized 6-digit hex", async () => {
    for (const raw of ["123456", "#FF000080", "rgba(255,0,0,0.5)"]) {
      writeMock.mockClear();
      const collected = collectPasteItems({
        text: raw,
        html: null,
        htmlBackgroundColor: null,
        rtf: null,
        imageDataUrl: null,
        files: null,
      })!;

      const paste: PasteData = {
        _id: 1,
        id: 1,
        appInstanceId: "inst-1",
        favorite: false,
        pasteAppearItem: collected.pasteAppearItem,
        pasteCollection: collected.pasteCollection,
        pasteType: collected.pasteType,
        source: "Chrome",
        size: collected.size,
        hash: collected.hash,
        pasteState: PasteState.LOADED,
      };

      expect(canCopyPasteData(paste)).toBe(true);
      await copyPasteData(paste);

      expect(writeMock).toHaveBeenCalledTimes(1);
      const [clipboardItem] = writeMock.mock.calls[0][0] as [MockClipboardItem];
      expect(await clipboardItem.items["text/plain"].text()).toBe(raw);
    }
  });

  it("rejects pure file items without calling navigator.clipboard.write or LOCAL_COPY", async () => {
    const filePaste: PasteData = {
      _id: 7,
      id: 7,
      appInstanceId: "inst-1",
      favorite: false,
      pasteAppearItem: {
        type: PasteType.FILE,
        identifiers: ["application/octet-stream"],
        hash: "file-hash",
        size: 16,
        count: 1,
        relativePathList: ["report.pdf"],
        fileInfoTreeMap: {},
      },
      pasteCollection: { pasteItems: [] },
      pasteType: PasteTypeInt.FILE,
      source: "Chrome",
      size: 16,
      hash: "file-hash",
      pasteState: PasteState.LOADED,
    };

    expect(canCopyPasteData(filePaste)).toBe(false);
    await expect(copyPasteData(filePaste)).rejects.toThrow();
    expect(writeMock).not.toHaveBeenCalled();
    expect(sendMessageMock).not.toHaveBeenCalled();
  });

  it("supports copying BlobStore-backed images (no inline dataUrl) while hiding copy on unfetched remote thumbnails", async () => {
    const imgBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 1, 2, 3, 4]);
    await BlobStore.put("staged-img-hash", "clipboard-image.png", imgBytes.buffer);

    const stagedLocalImage: PasteData = {
      _id: 9,
      id: 9,
      appInstanceId: "inst-1",
      remote: false,
      favorite: false,
      pasteAppearItem: {
        type: PasteType.IMAGE,
        identifiers: ["image/png"],
        hash: "staged-img-hash",
        size: imgBytes.byteLength,
        count: 1,
        relativePathList: ["clipboard-image.png"],
        fileInfoTreeMap: {
          "clipboard-image.png": {
            type: "file",
            size: imgBytes.byteLength,
            hash: "staged-img-hash",
          },
        },
      },
      pasteCollection: { pasteItems: [] },
      pasteType: PasteTypeInt.IMAGE,
      source: "Chrome",
      size: imgBytes.byteLength,
      hash: "staged-img-hash",
      pasteState: PasteState.LOADED,
    };

    expect(canCopyPasteData(stagedLocalImage)).toBe(true);
    expect(canCopyPasteData(stagedLocalImage, ["clipboard-image.png"])).toBe(true);
    expect(canCopyPasteData({ ...stagedLocalImage, remote: true, thumbnailDataUrl: "data:image/webp;base64,AA==" }, [])).toBe(false);

    await copyPasteData(stagedLocalImage);
    expect(writeMock).toHaveBeenCalledTimes(1);
    const [clipboardItem] = writeMock.mock.calls[0][0] as [MockClipboardItem];
    expect(clipboardItem.items["image/png"]).toBeDefined();
    expect(new Uint8Array(await clipboardItem.items["image/png"].arrayBuffer())).toEqual(imgBytes);
  });

  it("transcodes downloaded JPEG/WebP images to image/png with pixel-bomb protection and hides copy for unsupported formats", async () => {
    // Valid minimal 1x1 JPEG SOF0 header for sniffImageHeaderDimensions.
    const jpegBytes = new Uint8Array([
      0xff, 0xd8, 0xff, 0xc0, 0x00, 0x0b, 0x08, 0x00, 0x01, 0x00, 0x01, 0x01, 0x01, 0x11, 0x00,
      0xff, 0xd9,
    ]);
    await BlobStore.put("jpeg-img-hash", "photo.jpg", jpegBytes.buffer);

    const pngOutBytes = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 9, 9]);
    const closeBitmapMock = vi.fn();
    vi.stubGlobal(
      "createImageBitmap",
      vi.fn(async () => ({ width: 1, height: 1, close: closeBitmapMock })),
    );
    vi.stubGlobal(
      "OffscreenCanvas",
      class MockOffscreenCanvas {
        width: number;
        height: number;
        constructor(w: number, h: number) {
          this.width = w;
          this.height = h;
        }
        getContext() {
          return { drawImage: vi.fn() };
        }
        async convertToBlob() {
          return new Blob([pngOutBytes], { type: "image/png" });
        }
      },
    );

    const jpegPaste: PasteData = {
      _id: 10,
      id: 10,
      appInstanceId: "inst-1",
      remote: true,
      favorite: false,
      pasteAppearItem: {
        type: PasteType.IMAGE,
        identifiers: ["image/jpeg"],
        hash: "jpeg-img-hash",
        size: jpegBytes.byteLength,
        count: 1,
        relativePathList: ["photo.jpg"],
        fileInfoTreeMap: {
          "photo.jpg": { type: "file", size: jpegBytes.byteLength, hash: "jpeg-img-hash" },
        },
      },
      pasteCollection: { pasteItems: [] },
      pasteType: PasteTypeInt.IMAGE,
      source: "Photos",
      size: jpegBytes.byteLength,
      hash: "jpeg-img-hash",
      pasteState: PasteState.LOADED,
    };

    expect(canCopyPasteData(jpegPaste, ["photo.jpg"])).toBe(true);
    await copyPasteData(jpegPaste);
    expect(closeBitmapMock).toHaveBeenCalledTimes(1);
    expect(writeMock).toHaveBeenCalledTimes(1);
    const [clipboardItem] = writeMock.mock.calls[0][0] as [MockClipboardItem];
    expect(Object.keys(clipboardItem.items)).toEqual(["image/png"]);
    expect(new Uint8Array(await clipboardItem.items["image/png"].arrayBuffer())).toEqual(pngOutBytes);

    // Unsupported image format (HEIC) hides Copy.
    const heicPaste: PasteData = {
      ...jpegPaste,
      pasteAppearItem: {
        ...(jpegPaste.pasteAppearItem as Extract<typeof jpegPaste.pasteAppearItem, { type: "images" }>),
        identifiers: ["image/heic"],
        relativePathList: ["photo.heic"],
      },
    };
    expect(canCopyPasteData(heicPaste, ["photo.heic"])).toBe(false);

    // Oversized pixel-bomb JPEG header (> MAX_IMAGE_PIXELS) fails BEFORE createImageBitmap.
    const bombJpeg = new Uint8Array([
      0xff, 0xd8, 0xff, 0xc0, 0x00, 0x0b, 0x08, 0x40, 0x01, 0x40, 0x00, 0x01, 0x01, 0x11, 0x00,
      0xff, 0xd9,
    ]);
    await BlobStore.put("bomb-jpeg-hash", "bomb.jpg", bombJpeg.buffer);
    const createBitmapSpy = vi.mocked(globalThis.createImageBitmap);
    createBitmapSpy.mockClear();
    await expect(
      copyPasteData({
        ...jpegPaste,
        hash: "bomb-jpeg-hash",
        pasteAppearItem: {
          ...(jpegPaste.pasteAppearItem as Extract<typeof jpegPaste.pasteAppearItem, { type: "images" }>),
          hash: "bomb-jpeg-hash",
          relativePathList: ["bomb.jpg"],
        },
      }),
    ).rejects.toThrow(/safety limit/i);
    expect(createBitmapSpy).not.toHaveBeenCalled();
  });
});
