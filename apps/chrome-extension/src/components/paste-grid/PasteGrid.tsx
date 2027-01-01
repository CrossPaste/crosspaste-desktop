import { useState, useRef, useCallback, useEffect, useId, useMemo } from "react";
import { CloudNoticeBanner } from "@/components/cloud/CloudNoticeBanner";
import { ConfirmDialog } from "@/components/common/ConfirmDialog";
import { usePasteList } from "@/shared/hooks/use-paste-list";
import { useCloudState } from "@/shared/hooks/use-cloud-state";
import { PasteCard } from "./PasteCard";
import { PasteDetailView } from "./PasteDetailView";
import { EmptyState } from "./EmptyState";
import { useCopyWithNotification } from "@/shared/hooks/use-copy-with-notification";
import { downloadPasteFiles } from "@/shared/clipboard/file-download";
import { isCloudDeletablePaste } from "@/shared/cloud";
import type { PasteData } from "@/shared/models/paste-data";
import { PasteTypeInt } from "@/shared/models/paste-item";
import { useI18n } from "@/shared/i18n/use-i18n";
import { NotificationManager } from "@/shared/notification/notification-manager";

/** Each entry maps to an i18n key; null value = "all types" */
const TYPE_OPTIONS: ReadonlyArray<{ value: number | null; i18nKey: string }> = [
  { value: null, i18nKey: "all_types" },
  { value: PasteTypeInt.TEXT, i18nKey: "text" },
  { value: PasteTypeInt.URL, i18nKey: "link" },
  { value: PasteTypeInt.HTML, i18nKey: "html" },
  { value: PasteTypeInt.RTF, i18nKey: "rtf" },
  { value: PasteTypeInt.IMAGE, i18nKey: "image" },
  { value: PasteTypeInt.FILE, i18nKey: "file" },
  { value: PasteTypeInt.COLOR, i18nKey: "color" },
];

