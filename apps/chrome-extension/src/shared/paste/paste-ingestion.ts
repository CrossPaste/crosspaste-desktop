import { PasteStore } from "@/shared/storage/paste-store";
import { BlobStore } from "@/shared/storage/blob-store";
import type { PasteData } from "@/shared/models/paste-data";

/**
 * Unified paste ingestion: store, persist blobs (only after acceptance),
 * deduplicate, evict, garbage-collect unreferenced blobs, and broadcast.
 * Both local clipboard capture and remote cloud sync items flow through here.
 *
 * Returns the new internal ID if stored, or null if rejected.
 */
export async function ingestPaste(
  pasteData: PasteData,
  broadcastToSidePanel: (message: unknown) => void,
  storeBlobs?: () => Promise<void>,
): Promise<number | null> {
  const newId = await PasteStore.createPasteData(pasteData);
  if (newId === null) return null;

  if (storeBlobs) {
    try {
      await storeBlobs();
    } catch (err) {
      await PasteStore.deleteById(newId).catch(() => {});
      throw err;
    }
  }

  const deletedCandidates = await PasteStore.markDeleteSameHash(newId, pasteData.hash);
  const evictedCandidates = await PasteStore.evictOverLimit();
  const unreferenced = await PasteStore.filterUnreferencedBlobHashes([
    ...deletedCandidates,
    ...evictedCandidates,
  ]);
  for (const h of unreferenced) {
    await BlobStore.deleteForPaste(h);
  }

  broadcastToSidePanel({ type: "PASTE_UPDATED" });
  return newId;
}
