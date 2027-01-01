import type { PasteItem } from "./paste-item";

/** Matches desktop PasteState constants */
export const PasteState = {
  DELETED: -1,
  LOADING: 0,
  LOADED: 1,
} as const;

export interface PasteCollection {
  pasteItems: PasteItem[];
}

export type CloudBlobDownloadStatus =
  | "pending"
  | "downloading"
  | "downloaded"
  | "failed";

export interface PasteCloudBlobMeta {
  idx: number;
  fileName: string;
  relativePath?: string;
  size: number;
  sha256: string;
  mimeType?: string;
  kind: "payload" | "file" | "image" | "archive";
  chunkSize: number;
  status: CloudBlobDownloadStatus;
  lastError?: string;
}

export interface PasteData {
  /** Auto-increment key assigned by IndexedDB (only present when read from store) */
  _id?: number;
  id: number;
  appInstanceId: string;
  favorite: boolean;
  pasteAppearItem: PasteItem | null;
  pasteCollection: PasteCollection;
  pasteType: number;
  source: string | null;
  size: number;
  hash: string;
  pasteState: number;
  /** Local-only: timestamp when this item was received */
  receivedAt?: number;
  /** Canonical UUID v7 item identity shared with CrossPaste Cloud (`itemId`) */
  pasteUuid?: string;
  /** Cloud `deviceId` of the device that originated this item */
  originDeviceId?: string;
  /** Origin device `appInstanceId` (mirrors `appInstanceId` for local/remote records) */
  originAppInstanceId?: string;
  /** Monotonic per-account CrossPaste Cloud sequence number */
  cloudSeq?: number;
  /** True when received from another device via CrossPaste Cloud; false for local captures */
  remote?: boolean;
  /** Monotonic in-place edit revision counter */
  contentRevision?: number;
  /** Inline base64 data URL preview for cloud images before full original is downloaded */
  thumbnailDataUrl?: string;
  /** Cloud account ID owning this synced item (guards cross-account blob operations) */
  cloudAccountId?: string;
  /** Cloud content key ID used to encrypt this item (used for on-demand R2 blob decryption) */
  cloudKeyId?: string;
  /** Cloud R2 blob descriptors and per-blob local download status */
  cloudBlobs?: PasteCloudBlobMeta[];
}
