import type { PasteData } from "@/shared/models/paste-data";
import type { FilesPasteItem, ImagesPasteItem } from "@/shared/models/paste-item";
import { NotificationManager } from "@/shared/notification/notification-manager";
import { BlobStore } from "@/shared/storage/blob-store";

export interface DownloadPasteMessages {
  readonly unavailable?: string;
  readonly downloading?: (fileName: string) => string;
  readonly failed?: string;
}

/**
 * Trigger browser downloads for stored FILE or IMAGE blobs via the background
 * service worker. When `availableFileNames` is omitted, checks `BlobStore`
 * first so metadata-only entries never trigger doomed `File not found` errors.
 */
export async function downloadPasteFiles(
  data: PasteData,
  availableFileNames?: readonly string[],
  unavailableOrMessages: string | DownloadPasteMessages = "File content not saved locally",
): Promise<boolean> {
  const messages: DownloadPasteMessages =
    typeof unavailableOrMessages === "string"
      ? { unavailable: unavailableOrMessages }
      : unavailableOrMessages;
  const unavailableMessage =
    messages.unavailable ?? "File content not saved locally";
  const formatDownloading =
    messages.downloading ?? ((name: string) => `Downloading ${name}`);
  const failedMessage = messages.failed ?? "Download failed";

  const item = data.pasteAppearItem ?? data.pasteCollection.pasteItems[0];
  if (!item || (item.type !== "files" && item.type !== "images")) return false;
  const fileItem = item as FilesPasteItem | ImagesPasteItem;
  const hash = fileItem.hash;
  const allNames = fileItem.relativePathList ?? [];
  if (!hash || allNames.length === 0) return false;

  const hasCloudBlobs =
    Boolean(data.pasteUuid) &&
    (data.cloudBlobs?.some((b) => b.kind !== "payload") ?? false);

  let targetNames: string[];
  if (hasCloudBlobs) {
    targetNames = [...allNames];
  } else if (availableFileNames !== undefined && availableFileNames.length > 0) {
    targetNames = [...availableFileNames];
  } else if (availableFileNames !== undefined) {
    targetNames = [];
  } else if (chrome?.runtime?.id === "marketing-mode") {
    targetNames = [...allNames];
  } else {
    const storedSet = new Set(await BlobStore.getAvailableFileNames(hash));
    targetNames = allNames.filter((name) => storedSet.has(name));
  }

  if (targetNames.length === 0) {
    NotificationManager.warning(unavailableMessage);
    return false;
  }

  let anyDownloaded = false;
  for (const fileName of targetNames) {
    try {
      const result = (await chrome.runtime.sendMessage({
        type: "DOWNLOAD_FILE",
        hash,
        fileName,
        ...(data.pasteUuid ? { pasteUuid: data.pasteUuid } : {}),
      })) as { success: boolean; error?: string };
      if (result.success) {
        anyDownloaded = true;
        NotificationManager.success(formatDownloading(fileName));
      } else {
        NotificationManager.error(result.error || failedMessage);
      }
    } catch {
      NotificationManager.error(failedMessage);
    }
  }
  return anyDownloaded;
}
