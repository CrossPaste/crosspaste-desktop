import { useState, useCallback, useEffect, useRef } from "react";
import {
  Check,
  Cloud,
  Copy,
  Download,
  Loader2,
  RotateCcw,
  Trash2,
} from "lucide-react";
import type { PasteCloudBlobMeta, PasteData } from "@/shared/models/paste-data";
import {
  PasteType,
  PasteTypeInt,
  PASTE_TYPE_FROM_INT,
  PASTE_TYPE_I18N_KEYS,
} from "@/shared/models/paste-item";
import { useI18n, useLanguageSettings } from "@/shared/i18n/use-i18n";
import type {
  PasteItem,
  TextPasteItem,
  UrlPasteItem,
  HtmlPasteItem,
  FilesPasteItem,
  ImagesPasteItem,
  ColorPasteItem,
  RtfPasteItem,
} from "@/shared/models/paste-item";
import { argbToHex, argbToRgba } from "@/shared/utils/color";
import { formatSize } from "@/shared/utils/format";
import { relativeTime } from "@/shared/utils/date";
import { isDarkColor } from "@/shared/utils/html-color";
import { NotificationManager } from "@/shared/notification/notification-manager";
import { useImageUrl } from "@/shared/hooks/use-image-url";
import { useAvailableFiles } from "@/shared/hooks/use-available-files";
import { useCopyWithNotification } from "@/shared/hooks/use-copy-with-notification";
import { blobProgressKey, useCloudState } from "@/shared/hooks/use-cloud-state";
import { canCopyPasteData } from "@/shared/clipboard/clipboard-writer";
import { downloadPasteFiles } from "@/shared/clipboard/file-download";
import { resolvePasteOrigin, type CloudBlobDownloadProgress } from "@/shared/cloud";
import { getMaxStoredPasteSize } from "@/shared/paste/limits";
import {
  applyImageDragData,
  getDragText,
  setRoundedDragImage,
} from "@/shared/paste/paste-drag";
import { PlatformInlineIcon } from "@/components/devices/PlatformIcon";

interface Props {
  data: PasteData;
  onClick?: () => void;
  onDelete?: () => void;
}

// ─── Type Badge Colors ──────────────────────────────────────────────────

const TYPE_BADGE: Record<number, { bg: string; text: string }> = {
  0: { bg: "bg-m3-primary-container", text: "text-m3-on-primary-container" },
  1: { bg: "bg-m3-success-container", text: "text-m3-success" },
  2: { bg: "bg-m3-warning-container", text: "text-m3-warning" },
  3: { bg: "bg-m3-primary-container", text: "text-m3-primary" },
  4: { bg: "bg-m3-error-container", text: "text-m3-error" },
  5: { bg: "bg-m3-warning-container", text: "text-m3-warning" },
  6: { bg: "bg-m3-warning-container", text: "text-m3-warning" },
};

// ─── Title Bar ──────────────────────────────────────────────────────────

function GridTitle({ data, locale }: { data: PasteData; locale: string }) {
  const t = useI18n();
  const typeValue = PASTE_TYPE_FROM_INT[data.pasteType];
  const i18nKey = typeValue ? PASTE_TYPE_I18N_KEYS[typeValue] : null;
  const label = i18nKey ? t(i18nKey) : "";
  const badge = TYPE_BADGE[data.pasteType];

  return (
    <div className="flex items-center gap-1.5 px-2.5 py-1.5 bg-m3-surface-container-high shrink-0">
      {label && badge && (
        <span
          className={`text-[9px] font-semibold px-1.5 py-0.5 rounded ${badge.bg} ${badge.text} truncate`}
        >
          {label}
        </span>
      )}

      {data.receivedAt && (
        <span className="text-[9px] text-m3-on-surface-variant ms-auto shrink-0">
          {relativeTime(data.receivedAt, locale)}
        </span>
      )}
    </div>
  );
}

// ─── Content Renderers ──────────────────────────────────────────────────

function TextContent({ item }: { item: TextPasteItem }) {
  return (
    <div className="p-2.5 overflow-hidden flex-1">
      <p className="text-[11px] text-m3-on-surface whitespace-pre-wrap break-words font-mono leading-relaxed line-clamp-[6]">
        {item.text}
      </p>
    </div>
  );
}

