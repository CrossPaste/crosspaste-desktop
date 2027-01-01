import { beforeEach, describe, expect, it, vi } from "vitest";
import { PasteState, type PasteData } from "@/shared/models/paste-data";
import { PasteType, PasteTypeInt } from "@/shared/models/paste-item";

const getAvailableFileNamesMock = vi.fn();
const warningMock = vi.fn();
const successMock = vi.fn();
const errorMock = vi.fn();

vi.mock("@/shared/storage/blob-store", () => ({
  BlobStore: {
    getAvailableFileNames: (...args: unknown[]) => getAvailableFileNamesMock(...args),
  },
}));

vi.mock("@/shared/notification/notification-manager", () => ({
  NotificationManager: {
    warning: (...args: unknown[]) => warningMock(...args),
    success: (...args: unknown[]) => successMock(...args),
    error: (...args: unknown[]) => errorMock(...args),
  },
}));

import { downloadPasteFiles } from "../file-download";

function makeFilePaste(names: string[]): PasteData {
  return {
    _id: 1,
    id: 1,
    appInstanceId: "inst-1",
    favorite: false,
    pasteAppearItem: {
      type: PasteType.FILE,
      identifiers: names.map(() => "application/pdf"),
      hash: "file-hash",
      size: 2 * 1024 * 1024,
      count: names.length,
      relativePathList: names,
      fileInfoTreeMap: {},
    },
    pasteCollection: { pasteItems: [] },
    pasteType: PasteTypeInt.FILE,
    source: "Chrome",
    size: 2 * 1024 * 1024,
    hash: "file-hash",
    pasteState: PasteState.LOADED,
  };
}

describe("downloadPasteFiles availability filtering", () => {
  const sendMessageMock = vi.fn();

  beforeEach(() => {
    vi.unstubAllGlobals();
    getAvailableFileNamesMock.mockReset();
    warningMock.mockReset();
    successMock.mockReset();
    errorMock.mockReset();
    sendMessageMock.mockReset().mockResolvedValue({ success: true });
    vi.stubGlobal("chrome", {
      runtime: {
        id: "aajpcfbdbnaidaaljamjpmmjcfebhmlh",
        sendMessage: sendMessageMock,
      },
    });
  });

  it("warns without calling DOWNLOAD_FILE when metadata-only file has no stored blob", async () => {
    getAvailableFileNamesMock.mockResolvedValue([]);

    const ok = await downloadPasteFiles(
      makeFilePaste(["large.pdf"]),
      undefined,
      "Files over 1 MB are saved as metadata only",
    );

    expect(ok).toBe(false);
    expect(sendMessageMock).not.toHaveBeenCalled();
    expect(warningMock).toHaveBeenCalledWith("Files over 1 MB are saved as metadata only");
  });

  it("downloads only available files in a mixed multi-file paste", async () => {
    getAvailableFileNamesMock.mockResolvedValue(["small.txt"]);

    const ok = await downloadPasteFiles(makeFilePaste(["small.txt", "large.pdf"]));

    expect(ok).toBe(true);
    expect(sendMessageMock).toHaveBeenCalledTimes(1);
    expect(sendMessageMock).toHaveBeenCalledWith({
      type: "DOWNLOAD_FILE",
      hash: "file-hash",
      fileName: "small.txt",
    });
  });

  it("downloads all files for a partially cached multi-file cloud paste so missing R2 blobs are fetched", async () => {
    const cloudPaste: PasteData = {
      ...makeFilePaste(["cached.txt", "unfetched.txt"]),
      pasteUuid: "01950000-0000-7000-8000-000000000777",
      cloudBlobs: [
        {
          idx: 0,
          fileName: "cached.txt",
          size: 10,
          sha256: "a".repeat(64),
          kind: "file",
          chunkSize: 4 * 1024 * 1024,
          status: "downloaded",
        },
        {
          idx: 1,
          fileName: "unfetched.txt",
          size: 20,
          sha256: "b".repeat(64),
          kind: "file",
          chunkSize: 4 * 1024 * 1024,
          status: "pending",
        },
      ],
    };

    const ok = await downloadPasteFiles(cloudPaste, ["cached.txt"]);

    expect(ok).toBe(true);
    expect(sendMessageMock).toHaveBeenCalledTimes(2);
    expect(sendMessageMock).toHaveBeenNthCalledWith(1, {
      type: "DOWNLOAD_FILE",
      hash: "file-hash",
      fileName: "cached.txt",
      pasteUuid: "01950000-0000-7000-8000-000000000777",
    });
    expect(sendMessageMock).toHaveBeenNthCalledWith(2, {
      type: "DOWNLOAD_FILE",
      hash: "file-hash",
      fileName: "unfetched.txt",
      pasteUuid: "01950000-0000-7000-8000-000000000777",
    });
  });
});
