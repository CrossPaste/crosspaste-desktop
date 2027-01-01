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
}
