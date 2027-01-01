import { CrossPasteWebService } from "./cross-paste-web-service";

/**
 * Browser-safe URL opening helpers for the Chrome extension UI.
 */

/** Open [url] in a new browser tab. */
export function openUrlInBrowser(url: string): void {
  if (chrome?.tabs?.create) {
    void chrome.tabs.create({ url }).catch(() => {
      window.open(url, "_blank", "noopener");
    });
  } else {
    window.open(url, "_blank", "noopener");
  }
}

/** Open the localized CrossPaste website — [path] is appended after the locale segment. */
export async function openCrossPasteWebInBrowser(path = ""): Promise<void> {
  const url = await CrossPasteWebService.getLocalizedUrl(path);
  openUrlInBrowser(url);
}