function UrlContent({ item }: { item: UrlPasteItem }) {
  return (
    <div className="p-2.5 overflow-hidden flex-1 flex flex-col">
      <p className="text-[11px] text-m3-primary break-all line-clamp-[6]">
        {item.url}
      </p>
    </div>
  );
}

function ImageContent({
  item,
  imageUrl,
  hasFullOriginal,
  cloudImageBlob,
  progress,
  downloading,
  onDownloadOriginal,
}: {
  item: ImagesPasteItem;
  imageUrl: string | undefined;
  hasFullOriginal: boolean;
  cloudImageBlob?: PasteCloudBlobMeta;
  progress?: CloudBlobDownloadProgress;
  downloading: boolean;
  onDownloadOriginal?: () => void;
}) {
  const t = useI18n();
  const isDownloading =
    downloading || cloudImageBlob?.status === "downloading";
  const isFailed = !isDownloading && cloudImageBlob?.status === "failed";
  const pct =
    progress && progress.totalBytes > 0
      ? Math.min(100, Math.round((progress.loadedBytes / progress.totalBytes) * 100))
      : null;

  const showOriginalPill = !hasFullOriginal && Boolean(cloudImageBlob) && Boolean(onDownloadOriginal);

  return (
    <div className="relative flex-1 overflow-hidden">
      {imageUrl ? (
        <img
          src={imageUrl}
          alt={item.relativePathList?.[0] ?? t("image")}
          draggable={false}
          className="w-full h-full object-cover"
        />
      ) : (
        <div className="w-full h-full flex flex-col items-center justify-center gap-1 text-m3-on-surface-variant">
          <svg
            className="w-8 h-8"
            aria-hidden="true"
            fill="none"
            viewBox="0 0 24 24"
            stroke="currentColor"
            strokeWidth={1.5}
          >
            <path
              strokeLinecap="round"
              strokeLinejoin="round"
              d="m2.25 15.75 5.159-5.159a2.25 2.25 0 0 1 3.182 0l5.159 5.159m-1.5-1.5 1.409-1.409a2.25 2.25 0 0 1 3.182 0l2.909 2.909M3.75 21h16.5A2.25 2.25 0 0 0 22.5 18.75V5.25A2.25 2.25 0 0 0 20.25 3H3.75A2.25 2.25 0 0 0 1.5 5.25v13.5A2.25 2.25 0 0 0 3.75 21Z"
            />
          </svg>
          <span className="text-[10px] truncate max-w-full px-2">
            {item.relativePathList?.[0] ?? "image"}
          </span>
        </div>
      )}

      {showOriginalPill && (
        <div className="absolute inset-x-1.5 bottom-1.5 flex justify-end">
          <button
            type="button"
            disabled={isDownloading}
            onClick={(e) => {
              e.stopPropagation();
              onDownloadOriginal?.();
            }}
            aria-label={
              isFailed
                ? t("retry")
                : isDownloading
                  ? t("cloud_downloading_original")
                  : t("cloud_download_original_full")
            }
            className={`inline-flex items-center gap-1 max-w-full px-2 py-0.5 min-h-[24px] rounded-full text-[10px] font-medium shadow-sm backdrop-blur-xs transition-colors ${
              isFailed
                ? "bg-m3-error/90 text-white hover:bg-m3-error"
                : "bg-black/70 text-white hover:bg-black/85"
            }`}
          >
            {isDownloading ? (
              <>
                <Loader2 size={10} aria-hidden="true" className="animate-spin shrink-0" />
                <span className="truncate">
                  {pct !== null ? `${pct}%` : t("cloud_downloading_original")}
                </span>
              </>
            ) : isFailed ? (
              <>
                <RotateCcw size={10} aria-hidden="true" className="shrink-0" />
                <span className="truncate">{t("retry")}</span>
              </>
            ) : (
              <>
                <Download size={10} aria-hidden="true" className="shrink-0" />
                <span className="truncate">
                  {t("cloud_download_original")} · {formatSize(cloudImageBlob!.size)}
                </span>
              </>
            )}
          </button>
        </div>
      )}
    </div>
  );
}

function ColorContent({ item }: { item: ColorPasteItem }) {
  const hex = argbToHex(item.color);
  const rgba = argbToRgba(item.color);
  return (
    <div className="flex-1 flex flex-col items-center justify-center gap-1.5 px-2">
      <div
        className="w-10 h-10 rounded-xl border border-m3-outline-variant"
        style={{ backgroundColor: rgba }}
      />
      <div className="flex flex-col items-center gap-0.5">
        <span className="text-[11px] font-semibold font-mono text-m3-on-surface">
          {hex}
        </span>
        <span className="text-[9px] font-mono text-m3-on-surface-variant">
          {rgba}
        </span>
      </div>
    </div>
  );
}