export function PasteGrid() {
  const t = useI18n();
  const { session, lastNotice, dismissNotice } = useCloudState();
  const searchInputId = useId();
  const [searchQuery, setSearchQuery] = useState("");
  const [selectedType, setSelectedType] = useState<number | null>(null);
  const [debouncedQuery, setDebouncedQuery] = useState("");
  const [typeDropdownOpen, setTypeDropdownOpen] = useState(false);
  const [pendingDeleteItem, setPendingDeleteItem] = useState<PasteData | null>(
    null,
  );
  const [deleting, setDeleting] = useState(false);
  const dropdownRef = useRef<HTMLDivElement>(null);

  // Debounce search input
  useEffect(() => {
    const timer = setTimeout(() => setDebouncedQuery(searchQuery), 300);
    return () => clearTimeout(timer);
  }, [searchQuery]);

  // Close dropdown on outside click or Escape
  useEffect(() => {
    if (!typeDropdownOpen) return;
    const handleMouseDown = (e: MouseEvent) => {
      if (
        dropdownRef.current &&
        !dropdownRef.current.contains(e.target as Node)
      ) {
        setTypeDropdownOpen(false);
      }
    };
    const handleKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") setTypeDropdownOpen(false);
    };
    document.addEventListener("mousedown", handleMouseDown);
    document.addEventListener("keydown", handleKeyDown);
    return () => {
      document.removeEventListener("mousedown", handleMouseDown);
      document.removeEventListener("keydown", handleKeyDown);
    };
  }, [typeDropdownOpen]);

  const searchParams = useMemo(
    () => ({ query: debouncedQuery, pasteType: selectedType }),
    [debouncedQuery, selectedType],
  );

  const { items, loading, hasMore, loadMore, deletePaste } =
    usePasteList(searchParams);
  const [selectedId, setSelectedId] = useState<number | null>(null);
  const [selectedFallback, setSelectedFallback] = useState<PasteData | null>(
    null,
  );
  const observer = useRef<IntersectionObserver | null>(null);

  const copyItem = useCopyWithNotification();

  const liveSelectedItem =
    selectedId !== null ? items.find((i) => i._id === selectedId) ?? null : null;

  // Keep fallback snapshot synchronized with live items while the item is in the loaded window.
  useEffect(() => {
    if (liveSelectedItem) {
      setSelectedFallback(liveSelectedItem);
    }
  }, [liveSelectedItem]);

  // Close PasteDetailView immediately on explicit PASTE_DELETED, or refresh by ID if the
  // selected item shifted past the currently loaded pagination window during PASTE_UPDATED.
  useEffect(() => {
    if (selectedId === null) return;
    let active = true;
    let reqSeq = 0;

    const refreshSelectedById = async () => {
      const seq = ++reqSeq;
      try {
        const res = (await chrome.runtime.sendMessage({
          type: "GET_PASTE_BY_ID",
          pasteId: selectedId,
        })) as { item?: PasteData | null } | undefined;
        if (!active || seq !== reqSeq || !res || !("item" in res)) return;
        if (res.item) {
          setSelectedFallback(res.item);
        } else {
          setSelectedId(null);
          setSelectedFallback(null);
        }
      } catch {
        // Ignore transient messaging error; keep detail view open.
      }
    };

    const listener = (message: Record<string, unknown>) => {
      if (!active || !message || typeof message !== "object") return;
      if (message.type === "PASTE_DELETED" && message.pasteId === selectedId) {
        setSelectedId(null);
        setSelectedFallback(null);
        setPendingDeleteItem((prev) =>
          prev?._id === selectedId ? null : prev,
        );
      } else if (message.type === "PASTE_UPDATED") {
        void refreshSelectedById();
      }
    };

    chrome.runtime.onMessage.addListener(listener);
    return () => {
      active = false;
      chrome.runtime.onMessage.removeListener(listener);
    };
  }, [selectedId]);

  const lastItemRef = useCallback(
    (node: HTMLDivElement | null) => {
      if (loading) return;
      if (observer.current) observer.current.disconnect();

      observer.current = new IntersectionObserver((entries) => {
        if (entries[0].isIntersecting && hasMore) {
          void loadMore();
        }
      });

      if (node) observer.current.observe(node);
    },
    [loading, hasMore, loadMore],
  );

  const requestDelete = useCallback(
    (item: PasteData) => {
      if (!item._id) return;
      if (isCloudDeletablePaste(item, session)) {
        setPendingDeleteItem(item);
        return;
      }
      const targetId = item._id;
      void (async () => {
        const deleted = await deletePaste(targetId);
        if (deleted) {
          setSelectedId((prev) => (prev === targetId ? null : prev));
          setSelectedFallback((prev) => (prev?._id === targetId ? null : prev));
        } else {
          NotificationManager.error(t("cloud_delete_failed"));
        }
      })();
    },
    [session, deletePaste, t],
  );

  const confirmCloudDelete = useCallback(async () => {
    const target = pendingDeleteItem;
    if (!target?._id || deleting) return;
    setDeleting(true);
    const deleted = await deletePaste(target._id);
    setDeleting(false);
    setPendingDeleteItem(null);
    if (deleted) {
      setSelectedId((prev) => (prev === target._id ? null : prev));
      setSelectedFallback((prev) => (prev?._id === target._id ? null : prev));
      NotificationManager.info(t("cloud_delete_synced_notice"));
    } else {
      NotificationManager.error(t("cloud_delete_failed"));
    }
  }, [pendingDeleteItem, deleting, deletePaste, t]);

  const selectedItem =
    selectedId !== null
      ? liveSelectedItem ??
        (selectedFallback?._id === selectedId ? selectedFallback : null)
      : null;

  const deleteConfirmDialog = (
    <ConfirmDialog
      open={pendingDeleteItem !== null}
      title={t("cloud_delete_confirm_title")}
      description={t("cloud_delete_confirm_desc")}
      confirmLabel={t("delete")}
      cancelLabel={t("cancel")}
      tone="danger"
      busy={deleting}
      onCancel={() => {
        if (!deleting) setPendingDeleteItem(null);
      }}
      onConfirm={() => void confirmCloudDelete()}
    />
  );

  if (selectedItem) {
    return (
      <>
        <PasteDetailView
          data={selectedItem}
          onBack={() => {
            setSelectedId(null);
            setSelectedFallback(null);
          }}
          onCopy={() => void copyItem(selectedItem)}
          onDownload={(availableFiles) =>
            void downloadPasteFiles(selectedItem, availableFiles, {
              unavailable: t("file_content_not_saved"),
              downloading: (name) => t("cloud_file_download_started", name),
              failed: t("cloud_file_download_failed"),
            })
          }
          onDelete={
            selectedItem._id ? () => requestDelete(selectedItem) : undefined
          }
        />
        {deleteConfirmDialog}
      </>
    );
  }

  const isFiltering = debouncedQuery || selectedType !== null;
  const selectedTypeOption =
    TYPE_OPTIONS.find((opt) => opt.value === selectedType) ?? TYPE_OPTIONS[0];
  const selectedTypeLabel = t(selectedTypeOption.i18nKey);

  return (
    <div className="flex flex-col h-full">
      <CloudNoticeBanner
        notice={lastNotice}
        onDismiss={() => void dismissNotice()}
        compact
      />

      {/* Search & filter bar */}
      <search className="flex items-center gap-2 px-2 pt-2 pb-1">
        <div className="flex-1 relative">
          <svg
            aria-hidden="true"
            className="absolute start-2.5 top-1/2 -translate-y-1/2 w-4 h-4 text-m3-on-surface-variant"
            viewBox="0 0 24 24"
            fill="none"
            stroke="currentColor"
            strokeWidth="2"
            strokeLinecap="round"
            strokeLinejoin="round"
          >
            <circle cx="11" cy="11" r="8" />
            <path d="m21 21-4.3-4.3" />
          </svg>
          <input
            id={searchInputId}
            name="clipboard_search"
            type="search"
            value={searchQuery}
            onChange={(e) => setSearchQuery(e.target.value)}
            placeholder={t("search_clipboard")}
            aria-label={t("search_clipboard")}
            className="w-full h-8 ps-8 pe-8 text-sm rounded-lg
              bg-m3-surface-container text-m3-on-surface
              placeholder:text-m3-on-surface-variant/60
              border border-m3-outline-variant
              focus:outline-none focus:border-m3-primary
              transition-colors"
          />
          {searchQuery && (
            <button
              type="button"
              onClick={() => setSearchQuery("")}
              aria-label={t("close")}
              className="absolute end-1.5 top-1/2 -translate-y-1/2 flex items-center justify-center w-6 h-6
                text-m3-on-surface-variant hover:text-m3-on-surface
                transition-colors"
            >
              <svg
                aria-hidden="true"
                className="w-3.5 h-3.5"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="2"
              >
                <path d="M18 6 6 18M6 6l12 12" />
              </svg>
            </button>
          )}
        </div>

        {/* Type filter dropdown */}
        <div className="relative" ref={dropdownRef}>
          <button
            type="button"
            aria-expanded={typeDropdownOpen}
            aria-haspopup="listbox"
            onClick={() => setTypeDropdownOpen(!typeDropdownOpen)}
            className={`h-8 px-3 text-xs font-medium rounded-lg border
              transition-colors flex items-center gap-1.5 whitespace-nowrap
              ${
                selectedType !== null
                  ? "bg-m3-primary text-m3-on-primary border-m3-primary"
                  : "bg-m3-surface-container text-m3-on-surface-variant border-m3-outline-variant hover:border-m3-primary"
              }`}
          >
            {selectedTypeLabel}
            <svg
              aria-hidden="true"
              className="w-3 h-3"
              viewBox="0 0 24 24"
              fill="none"
              stroke="currentColor"
              strokeWidth="2.5"
            >
              <path d="m6 9 6 6 6-6" />
            </svg>
          </button>

          {typeDropdownOpen && (
            <div
              role="listbox"
              className="absolute end-0 top-full mt-1 z-50
                bg-m3-surface-bright rounded-xl shadow-lg border border-m3-outline-variant
                py-1 min-w-[128px]"
            >
              {TYPE_OPTIONS.map((opt) => (
                <button
                  key={opt.i18nKey}
                  type="button"
                  role="option"
                  aria-selected={opt.value === selectedType}
                  onClick={() => {
                    setSelectedType(opt.value);
                    setTypeDropdownOpen(false);
                  }}
                  className={`w-full text-left px-3 py-1.5 text-xs transition-colors
                    ${
                      opt.value === selectedType
                        ? "bg-m3-primary-container text-m3-on-primary-container font-medium"
                        : "text-m3-on-surface hover:bg-m3-surface-container"
                    }`}
                >
                  {t(opt.i18nKey)}
                </button>
              ))}
            </div>
          )}
        </div>
      </search>

      {/* Grid */}
      {!loading && items.length === 0 ? (
        isFiltering ? (
          <div className="flex-1 flex items-center justify-center">
            <p className="text-sm text-m3-on-surface-variant">
              {t("no_matching_items")}
            </p>
          </div>
        ) : (
          <EmptyState />
        )
      ) : (
        <div
          className="flex-1 overflow-y-auto p-2 grid gap-2"
          style={{
            gridTemplateColumns: "repeat(auto-fill, minmax(150px, 1fr))",
            alignContent: "start",
          }}
        >
          {items.map((item, index) => (
            <div
              key={item._id ?? item.hash}
              ref={index === items.length - 1 ? lastItemRef : undefined}
            >
              <PasteCard
                data={item}
                onClick={() => {
                  setSelectedId(item._id ?? null);
                  setSelectedFallback(item);
                }}
                onDelete={item._id ? () => requestDelete(item) : undefined}
              />
            </div>
          ))}
          {loading && (
            <div className="col-span-full flex justify-center py-4">
              <div className="w-5 h-5 border-2 border-m3-primary border-t-transparent rounded-full animate-spin" />
            </div>
          )}
        </div>
      )}

      {deleteConfirmDialog}
    </div>
  );
}
