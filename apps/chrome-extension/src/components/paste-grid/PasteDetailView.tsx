import { useCallback, useState } from "react";
import {
  ArrowLeft,
  Check,
  Cloud,
  Copy,
  Download,
  Loader2,
  RotateCcw,
  Trash2,
} from "lucide-react";
import { canCopyPasteData } from "@/shared/clipboard/clipboard-writer";
import {
  resolvePasteOrigin,
  type CloudBlobDownloadProgress,
} from "@/shared/cloud";
import type { PasteCloudBlobMeta, PasteData } from "@/shared/models/paste-data";
import {
  PasteType,
  PASTE_TYPE_FROM_INT,
  PASTE_TYPE_I18N_KEYS,
} from "@/shared/models/paste-item";
import type {
  PasteItem,
  TextPasteItem,
  UrlPasteItem,
  HtmlPasteItem,
  ImagesPasteItem,
  FilesPasteItem,
  ColorPasteItem,
  RtfPasteItem,
} from "@/shared/models/paste-item";
import { useI18n, useLanguageSettings } from "@/shared/i18n/use-i18n";
import { useAvailableFiles } from "@/shared/hooks/use-available-files";
import { blobProgressKey, useCloudState } from "@/shared/hooks/use-cloud-state";
import { useImageItemUrl } from "@/shared/hooks/use-image-url";
import { NotificationManager } from "@/shared/notification/notification-manager";
import { isDarkColor } from "@/shared/utils/html-color";
import { argbToHex, argbToComponents } from "@/shared/utils/color";
import { formatSize } from "@/shared/utils/format";
import { relativeTime } from "@/shared/utils/date";

interface Props {
  data: PasteData;
  onBack: () => void;
  onCopy: () => void;
  onDownload?: (availableFiles: string[]) => void;
  onDelete?: () => void;
}

const TYPE_COLORS: Record<number, string> = {
  0: "bg-m3-primary-container text-m3-on-primary-container",
  1: "bg-m3-success-container text-m3-success",
  2: "bg-m3-warning-container text-m3-warning",
  3: "bg-m3-primary-container text-m3-primary",
  4: "bg-m3-error-container text-m3-error",
  5: "bg-m3-warning-container text-m3-warning",
  6: "bg-m3-warning-container text-m3-warning",
};

function DetailContent({ item }: { item: PasteItem }) {
  switch (item.type) {
    case PasteType.TEXT:
      return (
        <pre className="text-sm text-m3-on-surface whitespace-pre-wrap break-words font-mono leading-relaxed">
          {(item as TextPasteItem).text}
        </pre>
      );

    case PasteType.URL:
      return (
        <a
          href={(item as UrlPasteItem).url}
          target="_blank"
          rel="noopener noreferrer"
          className="text-sm text-m3-primary break-all hover:underline"
          onClick={(e) => e.stopPropagation()}
        >
          {(item as UrlPasteItem).url}
        </a>
      );

    case PasteType.RTF:
      return (
        <pre className="text-sm text-m3-on-surface whitespace-pre-wrap break-words font-mono leading-relaxed">
          {(item as RtfPasteItem).rtf}
        </pre>
      );

    default:
      return null;
  }
}

