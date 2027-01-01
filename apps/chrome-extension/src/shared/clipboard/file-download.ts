import type { PasteData } from "@/shared/models/paste-data";
import type { FilesPasteItem, ImagesPasteItem } from "@/shared/models/paste-item";
import { NotificationManager } from "@/shared/notification/notification-manager";

/** Trigger browser downloads for a FILE or IMAGE paste item via the background service worker. */
export async function downloadPasteFiles(data: PasteData): Promise<void> {
  const item = data.pasteAppearItem ?? data.pasteCollection.pasteItems[0];
  if (!item || (item.type !== "files" && item.type !== "images")) return;
  const fileItem = item as FilesPasteItem | ImagesPasteItem;
  const hash = fileItem.hash;
  if (!hash || !fileItem.relativePathList?.length) return;

  for (const fileName of fileItem.relativePathList) {
    try {
      const result = (await chrome.runtime.sendMessage({
        type: "DOWNLOAD_FILE",
        hash,
        fileName,
      })) as { success: boolean; error?: string };
      if (result.success) {
        NotificationManager.success(`Downloading ${fileName}`);
      } else {
        NotificationManager.error(result.error ?? "Download failed");
      }
    } catch {
      NotificationManager.error("Download failed");
    }
  }
}