function HtmlContent({ item }: { item: HtmlPasteItem }) {
  const extraInfo = item.extraInfo as { background?: number } | undefined;
  const bgArgb = extraInfo?.background ?? null;

  let bgStyle: string | undefined;
  let textStyle: string | undefined;
  if (bgArgb !== null) {
    const a = (bgArgb >>> 24) & 0xff;
    const r = (bgArgb >> 16) & 0xff;
    const g = (bgArgb >> 8) & 0xff;
    const b = bgArgb & 0xff;
    if (a > 0) {
      bgStyle = `rgba(${r}, ${g}, ${b}, ${a / 255})`;
      textStyle = isDarkColor(bgArgb) ? "#f5f5f5" : "#1a1a1a";
    }
  }

  const bodyStyles = [
    "margin: 0",
    "padding: 4px",
    "font-size: 11px",
    "overflow: hidden",
  ];
  if (bgStyle) bodyStyles.push(`background-color: ${bgStyle}`);
  if (textStyle) bodyStyles.push(`color: ${textStyle}`);

  const srcDoc = `<html><head><style>body { ${bodyStyles.join("; ")} } ::-webkit-scrollbar { display: none }</style></head><body>${item.html}</body></html>`;

  return (
    <div
      className="flex-1 overflow-hidden"
      style={bgStyle ? { backgroundColor: bgStyle } : undefined}
    >
      <iframe
        srcDoc={srcDoc}
        sandbox=""
        className="w-full h-full border-0 pointer-events-none"
        title="HTML"
      />
    </div>
  );
}

function FileContent({
  item,
  cloudFileBlob,
  progress,
  downloading,
  onDownloadCloudFile,
}: {
  item: FilesPasteItem;
  cloudFileBlob?: PasteCloudBlobMeta;
  progress?: CloudBlobDownloadProgress;
  downloading: boolean;
  onDownloadCloudFile?: () => void;
}) {
  const t = useI18n();
  const name = item.relativePathList?.[0] ?? "file";
  const isDownloading = downloading || cloudFileBlob?.status === "downloading";
  const isFailed = !isDownloading && cloudFileBlob?.status === "failed";
  const pct =
    progress && progress.totalBytes > 0
      ? Math.min(100, Math.round((progress.loadedBytes / progress.totalBytes) * 100))
      : null;

  return (
    <div className="flex-1 flex flex-col items-center justify-center gap-1 px-2 text-m3-on-surface-variant">
      <svg
        className="w-7 h-7 shrink-0"
        aria-hidden="true"
        fill="none"
        viewBox="0 0 24 24"
        stroke="currentColor"
        strokeWidth={1.5}
      >
        <path
          strokeLinecap="round"
          strokeLinejoin="round"
          d="M19.5 14.25v-2.625a3.375 3.375 0 0 0-3.375-3.375h-1.5A1.125 1.125 0 0 1 13.5 7.125v-1.5a3.375 3.375 0 0 0-3.375-3.375H8.25m2.25 0H5.625c-.621 0-1.125.504-1.125 1.125v17.25c0 .621.504 1.125 1.125 1.125h12.75c.621 0 1.125-.504 1.125-1.125V11.25a9 9 0 0 0-9-9Z"
        />
      </svg>
      <span className="text-[10px] font-medium text-m3-on-surface truncate max-w-full">
        {name}
      </span>
      <span className="text-[9px] text-m3-on-surface-variant">
        {item.count > 1 ? t("file_count", item.count) : formatSize(item.size)}
      </span>
      {cloudFileBlob && onDownloadCloudFile && (
        <button
          type="button"
          disabled={isDownloading}
          onClick={(e) => {
            e.stopPropagation();
            onDownloadCloudFile();
          }}
          className={`mt-0.5 inline-flex items-center gap-1 px-2 py-0.5 min-h-[22px] rounded-full text-[10px] font-medium transition-colors ${
            isFailed
              ? "bg-m3-error-container text-m3-error"
              : "bg-m3-primary-container text-m3-on-primary-container hover:opacity-90"
          }`}
        >
          {isDownloading ? (
            <>
              <Loader2 size={10} aria-hidden="true" className="animate-spin" />
              <span>{pct !== null ? `${pct}%` : t("loading")}</span>
            </>
          ) : isFailed ? (
            <>
              <RotateCcw size={10} aria-hidden="true" />
              <span>{t("retry")}</span>
            </>
          ) : (
            <>
              <Download size={10} aria-hidden="true" />
              <span>{t("download")}</span>
            </>
          )}
        </button>
      )}
    </div>
  );
}

