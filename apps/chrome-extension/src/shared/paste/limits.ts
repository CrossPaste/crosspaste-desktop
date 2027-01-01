import { PasteTypeInt } from "@/shared/models/paste-item";

/** Maximum total byte size of a locally captured clipboard item via offscreen reader (5 MiB). */
export const MAX_ITEM_SIZE = 5 * 1024 * 1024;

/** Maximum byte size of an individual file read into memory by the offscreen clipboard reader (1 MiB). */
export const MAX_OFFSCREEN_FILE_SIZE = 1 * 1024 * 1024;

/** Maximum cloud non-file payload size (Text/URL/HTML/RTF/Color via blob 0): 2 MiB. */
export const CLOUD_MAX_NON_FILE_BYTES = 2 * 1024 * 1024;

/** Maximum cloud image size: 25 MiB (aligned with desktop `DEFAULT_MAX_IMAGE_BYTES`). */
export const CLOUD_MAX_IMAGE_BYTES = 25 * 1024 * 1024;

/** Maximum cloud file size: 100 MiB (aligned with desktop `DEFAULT_MAX_FILE_BYTES`). */
export const CLOUD_MAX_FILE_BYTES = 100 * 1024 * 1024;

/** Returns the maximum cloud item byte ceiling for a given `PasteTypeInt` code. */
export function getCloudMaxBytesForPasteType(pasteType: number): number {
  switch (pasteType) {
    case PasteTypeInt.IMAGE:
      return CLOUD_MAX_IMAGE_BYTES;
    case PasteTypeInt.FILE:
      return CLOUD_MAX_FILE_BYTES;
    default:
      return CLOUD_MAX_NON_FILE_BYTES;
  }
}

/**
 * Maximum stored byte size allowed in `PasteStore` / `PasteCard`.
 * Local offscreen captures remain bounded by `MAX_ITEM_SIZE` (5 MiB), while remote cloud
 * entries allow metadata/thumbnail storage up to the CrossPaste Cloud type ceiling (up to 100 MiB).
 */
export function getMaxStoredPasteSize(data: {
  remote?: boolean;
  pasteType: number;
}): number {
  return data.remote
    ? Math.max(MAX_ITEM_SIZE, getCloudMaxBytesForPasteType(data.pasteType))
    : MAX_ITEM_SIZE;
}
