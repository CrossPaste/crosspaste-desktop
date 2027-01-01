/**
 * Offscreen document for clipboard reading.
 *
 * Uses a contenteditable div + paste event to read all clipboard formats:
 * text/plain, text/html, and image/* (as base64 data URL).
 */

import { MAX_ITEM_SIZE, MAX_OFFSCREEN_FILE_SIZE } from "@/shared/paste/limits";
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
    const result: ClipboardResult = { text: null, html: null, htmlBackgroundColor: null, rtf: null, imageDataUrl: null, files: null };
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

chrome.runtime.onMessage.addListener((message, _sender, sendResponse) => {
  if (message.type === "READ_CLIPBOARD") {
    readClipboard().then(sendResponse);
    return true;
  }
  return false;
});