function FileDetailContent({
  item,
  availableFiles,
  checked,
  hasCloudBlobs,
  cloudBlobs,
  progress,
  downloading,
  onDownloadCloud,
}: {
  item: FilesPasteItem;
  availableFiles: string[];
  checked: boolean;
  hasCloudBlobs: boolean;
  cloudBlobs: readonly PasteCloudBlobMeta[];
  progress?: CloudBlobDownloadProgress;
  downloading: boolean;
  onDownloadCloud?: () => void;
}) {
  const t = useI18n();
  const names = item.relativePathList ?? [];
  const primaryName = names[0] ?? "file";
  const totalFiles = names.length || item.count;
  const missingLocal =
    !hasCloudBlobs && checked && availableFiles.length < totalFiles;
  const isDownloading =
    downloading || cloudBlobs.some((b) => b.status === "downloading");
  const isFailed =
    !isDownloading && cloudBlobs.some((b) => b.status === "failed");
  const allDownloaded =
    hasCloudBlobs &&
    (availableFiles.length >= totalFiles ||
      cloudBlobs.every((b) => b.status === "downloaded"));
  const pct =
    progress && progress.totalBytes > 0
      ? Math.min(100, Math.round((progress.loadedBytes / progress.totalBytes) * 100))
      : null;

  return (
    <div className="flex-1 min-h-0 rounded-[14px] bg-m3-surface-container flex flex-col items-center justify-center gap-3 px-4 py-5 text-center overflow-y-auto">
      <svg
        className="w-12 h-12 text-m3-on-surface-variant shrink-0"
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

      <div className="flex flex-col items-center gap-1 max-w-full">
        <span className="text-sm font-medium text-m3-on-surface truncate max-w-[260px]">
          {primaryName}
        </span>
        <span className="text-xs text-m3-on-surface-variant">
          {item.count > 1
            ? `${t("file_count", item.count)} · ${formatSize(item.size)}`
            : formatSize(item.size)}
        </span>
      </div>

      {names.length > 1 && (
        <ul
          role="list"
          className="w-full max-w-[260px] max-h-24 overflow-y-auto rounded-lg bg-m3-surface px-2.5 py-1.5 text-left divide-y divide-m3-outline-variant/30"
        >
          {names.map((fileName) => (
            <li
              key={fileName}
              className="py-1 text-[11px] text-m3-on-surface-variant truncate"
            >
              {fileName}
            </li>
          ))}
        </ul>
      )}

      {hasCloudBlobs && onDownloadCloud && (
        <div className="w-full max-w-[240px] flex flex-col items-center gap-2 pt-1">
          {isDownloading ? (
            <div className="w-full flex flex-col gap-1.5">
              <progress
                className="cp-progress w-full h-1.5"
                value={progress ? progress.loadedBytes : undefined}
                max={progress && progress.totalBytes > 0 ? progress.totalBytes : undefined}
                aria-label={t("cloud_downloading_file")}
              />
              <span className="text-[11px] text-m3-on-surface-variant">
                {pct !== null
                  ? `${t("cloud_downloading_file")} (${pct}%)`
                  : t("cloud_downloading_file")}
              </span>
            </div>
          ) : (
            <>
              {isFailed && (
                <p role="alert" className="text-xs text-m3-error">
                  {t("cloud_file_download_failed")}
                </p>
              )}
              <button
                type="button"
                onClick={onDownloadCloud}
                className={`inline-flex items-center justify-center gap-1.5 min-h-[34px] px-4 py-1.5 rounded-xl text-xs font-medium transition-opacity hover:opacity-95 ${
                  isFailed
                    ? "bg-m3-error text-white"
                    : "bg-m3-primary text-m3-on-primary"
                }`}
              >
                {isFailed ? (
                  <>
                    <RotateCcw size={13} aria-hidden="true" />
                    <span>{t("retry")}</span>
                  </>
                ) : (
                  <>
                    <Download size={13} aria-hidden="true" />
                    <span>
                      {allDownloaded ? t("download") : t("cloud_download_file")}
                    </span>
                  </>
                )}
              </button>
            </>
          )}
        </div>
      )}

      {missingLocal && (
        <span className="text-xs text-m3-on-surface-variant/80">
          {t("file_content_not_saved")}
        </span>
      )}
    </div>
  );
}

