/**
 * Offscreen document for clipboard reading and writing.
 *
 * Uses a contenteditable div + paste event (`document.execCommand("paste")`) to read
 * all clipboard formats (text/plain, text/html, text/rtf, image/*, files) and a one-shot
 * copy event (`document.execCommand("copy")`) to write remote clipboard items reliably
 * even when the offscreen document does not hold window focus.
 */

import type { OffscreenClipboardWritePayload } from "@/shared/cloud/clipboard-echo-guard";
import {
  MAX_IPC_INLINE_BYTES,
  beginClipboardStagingBatch,
  planClipboardFileReads,
  stageLargeClipboardFile,
  stageLargeClipboardImage,
} from "@/shared/paste/clipboard-staging";
import {
  CLOUD_MAX_IMAGE_BYTES,
  MAX_OFFSCREEN_FILE_SIZE,
} from "@/shared/paste/limits";
import { PasteTypeInt } from "@/shared/models/paste-item";
import type {
  ClipboardFileInfo,
  ClipboardResult,
} from "@/shared/paste/paste-collector";
import { BlobStore } from "@/shared/storage/blob-store";
import { getHtmlBackgroundColor } from "@/shared/utils/html-color";

const div = document.getElementById("clipboard-area") as HTMLDivElement;

const SMALL_CLIPBOARD_TIMEOUT_MS = 1_000;
const STAGED_CLIPBOARD_TIMEOUT_MS = 15_000;

function readClipboard(options?: { forceStage?: boolean }): Promise<ClipboardResult> {
  return new Promise((resolve) => {
    const result: ClipboardResult = {
      text: null,
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      stagedImage: null,
      files: null,
      oversizedMedia: null,
    };
    let settled = false;
    let timeoutHandle: ReturnType<typeof setTimeout> | null = null;
    const forceStage = options?.forceStage === true;
    const stagingBatch = beginClipboardStagingBatch();

    const settle = (completedCleanly: boolean) => {
      if (settled) return;
      settled = true;
      if (timeoutHandle !== null) {
        clearTimeout(timeoutHandle);
        timeoutHandle = null;
      }
      div.removeEventListener("paste", handlePaste);
      div.innerHTML = "";
      if (completedCleanly) {
        stagingBatch.commit();
      }
      resolve(result);
    };

    const handlePaste = (e: ClipboardEvent) => {
      e.preventDefault();

      const items = e.clipboardData?.items;
      if (!items || items.length === 0) {
        settle(true);
        return;
      }

      let pending = 0;
      let hasStagedMedia = false;
      const done = () => {
        if (--pending === 0) settle(true);
      };

      // Pre-extract all File/Blob handles synchronously before the paste event exits,
      // and enforce cumulative byte & IPC caps before reading payload bytes into memory.
      const extractedFiles: File[] = [];
      let extractedImage: File | null = null;

      for (const item of items) {
        if (item.type === "text/plain") {
          pending++;
          item.getAsString((s) => {
            result.text = s;
            done();
          });
        } else if (item.type === "text/html") {
          pending++;
          item.getAsString((s) => {
            result.html = s;
            result.htmlBackgroundColor = getHtmlBackgroundColor(s);
            done();
          });
        } else if (item.type === "text/rtf") {
          pending++;
          item.getAsString((s) => {
            result.rtf = s;
            done();
          });
        } else if (item.type.startsWith("image/")) {
          const blob = item.getAsFile();
          if (blob && !extractedImage) {
            extractedImage = blob;
          }
        } else if (item.kind === "file") {
          const file = item.getAsFile();
          if (file) {
            extractedFiles.push(file);
          }
        }
      }

      let remainingInlineBudget = MAX_IPC_INLINE_BYTES;

      if (extractedImage) {
        const blob = extractedImage;
        if (
          blob.size <= MAX_OFFSCREEN_FILE_SIZE &&
          blob.size <= remainingInlineBudget
        ) {
          remainingInlineBudget -= blob.size;
          pending++;
          const reader = new FileReader();
          reader.onloadend = () => {
            result.imageDataUrl = reader.result as string;
            done();
          };
          reader.readAsDataURL(blob);
        } else if (blob.size <= CLOUD_MAX_IMAGE_BYTES) {
          hasStagedMedia = true;
          pending++;
          void stageLargeClipboardImage(blob, "clipboard-image.png", {
            forceStage,
            batch: stagingBatch,
            isCancelled: () => settled,
          })
            .then((staged) => {
              if (!settled && staged) {
                result.stagedImage = {
                  name: "clipboard-image.png",
                  size: blob.size,
                  mimeType: blob.type || "image/png",
                  contentHash: staged.contentHash,
                  ...(staged.stagedBlobId
                    ? { stagedBlobId: staged.stagedBlobId }
                    : {}),
                  ...(staged.reusedCachedHash ? { reusedCachedHash: true } : {}),
                };
              }
            })
            .catch(() => {})
            .finally(done);
        } else {
          // Exceeds 25 MiB image cap: record lightweight metadata without reading bytes
          // (omit lastModified since Chromium assigns Date.now() per paste event).
          const imageName = blob.name || "clipboard-image.png";
          const imageMime = blob.type || "image/png";
          result.oversizedMedia = {
            pasteType: PasteTypeInt.IMAGE,
            actualBytes: blob.size,
            maxBytes: CLOUD_MAX_IMAGE_BYTES,
            fingerprint: `oversize:img:${imageName}:${imageMime}:${blob.size}`,
          };
        }
      }

      if (extractedFiles.length > 0) {
        result.files = [];
        const fileReadModes = planClipboardFileReads(
          extractedFiles,
          remainingInlineBudget,
        );
        for (let i = 0; i < extractedFiles.length; i++) {
          const file = extractedFiles[i];
          const mode = fileReadModes[i];
          const fileInfo: ClipboardFileInfo = {
            name: file.name,
            size: file.size,
            mimeType: file.type || "application/octet-stream",
            dataUrl: null,
          };
          result.files.push(fileInfo);
          if (mode === "inline") {
            pending++;
            const reader = new FileReader();
            reader.onloadend = () => {
              fileInfo.dataUrl = reader.result as string;
              done();
            };
            reader.readAsDataURL(file);
          } else if (mode === "stage") {
            hasStagedMedia = true;
            pending++;
            void stageLargeClipboardFile(file, {
              forceStage,
              batch: stagingBatch,
              isCancelled: () => settled,
            })
              .then((staged) => {
                if (!settled && staged) {
                  fileInfo.contentHash = staged.contentHash;
                  if (staged.stagedBlobId) {
                    fileInfo.stagedBlobId = staged.stagedBlobId;
                  }
                  if (staged.reusedCachedHash) {
                    fileInfo.reusedCachedHash = true;
                  }
                }
              })
              .catch(() => {})
              .finally(done);
          }
        }
      }

      if (hasStagedMedia && timeoutHandle !== null) {
        clearTimeout(timeoutHandle);
        timeoutHandle = setTimeout(() => settle(false), STAGED_CLIPBOARD_TIMEOUT_MS);
      }

      if (pending === 0) settle(true);
    };

    div.addEventListener("paste", handlePaste);
    timeoutHandle = setTimeout(() => settle(false), SMALL_CLIPBOARD_TIMEOUT_MS);
    div.focus();
    document.execCommand("paste");
  });
}

