/**
 * Offscreen document for clipboard reading and writing.
 *
 * Uses a contenteditable div + paste event (`document.execCommand("paste")`) to read
 * all clipboard formats (text/plain, text/html, text/rtf, image/*, files) and a one-shot
 * copy event (`document.execCommand("copy")`) to write remote clipboard items reliably
 * even when the offscreen document does not hold window focus.
 */

import type { OffscreenClipboardWritePayload } from "@/shared/cloud/clipboard-echo-guard";
import { MAX_ITEM_SIZE, MAX_OFFSCREEN_FILE_SIZE } from "@/shared/paste/limits";
import { BlobStore } from "@/shared/storage/blob-store";
import { getHtmlBackgroundColor } from "@/shared/utils/html-color";

const div = document.getElementById("clipboard-area") as HTMLDivElement;

interface ClipboardFileInfo {
  name: string;
  size: number;
  mimeType: string;
  dataUrl: string | null; // base64 content, null if file exceeds size limit
}

interface ClipboardResult {
  text: string | null;
  html: string | null;
  htmlBackgroundColor: number | null;
  rtf: string | null;
  imageDataUrl: string | null;
  files: ClipboardFileInfo[] | null;
}

function readClipboard(): Promise<ClipboardResult> {
  return new Promise((resolve) => {
    const result: ClipboardResult = {
      text: null,
      html: null,
      htmlBackgroundColor: null,
      rtf: null,
      imageDataUrl: null,
      files: null,
    };
    let settled = false;

    const settle = () => {
      if (settled) return;
      settled = true;
      div.removeEventListener("paste", handlePaste);
      div.innerHTML = "";
      resolve(result);
    };

    const handlePaste = (e: ClipboardEvent) => {
      e.preventDefault();

      const items = e.clipboardData?.items;
      if (!items || items.length === 0) {
        settle();
        return;
      }

      let pending = 0;
      const done = () => {
        if (--pending === 0) settle();
      };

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
          // Skip reading oversized images upfront to avoid unbounded memory / IPC allocation.
          if (blob && blob.size <= MAX_ITEM_SIZE) {
            pending++;
            const reader = new FileReader();
            reader.onloadend = () => {
              result.imageDataUrl = reader.result as string;
              done();
            };
            reader.readAsDataURL(blob);
          }
        } else if (item.kind === "file") {
          // Non-image file (e.g. copied from Finder)
          const file = item.getAsFile();
          if (file) {
            if (!result.files) result.files = [];
            const fileInfo: ClipboardFileInfo = {
              name: file.name,
              size: file.size,
              mimeType: file.type || "application/octet-stream",
              dataUrl: null,
            };
            result.files.push(fileInfo);
            // Read content for files under the per-file offscreen limit
            if (file.size <= MAX_OFFSCREEN_FILE_SIZE) {
              pending++;
              const reader = new FileReader();
              reader.onloadend = () => {
                fileInfo.dataUrl = reader.result as string;
                done();
              };
              reader.readAsDataURL(file);
            }
          }
        }
      }

      if (pending === 0) settle();
    };

    div.addEventListener("paste", handlePaste);
    div.focus();
    document.execCommand("paste");

    // Timeout fallback
    setTimeout(settle, 1000);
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
      sendResponse(await readClipboard());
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