function ImageDetailContent({
  item,
  thumbnailDataUrl,
  cloudImageBlob,
  progress,
  downloading,
  onDownloadOriginal,
}: {
  item: ImagesPasteItem;
  thumbnailDataUrl?: string;
  cloudImageBlob?: PasteCloudBlobMeta;
  progress?: CloudBlobDownloadProgress;
  downloading: boolean;
  onDownloadOriginal?: () => void;
}) {
  const t = useI18n();
  const fullImageUrl = useImageItemUrl(item);
  const imageUrl = fullImageUrl ?? thumbnailDataUrl;
  const isDownloading =
    downloading || cloudImageBlob?.status === "downloading";
  const isFailed = !isDownloading && cloudImageBlob?.status === "failed";
  const needsOriginal =
    !fullImageUrl && Boolean(cloudImageBlob) && Boolean(onDownloadOriginal);
  const pct =
    progress && progress.totalBytes > 0
      ? Math.min(100, Math.round((progress.loadedBytes / progress.totalBytes) * 100))
      : null;

  return (
    <div className="flex-1 min-h-0 rounded-[14px] bg-m3-surface-container flex flex-col overflow-hidden">
      <div className="flex-1 min-h-0 flex items-center justify-center overflow-hidden p-2">
        {imageUrl ? (
          <img
            src={imageUrl}
            alt={item.relativePathList?.[0] ?? t("image")}
            draggable={Boolean(fullImageUrl)}
            className="w-full max-h-full object-contain rounded-lg"
          />
        ) : (
          <p className="text-sm text-m3-on-surface-variant">
            {item.relativePathList?.[0] ?? "image"}
          </p>
        )}
      </div>

      {needsOriginal && (
        <div className="px-3.5 py-2.5 bg-m3-surface-container-high/80 border-t border-m3-outline-variant/40 flex flex-col gap-2 shrink-0">
          {isDownloading ? (
            <div className="flex flex-col gap-1.5">
              <div className="flex items-center justify-between text-xs text-m3-on-surface">
                <span className="inline-flex items-center gap-1.5 font-medium">
                  <Loader2 size={13} aria-hidden="true" className="animate-spin text-m3-primary" />
                  <span>{t("cloud_downloading_original")}</span>
                </span>
                <span className="font-mono text-[11px] text-m3-on-surface-variant">
                  {pct !== null
                    ? `${pct}%`
                    : formatSize(cloudImageBlob!.size)}
                </span>
              </div>
              <progress
                className="cp-progress w-full h-1.5"
                value={progress ? progress.loadedBytes : undefined}
                max={progress && progress.totalBytes > 0 ? progress.totalBytes : undefined}
                aria-label={t("cloud_downloading_original")}
              />
            </div>
          ) : isFailed ? (
            <div className="flex items-center justify-between gap-2">
              <span role="alert" className="text-xs text-m3-error leading-snug">
                {t("cloud_original_download_failed")}
              </span>
              <button
                type="button"
                onClick={onDownloadOriginal}
                className="inline-flex items-center gap-1 min-h-[28px] px-3 py-1 rounded-lg text-xs font-medium bg-m3-error text-white hover:opacity-90 transition-opacity shrink-0"
              >
                <RotateCcw size={12} aria-hidden="true" />
                <span>{t("retry")}</span>
              </button>
            </div>
          ) : (
            <div className="flex items-center justify-between gap-2">
              <span className="text-[11px] text-m3-on-surface-variant truncate">
                {t("cloud_thumbnail_preview_hint")}
              </span>
              <button
                type="button"
                onClick={onDownloadOriginal}
                className="inline-flex items-center gap-1.5 min-h-[28px] px-3 py-1 rounded-lg text-xs font-medium bg-m3-primary text-m3-on-primary hover:opacity-95 transition-opacity shrink-0"
              >
                <Download size={12} aria-hidden="true" />
                <span>
                  {t("cloud_download_original_full")} ({formatSize(cloudImageBlob!.size)})
                </span>
              </button>
            </div>
          )}
        </div>
      )}
    </div>
  );
}

function ColorDetailContent({ item }: { item: ColorPasteItem }) {
  const color = item.color;
  const hex = argbToHex(color);
  const { a, r, g, b } = argbToComponents(color);
  const textColor = isDarkColor(color)
    ? "rgba(255,255,255,0.9)"
    : "rgba(0,0,0,0.75)";

  return (
    <div
      className="flex-1 min-h-0 rounded-[14px] flex flex-col items-center justify-center"
      style={{ backgroundColor: hex }}
    >
      <p className="text-lg font-semibold font-mono" style={{ color: textColor }}>
        {hex}
      </p>
      <p
        className="text-sm font-mono mt-1"
        style={{ color: textColor, opacity: 0.7 }}
      >
        rgba({r}, {g}, {b}, {(a / 255).toFixed(2)})
      </p>
    </div>
  );
}

function HtmlDetailContent({ item }: { item: HtmlPasteItem }) {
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
  const bodyStyles = ["margin: 0", "padding: 8px"];
  if (bgStyle) bodyStyles.push(`background-color: ${bgStyle}`);
  if (textStyle) bodyStyles.push(`color: ${textStyle}`);
  const isDark = bgArgb !== null ? isDarkColor(bgArgb) : false;
  const thumbColor = isDark ? "rgba(255,255,255,0.2)" : "rgba(0,0,0,0.2)";
  const thumbHover = isDark ? "rgba(255,255,255,0.35)" : "rgba(0,0,0,0.35)";
  const scrollbarCss = `::-webkit-scrollbar{width:4px;height:4px}::-webkit-scrollbar-track{background:transparent}::-webkit-scrollbar-thumb{background:${thumbColor};border-radius:2px}::-webkit-scrollbar-thumb:hover{background:${thumbHover}}`;
  const srcDoc = `<html><head><style>${scrollbarCss} body { ${bodyStyles.join("; ")} }</style></head><body>${item.html}</body></html>`;

  return (
    <div
      className="flex-1 min-h-0 rounded-[14px] overflow-hidden"
      style={bgStyle ? { backgroundColor: bgStyle } : undefined}
    >
      <iframe
        srcDoc={srcDoc}
        sandbox=""
        className="w-full h-full border-0"
        title="HTML preview"
      />
    </div>
  );
}