// ─── PasteCard ──────────────────────────────────────────────────────────

export function PasteCard({ data, onClick, onDelete }: Props) {
  const t = useI18n();
  const { language } = useLanguageSettings();
  const { devices, downloadProgress, downloadCloudBlob } = useCloudState();
  const [contextMenu, setContextMenu] = useState<{ x: number; y: number } | null>(
    null,
  );
  const [downloadingBlob, setDownloadingBlob] = useState(false);
  const menuRef = useRef<HTMLDivElement>(null);
  const copyWithNotification = useCopyWithNotification();
  const handleCopy = useCallback(
    () => copyWithNotification(data),
    [copyWithNotification, data],
  );

  const displayItem = data.pasteAppearItem ?? data.pasteCollection.pasteItems[0];
  const { availableFiles, checked } = useAvailableFiles(data);
  const mediaBlobs = (data.cloudBlobs ?? []).filter((b) => b.kind !== "payload");
  const primaryMediaBlob = mediaBlobs[0];
  const hasCloudMedia = Boolean(data.pasteUuid) && mediaBlobs.length > 0;
  const expectedFileNames =
    displayItem?.type === PasteType.FILE
      ? (displayItem as FilesPasteItem).relativePathList ?? []
      : [];
  const allFilesCachedLocally =
    checked &&
    expectedFileNames.length > 0 &&
    expectedFileNames.every((name) => availableFiles.includes(name));
  const isDownloadable =
    (data.pasteType === PasteTypeInt.FILE ||
      data.pasteType === PasteTypeInt.IMAGE) &&
    (availableFiles.length > 0 || hasCloudMedia);
  const canCopy = canCopyPasteData(data, availableFiles);
  const dragText = getDragText(data);
  const origin = resolvePasteOrigin(data, devices, t);

  const imageItem =
    displayItem?.type === PasteType.IMAGE
      ? (displayItem as ImagesPasteItem)
      : undefined;
  // Original full-resolution URL only (never falls back to low-res cloud thumbnail).
  const fullImageUrl = useImageUrl(
    imageItem?.hash,
    imageItem?.relativePathList?.[0],
    imageItem?.dataUrl,
  );
  const previewImageUrl = fullImageUrl ?? data.thumbnailDataUrl;
  const dragImageFileName = imageItem?.relativePathList?.[0];

  const activeProgress =
    data.pasteUuid && primaryMediaBlob
      ? downloadProgress[blobProgressKey(data.pasteUuid, primaryMediaBlob.idx)]
      : undefined;

  const handleDownloadOriginalImage = useCallback(async () => {
    if (!data.pasteUuid || !primaryMediaBlob || downloadingBlob) return;
    setDownloadingBlob(true);
    const res = await downloadCloudBlob(data.pasteUuid, {
      blobIdx: primaryMediaBlob.idx,
    });
    setDownloadingBlob(false);
    if (!res.ok) {
      NotificationManager.error(t("cloud_original_download_failed"));
    }
  }, [data.pasteUuid, primaryMediaBlob, downloadingBlob, downloadCloudBlob, t]);

  const handleDownload = useCallback(async () => {
    if (
      hasCloudMedia &&
      data.pasteUuid &&
      data.pasteType === PasteTypeInt.FILE &&
      !allFilesCachedLocally
    ) {
      if (downloadingBlob) return;
      setDownloadingBlob(true);
      const res = await downloadCloudBlob(data.pasteUuid, {
        triggerBrowserDownload: true,
      });
      setDownloadingBlob(false);
      if (res.ok) {
        const firstName = res.downloadedFiles[0] ?? "";
        NotificationManager.success(t("cloud_file_download_started", firstName));
      } else {
        NotificationManager.error(t("cloud_file_download_failed"));
      }
      return;
    }

    await downloadPasteFiles(data, availableFiles, {
      unavailable: t("file_content_not_saved"),
      downloading: (name) => t("cloud_file_download_started", name),
      failed: t("cloud_file_download_failed"),
    });
  }, [
    hasCloudMedia,
    allFilesCachedLocally,
    data,
    availableFiles,
    downloadingBlob,
    downloadCloudBlob,
    t,
  ]);

  const handleDragStart = useCallback(
    (e: React.DragEvent<HTMLDivElement>) => {
      if (data.pasteType === PasteTypeInt.FILE) {
        e.preventDefault();
        NotificationManager.warning(
          t("file_drag_not_supported"),
          isDownloadable ? undefined : t("file_content_not_saved"),
          3000,
          isDownloadable
            ? {
                label: t("download"),
                onClick: () => void handleDownload(),
              }
            : undefined,
        );
        return;
      }
      if (data.pasteType === PasteTypeInt.IMAGE) {
        if (!fullImageUrl || !dragImageFileName) {
          e.preventDefault();
          if (hasCloudMedia) {
            NotificationManager.warning(
              t("cloud_thumbnail_preview_hint"),
              undefined,
              3000,
              {
                label: t("cloud_download_original"),
                onClick: () => void handleDownloadOriginalImage(),
              },
            );
          } else if (isDownloadable) {
            NotificationManager.warning(
              t("file_content_not_saved"),
              undefined,
              3000,
              {
                label: t("download"),
                onClick: () => void handleDownload(),
              },
            );
          }
          return;
        }
        applyImageDragData(e.dataTransfer, fullImageUrl, dragImageFileName);
        setRoundedDragImage(e.currentTarget, e.dataTransfer, e.clientX, e.clientY);
        return;
      }
      if (!dragText) {
        e.preventDefault();
        return;
      }
      e.dataTransfer.setData("text/plain", dragText);
      e.dataTransfer.effectAllowed = "copy";
      setRoundedDragImage(e.currentTarget, e.dataTransfer, e.clientX, e.clientY);
    },
    [
      data.pasteType,
      dragText,
      fullImageUrl,
      dragImageFileName,
      hasCloudMedia,
      isDownloadable,
      t,
      handleDownload,
      handleDownloadOriginalImage,
    ],
  );

  const canDrag =
    !!dragText ||
    data.pasteType === PasteTypeInt.FILE ||
    (data.pasteType === PasteTypeInt.IMAGE &&
      !!fullImageUrl &&
      !!dragImageFileName);

  const handleContextMenu = useCallback((e: React.MouseEvent) => {
    e.preventDefault();
    const maxY = window.innerHeight - 110;
    const maxX = window.innerWidth - 160;
    setContextMenu({ x: Math.min(e.clientX, maxX), y: Math.min(e.clientY, maxY) });
  }, []);

  useEffect(() => {
    if (!contextMenu) return;
    const handleClick = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) {
        setContextMenu(null);
      }
    };
    const handleEsc = (e: KeyboardEvent) => {
      if (e.key === "Escape") setContextMenu(null);
    };
    window.addEventListener("mousedown", handleClick);
    window.addEventListener("keydown", handleEsc);
    return () => {
      window.removeEventListener("mousedown", handleClick);
      window.removeEventListener("keydown", handleEsc);
    };
  }, [contextMenu]);

  if (!displayItem) return null;
  if (data.size > getMaxStoredPasteSize(data)) return null;

  const renderCardBody = (item: PasteItem) => {
    switch (item.type) {
      case PasteType.TEXT:
        return <TextContent item={item as TextPasteItem} />;
      case PasteType.URL:
        return <UrlContent item={item as UrlPasteItem} />;
      case PasteType.IMAGE:
        return (
          <ImageContent
            item={item as ImagesPasteItem}
            imageUrl={previewImageUrl}
            hasFullOriginal={Boolean(fullImageUrl)}
            cloudImageBlob={
              primaryMediaBlob?.kind === "image" ? primaryMediaBlob : undefined
            }
            progress={activeProgress}
            downloading={downloadingBlob}
            onDownloadOriginal={() => void handleDownloadOriginalImage()}
          />
        );
      case PasteType.COLOR:
        return <ColorContent item={item as ColorPasteItem} />;
      case PasteType.HTML:
        return <HtmlContent item={item as HtmlPasteItem} />;
      case PasteType.FILE:
        return (
          <FileContent
            item={item as FilesPasteItem}
            cloudFileBlob={
              hasCloudMedia && !allFilesCachedLocally
                ? primaryMediaBlob
                : undefined
            }
            progress={activeProgress}
            downloading={downloadingBlob}
            onDownloadCloudFile={() => void handleDownload()}
          />
        );
      case PasteType.RTF:
        return (
          <TextContent
            item={{
              ...item,
              type: PasteType.TEXT,
              text: (item as RtfPasteItem).rtf,
            } as TextPasteItem}
          />
        );
      default:
        return null;
    }
  };

  return (
    <>
      <div
        onClick={onClick}
        onContextMenu={handleContextMenu}
        draggable={canDrag}
        onDragStart={handleDragStart}
        className="group flex flex-col aspect-square rounded-[14px] bg-m3-surface-container overflow-hidden cursor-pointer hover:bg-m3-surface-container-high transition-colors"
      >
        {/* Title Bar */}
        <GridTitle data={data} locale={language} />

        {/* Content */}
        {renderCardBody(displayItem)}

        {/* Origin & Quick Action Footer */}
        <div className="flex items-center justify-between gap-1 px-2 py-1 bg-m3-surface-container-high/50 border-t border-m3-outline-variant/25 shrink-0">
          <div className="flex items-center gap-1 min-w-0 text-[10px] text-m3-on-surface-variant">
            {origin.isRemote ? (
              <Cloud
                size={11}
                aria-hidden="true"
                className="text-m3-primary shrink-0"
              />
            ) : (
              <PlatformInlineIcon
                kind="extension"
                size={10}
                className="text-m3-on-surface-variant/80 shrink-0"
              />
            )}
            <span className="truncate">{origin.label}</span>
            {!origin.isRemote && origin.synced && (
              <Check
                size={10}
                aria-hidden="true"
                className="text-m3-success shrink-0"
              />
            )}
          </div>

          <div className="flex items-center gap-0.5 shrink-0">
            {canCopy && (
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  void handleCopy();
                }}
                aria-label={t("copy")}
                title={t("copy")}
                className="flex items-center justify-center min-w-[24px] min-h-[24px] rounded-md text-m3-on-surface-variant hover:text-m3-primary hover:bg-m3-surface transition-colors"
              >
                <Copy size={12} aria-hidden="true" />
              </button>
            )}
            {!canCopy && isDownloadable && (
              <button
                type="button"
                onClick={(e) => {
                  e.stopPropagation();
                  void handleDownload();
                }}
                aria-label={t("download")}
                title={t("download")}
                className="flex items-center justify-center min-w-[24px] min-h-[24px] rounded-md text-m3-on-surface-variant hover:text-m3-primary hover:bg-m3-surface transition-colors"
              >
                <Download size={12} aria-hidden="true" />
              </button>
            )}
          </div>
        </div>
      </div>

      {/* Context Menu */}
      {contextMenu && (
        <div
          ref={menuRef}
          className="fixed z-50 min-w-[144px] rounded-xl bg-m3-surface-bright shadow-lg border border-m3-outline-variant/25 py-1"
          style={{ left: contextMenu.x, top: contextMenu.y }}
        >
          {canCopy && (
            <button
              type="button"
              onClick={() => {
                setContextMenu(null);
                void handleCopy();
              }}
              className="flex items-center gap-3 w-full px-4 py-2 text-sm text-m3-on-surface hover:bg-m3-surface-container transition-colors"
            >
              <Copy
                size={15}
                aria-hidden="true"
                className="text-m3-on-surface-variant"
              />
              <span>{t("copy")}</span>
            </button>
          )}
          {isDownloadable && (
            <button
              type="button"
              onClick={() => {
                setContextMenu(null);
                void handleDownload();
              }}
              className="flex items-center gap-3 w-full px-4 py-2 text-sm text-m3-on-surface hover:bg-m3-surface-container transition-colors"
            >
              <Download
                size={15}
                aria-hidden="true"
                className="text-m3-on-surface-variant"
              />
              <span>{t("download")}</span>
            </button>
          )}
          {onDelete && (
            <button
              type="button"
              onClick={() => {
                setContextMenu(null);
                onDelete();
              }}
              className="flex items-center gap-3 w-full px-4 py-2 text-sm text-m3-error hover:bg-m3-error-container/30 transition-colors"
            >
              <Trash2 size={15} aria-hidden="true" />
              <span>{t("delete")}</span>
            </button>
          )}
        </div>
      )}
    </>
  );
}
