import { useState, useEffect, useCallback, useRef } from "react";
import type { PasteData } from "@/shared/models/paste-data";

export const PASTE_LIST_PAGE_SIZE = 30;
const PAGE_SIZE = PASTE_LIST_PAGE_SIZE;

export interface PasteSearchParams {
  query: string;
  pasteType: number | null;
}

export function computePasteReloadLimit(
  loadedCount: number,
  preserveLoadedCount: boolean,
): number {
  return preserveLoadedCount ? Math.max(PAGE_SIZE, loadedCount) : PAGE_SIZE;
}

export async function requestDeletePaste(pasteId: number): Promise<boolean> {
  try {
    const res = (await chrome.runtime.sendMessage({
      type: "DELETE_PASTE",
      pasteId,
    })) as { success?: boolean; error?: string } | undefined;
    return res?.success === true;
  } catch {
    return false;
  }
}

async function fetchPastes(
  offset: number,
  limit: number,
  params: PasteSearchParams,
): Promise<PasteData[] | null> {
  try {
    const result = (await chrome.runtime.sendMessage({
      type: "GET_PASTES",
      offset,
      limit,
      query: params.query,
      pasteType: params.pasteType,
    })) as { items?: PasteData[]; error?: string } | undefined;
    if (!result || result.error || !Array.isArray(result.items)) {
      return null;
    }
    return result.items;
  } catch {
    return null;
  }
}

/**
 * Fetches up to `totalLimit` items in bounded `PAGE_SIZE` IPC chunks so reloading
 * multiple pages of inline images never exceeds Chrome's 64 MiB message limit.
 * Returns `null` if any page fails or `isStale()` becomes true, allowing callers
 * to retain previously loaded items instead of clearing the list.
 */
export async function fetchPastesRange(
  totalLimit: number,
  params: PasteSearchParams,
  isStale?: () => boolean,
): Promise<{ items: PasteData[]; hasMore: boolean } | null> {
  const target = Math.max(PAGE_SIZE, totalLimit);
  const merged: PasteData[] = [];
  const seenIds = new Set<number>();
  let offset = 0;

  while (offset < target) {
    if (isStale?.()) return null;
    const chunkLimit = Math.min(PAGE_SIZE, target - offset);
    const page = await fetchPastes(offset, chunkLimit, params);
    if (page === null || isStale?.()) {
      return null;
    }
    for (const item of page) {
      if (item._id !== undefined) {
        if (seenIds.has(item._id)) continue;
        seenIds.add(item._id);
      }
      merged.push(item);
    }
    offset += page.length;
    if (page.length < chunkLimit) {
      return { items: merged, hasMore: false };
    }
  }

  return { items: merged, hasMore: true };
}

export function usePasteList(searchParams: PasteSearchParams) {
  const [items, setItems] = useState<PasteData[]>([]);
  const [loading, setLoading] = useState(true);
  const [hasMore, setHasMore] = useState(false);
  const offsetRef = useRef(0);
  const busyRef = useRef(false);
  const requestGenRef = useRef(0);
  const paramsRef = useRef(searchParams);
  paramsRef.current = searchParams;

  const loadMore = useCallback(async () => {
    if (busyRef.current || !hasMore) return;
    busyRef.current = true;
    setLoading(true);
    const gen = ++requestGenRef.current;

    const newItems = await fetchPastes(offsetRef.current, PAGE_SIZE, paramsRef.current);
    if (gen !== requestGenRef.current) {
      return;
    }
    if (newItems !== null) {
      setItems((prev) => {
        const seen = new Set(prev.map((i) => i._id).filter((id): id is number => id !== undefined));
        const deduped = newItems.filter((i) => i._id === undefined || !seen.has(i._id));
        return [...prev, ...deduped];
      });
      offsetRef.current += newItems.length;
      if (newItems.length < PAGE_SIZE) setHasMore(false);
    } else {
      // Pause auto-pagination on failure so IntersectionObserver does not spin
      // in an infinite retry loop while the last item stays visible; subsequent
      // PASTE_UPDATED reloads or search changes resume pagination cleanly.
      setHasMore(false);
    }

    setLoading(false);
    busyRef.current = false;
  }, [hasMore]);

  const reload = useCallback(async (preserveLoadedCount = false) => {
    busyRef.current = true;
    const gen = ++requestGenRef.current;
    const targetLimit = computePasteReloadLimit(
      offsetRef.current,
      preserveLoadedCount,
    );

    const result = await fetchPastesRange(
      targetLimit,
      paramsRef.current,
      () => gen !== requestGenRef.current,
    );
    if (gen !== requestGenRef.current) {
      return;
    }

    if (result !== null) {
      setItems(result.items);
      offsetRef.current = result.items.length;
      setHasMore(result.hasMore);
    }

    setLoading(false);
    busyRef.current = false;
  }, []);

  const removeLocal = useCallback((pasteId: number) => {
    setItems((prev) => {
      const next = prev.filter((i) => i._id !== pasteId);
      if (next.length !== prev.length) {
        offsetRef.current = Math.max(0, offsetRef.current - (prev.length - next.length));
      }
      return next;
    });
  }, []);

  const deletePaste = useCallback(
    async (pasteId: number): Promise<boolean> => {
      const deleted = await requestDeletePaste(pasteId);
      if (deleted) {
        removeLocal(pasteId);
      }
      return deleted;
    },
    [removeLocal],
  );

  // Reset items and reload when search params change so failed first-page loads
  // never retain stale items from a previous filter or mix results on retry.
  useEffect(() => {
    setItems([]);
    setLoading(true);
    offsetRef.current = 0;
    setHasMore(false);
    void reload(false);
  }, [searchParams.query, searchParams.pasteType, reload]);

  // Listen for paste notifications
  useEffect(() => {
    const listener = (message: Record<string, unknown>) => {
      if (message.type === "PASTE_UPDATED") {
        void reload(true);
      } else if (message.type === "PASTE_DELETED") {
        removeLocal(message.pasteId as number);
      }
    };
    chrome.runtime.onMessage.addListener(listener);
    return () => chrome.runtime.onMessage.removeListener(listener);
  }, [reload, removeLocal]);

  return { items, loading, hasMore, loadMore, deletePaste };
}