function InfoRow({
  label,
  value,
  badge,
}: {
  label: string;
  value: string;
  badge?: React.ReactNode;
}) {
  return (
    <div className="flex items-center justify-between gap-2 px-4 py-2.5">
      <span className="text-xs text-m3-on-surface-variant shrink-0">{label}</span>
      <div className="flex items-center gap-1.5 min-w-0">
        {badge}
        <span className="text-xs font-medium text-m3-on-surface truncate">
          {value}
        </span>
      </div>
    </div>
  );
}

export function PasteDetailView({
  data,
  onBack,
  onCopy,
  onDownload,
  onDelete,
}: Props) {
  const t = useI18n();
  const { language } = useLanguageSettings();
  const { devices, downloadProgress, downloadCloudBlob } = useCloudState();
  const [downloadingOriginal, setDownloadingOriginal] = useState(false);

  const displayItem = data.pasteAppearItem ?? data.pasteCollection.pasteItems[0];
  const typeValue = PASTE_TYPE_FROM_INT[data.pasteType];
  const i18nKey = typeValue ? PASTE_TYPE_I18N_KEYS[typeValue] : null;
  const typeLabel = i18nKey ? t(i18nKey) : "Unknown";
  const colorClass =
    TYPE_COLORS[data.pasteType] ?? "bg-m3-surface text-m3-on-surface-variant";
  const { availableFiles, checked } = useAvailableFiles(data);
  const canCopy = canCopyPasteData(data, availableFiles);
  const mediaBlobs = (data.cloudBlobs ?? []).filter((b) => b.kind !== "payload");
  const primaryMediaBlob = mediaBlobs[0];
  const activeMediaBlob =
    mediaBlobs.find((b) => b.status === "downloading") ?? primaryMediaBlob;
  const hasCloudBlobs = Boolean(data.pasteUuid) && mediaBlobs.length > 0;
  const expectedFileNames =
    displayItem?.type === PasteType.FILE
      ? (displayItem as FilesPasteItem).relativePathList ?? []
      : [];
  const allFilesCachedLocally =
    checked &&
    expectedFileNames.length > 0 &&
    expectedFileNames.every((name) => availableFiles.includes(name));
  const isDownloadable =
    (typeValue === PasteType.FILE || typeValue === PasteType.IMAGE) &&
    (availableFiles.length > 0 || hasCloudBlobs);
  const origin = resolvePasteOrigin(data, devices, t);

  const activeProgress =
    data.pasteUuid && activeMediaBlob
      ? downloadProgress[blobProgressKey(data.pasteUuid, activeMediaBlob.idx)]
      : undefined;

  const handleCopy = useCallback(
    (e: React.MouseEvent) => {
      e.stopPropagation();
      onCopy();
    },
    [onCopy],
  );

  const handleDownloadOriginalImage = useCallback(async () => {
    if (!data.pasteUuid || !primaryMediaBlob || downloadingOriginal) return;
    setDownloadingOriginal(true);
    const res = await downloadCloudBlob(data.pasteUuid, {
      blobIdx: primaryMediaBlob.idx,
    });
    setDownloadingOriginal(false);
    if (!res.ok) {
      NotificationManager.error(t("cloud_original_download_failed"));
    }
  }, [data.pasteUuid, primaryMediaBlob, downloadingOriginal, downloadCloudBlob, t]);

  const handleDownloadCloudFiles = useCallback(async () => {
    if (allFilesCachedLocally) {
      onDownload?.(availableFiles);
      return;
    }
    if (!data.pasteUuid || downloadingOriginal) return;
    setDownloadingOriginal(true);
    const res = await downloadCloudBlob(data.pasteUuid, {
      triggerBrowserDownload: true,
    });
    setDownloadingOriginal(false);
    if (res.ok) {
      const firstName = res.downloadedFiles[0] ?? "";
      NotificationManager.success(t("cloud_file_download_started", firstName));
    } else {
      NotificationManager.error(t("cloud_file_download_failed"));
    }
  }, [
    allFilesCachedLocally,
    onDownload,
    availableFiles,
    data.pasteUuid,
    downloadingOriginal,
    downloadCloudBlob,
    t,
  ]);

  if (!displayItem) return null;

  return (
    <div className="flex flex-col h-full">
      {/* Top bar */}
      <div className="flex items-center justify-between px-4 py-3">
        <div className="flex items-center gap-2">
          <button
            type="button"
            onClick={onBack}
            aria-label={t("back")}
            className="flex items-center justify-center w-8 h-8 rounded-lg hover:bg-m3-surface-container transition-colors"
          >
            <ArrowLeft size={20} aria-hidden="true" className="text-m3-on-surface" />
          </button>
          <span
            className={`text-[11px] font-medium px-2 py-0.5 rounded-md ${colorClass}`}
          >
            {typeLabel}
          </span>
        </div>
        <div className="flex items-center gap-1">
          {canCopy && (
            <button
              type="button"
              onClick={handleCopy}
              aria-label={t("copy")}
              className="flex items-center justify-center w-8 h-8 rounded-lg hover:bg-m3-surface-container transition-colors"
            >
              <Copy
                size={18}
                aria-hidden="true"
                className="text-m3-on-surface-variant"
              />
            </button>
          )}
          {isDownloadable && (
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                if (
                  hasCloudBlobs &&
                  typeValue === PasteType.FILE &&
                  !allFilesCachedLocally
                ) {
                  void handleDownloadCloudFiles();
                } else {
                  onDownload?.(availableFiles);
                }
              }}
              aria-label={t("download")}
              className="flex items-center justify-center w-8 h-8 rounded-lg hover:bg-m3-surface-container transition-colors"
            >
              <Download
                size={18}
                aria-hidden="true"
                className="text-m3-on-surface-variant"
              />
            </button>
          )}
          {onDelete && (
            <button
              type="button"
              onClick={(e) => {
                e.stopPropagation();
                onDelete();
              }}
              aria-label={t("delete")}
              className="flex items-center justify-center w-8 h-8 rounded-lg hover:bg-m3-error-container/30 transition-colors"
            >
              <Trash2 size={18} aria-hidden="true" className="text-m3-error" />
            </button>
          )}
        </div>
      </div>

      {/* Content + Metadata */}
      <div className="flex-1 flex flex-col min-h-0 px-4 pb-5 gap-3.5">
        {typeValue === PasteType.HTML ? (
          <HtmlDetailContent item={displayItem as HtmlPasteItem} />
        ) : typeValue === PasteType.COLOR ? (
          <ColorDetailContent item={displayItem as ColorPasteItem} />
        ) : typeValue === PasteType.IMAGE ? (
          <ImageDetailContent
            item={displayItem as ImagesPasteItem}
            thumbnailDataUrl={data.thumbnailDataUrl}
            cloudImageBlob={
              primaryMediaBlob?.kind === "image" ? primaryMediaBlob : undefined
            }
            progress={activeProgress}
            downloading={downloadingOriginal}
            onDownloadOriginal={() => void handleDownloadOriginalImage()}
          />
        ) : typeValue === PasteType.FILE ? (
          <FileDetailContent
            item={displayItem as FilesPasteItem}
            availableFiles={availableFiles}
            checked={checked}
            hasCloudBlobs={hasCloudBlobs}
            cloudBlobs={mediaBlobs}
            progress={activeProgress}
            downloading={downloadingOriginal}
            onDownloadCloud={() => void handleDownloadCloudFiles()}
          />
        ) : (
          <div className="flex-1 min-h-0 rounded-[14px] bg-m3-surface-container p-4 overflow-y-auto">
            <DetailContent item={displayItem} />
          </div>
        )}

        {/* Metadata */}
        <div className="flex flex-col rounded-[14px] bg-m3-surface-container overflow-hidden divide-y divide-m3-outline-variant/30 shrink-0">
          <InfoRow
            label={t("cloud_origin_label")}
            value={origin.label}
            badge={
              origin.isRemote ? (
                <span className="inline-flex items-center gap-1 rounded-full bg-m3-primary-container px-1.5 py-0.5 text-[10px] font-medium text-m3-on-primary-container shrink-0">
                  <Cloud size={10} aria-hidden="true" />
                  <span>{t("device_channel_cloud")}</span>
                </span>
              ) : origin.synced ? (
                <span className="inline-flex items-center gap-0.5 rounded-full bg-m3-success-container px-1.5 py-0.5 text-[10px] font-medium text-m3-success shrink-0">
                  <Check size={10} aria-hidden="true" />
                  <span>{t("device_channel_cloud")}</span>
                </span>
              ) : undefined
            }
          />
          {data.source && <InfoRow label={t("source")} value={data.source} />}
          <InfoRow label={t("size")} value={formatSize(data.size)} />
          {data.receivedAt && (
            <InfoRow
              label={t("time")}
              value={relativeTime(data.receivedAt, language)}
            />
          )}
        </div>
      </div>
    </div>
  );
}
