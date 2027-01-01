import { useEffect, useState } from "react";
import type { PasteData } from "@/shared/models/paste-data";
import { PasteType } from "@/shared/models/paste-item";
import type { FilesPasteItem, ImagesPasteItem } from "@/shared/models/paste-item";
import { BlobStore } from "@/shared/storage/blob-store";
import { ensureBlobReadyBridge } from "./use-blob-data";

export interface AvailableFilesState {
  /** File names whose binary content is present in local BlobStore. */
  availableFiles: string[];
  /** True once IndexedDB availability check has completed. */
  checked: boolean;
}

/**
 * Inspects which file names of a FILE/IMAGE paste actually have stored binary
 * content in `BlobStore`. Metadata-only files (e.g. > 1 MiB files skipped by
 * the offscreen reader) resolve to `availableFiles: []`.
 */
export function useAvailableFiles(data: PasteData): AvailableFilesState {
  const item = data.pasteAppearItem ?? data.pasteCollection.pasteItems[0];
  const isFileOrImage =
    item?.type === PasteType.FILE || item?.type === PasteType.IMAGE;
  const fileItem = isFileOrImage
    ? (item as FilesPasteItem | ImagesPasteItem)
    : null;
  const hash = fileItem?.hash;
  const relativePathKey = fileItem?.relativePathList?.join("\0") ?? "";
  const cloudBlobStatusKey =
    data.cloudBlobs?.map((b) => `${b.idx}:${b.status}`).join(",") ?? "";

  const [state, setState] = useState<AvailableFilesState>({
    availableFiles: [],
    checked: !isFileOrImage,
  });

  useEffect(() => {
    ensureBlobReadyBridge();
  }, []);

  useEffect(() => {
    if (!fileItem || !hash) {
      setState({ availableFiles: [], checked: true });
      return;
    }

    const expectedNames = fileItem.relativePathList ?? [];
    if (expectedNames.length === 0) {
      setState({ availableFiles: [], checked: true });
      return;
    }

    if (chrome?.runtime?.id === "marketing-mode") {
      const cloudMedia = (data.cloudBlobs ?? []).filter(
        (b) => b.kind !== "payload",
      );
      if (cloudMedia.length > 0) {
        const downloadedNames = new Set(
          cloudMedia
            .filter((b) => b.status === "downloaded")
            .map((b) => b.relativePath || b.fileName),
        );
        setState({
          availableFiles: expectedNames.filter((name) =>
            downloadedNames.has(name),
          ),
          checked: true,
        });
      } else {
        setState({ availableFiles: expectedNames, checked: true });
      }
      return;
    }

    let cancelled = false;
    const load = async () => {
      try {
        const storedNames = new Set(await BlobStore.getAvailableFileNames(hash));
        const available = expectedNames.filter((name) => storedNames.has(name));
        if (!cancelled) {
          setState({ availableFiles: available, checked: true });
        }
      } catch {
        if (!cancelled) {
          setState({ availableFiles: [], checked: true });
        }
      }
    };

    void load();
    const unsubscribe = BlobStore.subscribe(hash, () => {
      void load();
    });
    return () => {
      cancelled = true;
      unsubscribe();
    };
  }, [hash, relativePathKey, cloudBlobStatusKey, isFileOrImage]);

  return state;
}