async function writeClipboard(
  payload: OffscreenClipboardWritePayload,
): Promise<{ success: boolean; error?: string }> {
  // Image writes require ClipboardItem via Async Clipboard API when permitted.
  if (payload.imageDataUrl && !payload.text && !payload.html && !payload.rtf) {
    try {
      const res = await fetch(payload.imageDataUrl);
      const blob = await res.blob();
      await navigator.clipboard.write([
        new ClipboardItem({ [blob.type || "image/png"]: blob }),
      ]);
      return { success: true };
    } catch (err) {
      return {
        success: false,
        error: err instanceof Error ? err.message : String(err),
      };
    }
  }

  // Text / URL / HTML / RTF / Color writes use a one-shot copy listener with execCommand("copy"),
  // which succeeds in unfocused MV3 offscreen documents granted `clipboardWrite`.
  let wrote = false;
  const handleCopy = (e: ClipboardEvent) => {
    e.preventDefault();
    const dt = e.clipboardData;
    if (!dt) return;
    if (payload.text !== null) {
      dt.setData("text/plain", payload.text);
      wrote = true;
    }
    if (payload.html !== null) {
      dt.setData("text/html", payload.html);
      wrote = true;
    }
    if (payload.rtf !== null) {
      dt.setData("text/rtf", payload.rtf);
      wrote = true;
    }
  };

  document.addEventListener("copy", handleCopy, true);
  try {
    div.textContent = payload.text ?? " ";
    div.focus();
    const range = document.createRange();
    range.selectNodeContents(div);
    const selection = window.getSelection();
    selection?.removeAllRanges();
    selection?.addRange(range);
    const ok = document.execCommand("copy");
    selection?.removeAllRanges();
    div.textContent = "";
    return { success: ok && wrote };
  } catch (err) {
    return {
      success: false,
      error: err instanceof Error ? err.message : String(err),
    };
  } finally {
    document.removeEventListener("copy", handleCopy, true);
  }
}

chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
  if (message.type === "READ_CLIPBOARD") {
    void (async () => {
      sendResponse(
        await readClipboard({ forceStage: message.forceStage === true }),
      );
    })();
    return true;
  }
  if (message.type === "WRITE_CLIPBOARD") {
    void (async () => {
      const payload = message.payload as OffscreenClipboardWritePayload | undefined;
      if (!payload) {
        sendResponse({ success: false, error: "Missing clipboard payload" });
        return;
      }
      sendResponse(await writeClipboard(payload));
    })();
    return true;
  }
  if (message.type === "CREATE_BLOB_URL_FROM_STORE") {
    void (async () => {
      try {
        const hash = typeof message.hash === "string" ? message.hash : "";
        const fileName = typeof message.fileName === "string" ? message.fileName : "";
        const mimeType =
          typeof message.mimeType === "string" && message.mimeType.length > 0
            ? message.mimeType
            : "application/octet-stream";
        const buf = await BlobStore.get(hash, fileName);
        if (!buf) {
          sendResponse({ url: null, error: "Blob not found" });
          return;
        }
        const url = URL.createObjectURL(new Blob([buf], { type: mimeType }));
        sendResponse({ url });
      } catch (err) {
        sendResponse({
          url: null,
          error: err instanceof Error ? err.message : String(err),
        });
      }
    })();
    return true;
  }
  if (message.type === "REVOKE_BLOB_URL") {
    if (typeof message.url === "string" && message.url.startsWith("blob:")) {
      URL.revokeObjectURL(message.url);
    }
    sendResponse({ ok: true });
    return false;
  }
  return false;
});
