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
});
