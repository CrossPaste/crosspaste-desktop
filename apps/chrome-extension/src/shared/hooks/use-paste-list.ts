import { useState, useEffect, useCallback, useRef } from "react";
import type { PasteData } from "@/shared/models/paste-data";

const PAGE_SIZE = 30;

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

interface SearchParams {
  query: string;
  pasteType: number | null;
}

async function fetchPastes(
  offset: number,
  limit: number,
  params: SearchParams,
): Promise<PasteData[]> {
  try {
    const result = (await chrome.runtime.sendMessage({
      type: "GET_PASTES",
      offset,
      limit,
      query: params.query,
      pasteType: params.pasteType,
    })) as { items: PasteData[] };
    return result.items ?? [];
  } catch {
    return [];
  }
}

export function usePasteList(searchParams: SearchParams) {
  const [items, setItems] = useState<PasteData[]>([]);
  const [loading, setLoading] = useState(true);
  const [hasMore, setHasMore] = useState(true);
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
    setItems((prev) => [...prev, ...newItems]);
    offsetRef.current += newItems.length;
    if (newItems.length < PAGE_SIZE) setHasMore(false);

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

    const newItems = await fetchPastes(0, targetLimit, paramsRef.current);
    if (gen !== requestGenRef.current) {
      return;
    }

    setItems(newItems);
    offsetRef.current = newItems.length;
    setHasMore(newItems.length >= targetLimit);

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

  // Reload when search params change
  useEffect(() => {
    setLoading(true);
    offsetRef.current = 0;
    setHasMore(true);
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
