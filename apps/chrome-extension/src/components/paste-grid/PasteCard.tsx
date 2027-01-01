import { useState, useCallback, useEffect, useRef } from "react";
import { Copy, Trash2, Download } from "lucide-react";
import type { PasteData } from "@/shared/models/paste-data";
import { PasteType, PasteTypeInt, PASTE_TYPE_FROM_INT, PASTE_TYPE_I18N_KEYS } from "@/shared/models/paste-item";
import { useI18n } from "@/shared/i18n/use-i18n";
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
import { canCopyPasteData } from "@/shared/clipboard/clipboard-writer";
import { downloadPasteFiles } from "@/shared/clipboard/file-download";
import { getMaxStoredPasteSize } from "@/shared/paste/limits";
import { applyImageDragData, getDragText, setRoundedDragImage } from "@/shared/paste/paste-drag";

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

function GridTitle({ data }: { data: PasteData }) {
  const t = useI18n();
  const typeValue = PASTE_TYPE_FROM_INT[data.pasteType];
  const i18nKey = typeValue ? PASTE_TYPE_I18N_KEYS[typeValue] : null;
  const label = i18nKey ? t(i18nKey) : "";
  const badge = TYPE_BADGE[data.pasteType];

  return (
    <div className="flex items-center gap-1.5 px-2.5 py-2 bg-m3-surface-container-high shrink-0">
      {/* Type Badge */}
      {label && badge && (
        <span
          className={`text-[9px] font-semibold px-1.5 py-0.5 rounded ${badge.bg} ${badge.text} truncate`}
        >
          {label}
        </span>
      )}

      {/* Time */}
      {data.receivedAt && (
        <span className="text-[9px] text-m3-on-surface-variant ml-auto shrink-0">
          {relativeTime(data.receivedAt)}
        </span>
      )}
    </div>
  );
}

// ─── Content Renderers ──────────────────────────────────────────────────

function TextContent({ item }: { item: TextPasteItem }) {
  return (
    <div className="p-2.5 overflow-hidden flex-1">
      <p className="text-[11px] text-m3-on-surface whitespace-pre-wrap break-words font-mono leading-relaxed line-clamp-[8]">
        {item.text}
      </p>
    </div>
  );
}

function UrlContent({ item }: { item: UrlPasteItem }) {
  return (
    <div className="p-2.5 overflow-hidden flex-1 flex flex-col">
      <p className="text-[11px] text-m3-primary break-all line-clamp-[8]">
        {item.url}
      </p>
    </div>
  );
}

function ImageContent({ item, imageUrl }: { item: ImagesPasteItem; imageUrl: string | undefined }) {
  if (imageUrl) {
    return (
      <div className="flex-1 overflow-hidden">
        <img
          src={imageUrl}
          alt=""
          draggable={false}
          className="w-full h-full object-cover"
        />
      </div>
    );
  }
  const name = item.relativePathList?.[0] ?? "image";
  return (
    <div className="flex-1 flex flex-col items-center justify-center gap-1 text-m3-on-surface-variant">
      <svg className="w-8 h-8" fill="none" viewBox="0 0 24 24" stroke="currentColor" strokeWidth={1.5}>
        <path strokeLinecap="round" strokeLinejoin="round" d="m2.25 15.75 5.159-5.159a2.25 2.25 0 0 1 3.182 0l5.159 5.159m-1.5-1.5 1.409-1.409a2.25 2.25 0 0 1 3.182 0l2.909 2.909M3.75 21h16.5A2.25 2.25 0 0 0 22.5 18.75V5.25A2.25 2.25 0 0 0 20.25 3H3.75A2.25 2.25 0 0 0 1.5 5.25v13.5A2.25 2.25 0 0 0 3.75 21Z" />
      </svg>
      <span className="text-[10px] truncate max-w-full px-2">{name}</span>
    </div>
  );
}

function ColorContent({ item }: { item: ColorPasteItem }) {
  const hex = argbToHex(item.color);
  const rgba = argbToRgba(item.color);
  return (
    <div className="flex-1 flex flex-col items-center justify-center gap-2">
      <div
        className="w-12 h-12 rounded-xl border border-m3-outline-variant"
        style={{ backgroundColor: rgba }}
      />
      <div className="flex flex-col items-center gap-0.5">
        <span className="text-[11px] font-semibold font-mono text-m3-on-surface">{hex}</span>
        <span className="text-[9px] font-mono text-m3-on-surface-variant">{rgba}</span>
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
        scrolling="no"
        className="w-full h-full border-0 pointer-events-none"
        title="HTML"
      />
    </div>
  );
}

function FileContent({ item }: { item: FilesPasteItem }) {
  const name = item.relativePathList?.[0] ?? "file";
  return (
    <div className="flex-1 flex flex-col items-center justify-center gap-1 text-m3-on-surface-variant">
      <svg className="w-8 h-8" fill="none" viewBox="0 0 24 24" stroke="currentColor" strokeWidth={1.5}>
        <path strokeLinecap="round" strokeLinejoin="round" d="M19.5 14.25v-2.625a3.375 3.375 0 0 0-3.375-3.375h-1.5A1.125 1.125 0 0 1 13.5 7.125v-1.5a3.375 3.375 0 0 0-3.375-3.375H8.25m2.25 0H5.625c-.621 0-1.125.504-1.125 1.125v17.25c0 .621.504 1.125 1.125 1.125h12.75c.621 0 1.125-.504 1.125-1.125V11.25a9 9 0 0 0-9-9Z" />
      </svg>
      <span className="text-[10px] truncate max-w-full px-2">{name}</span>
      <span className="text-[9px] text-m3-outline">{item.count > 1 ? `${item.count} files` : formatSize(item.size)}</span>
    </div>
  );
}

function renderContent(item: PasteItem, imageUrl: string | undefined) {
  switch (item.type) {
    case PasteType.TEXT:
      return <TextContent item={item as TextPasteItem} />;
    case PasteType.URL:
      return <UrlContent item={item as UrlPasteItem} />;
    case PasteType.IMAGE:
      return <ImageContent item={item as ImagesPasteItem} imageUrl={imageUrl} />;
    case PasteType.COLOR:
      return <ColorContent item={item as ColorPasteItem} />;
    case PasteType.HTML:
      return <HtmlContent item={item as HtmlPasteItem} />;
    case PasteType.FILE:
      return <FileContent item={item as FilesPasteItem} />;
    case PasteType.RTF:
      return <TextContent item={{ ...item, type: PasteType.TEXT, text: (item as RtfPasteItem).rtf } as TextPasteItem} />;
    default:
      return null;
  }
}

// ─── PasteCard ──────────────────────────────────────────────────────────

export function PasteCard({ data, onClick, onDelete }: Props) {
  const t = useI18n();
  const [contextMenu, setContextMenu] = useState<{ x: number; y: number } | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const copyWithNotification = useCopyWithNotification();
  const handleCopy = useCallback(() => copyWithNotification(data), [copyWithNotification, data]);

  const displayItem = data.pasteAppearItem ?? data.pasteCollection.pasteItems[0];
  const { availableFiles } = useAvailableFiles(data);
  const isDownloadable =
    (data.pasteType === PasteTypeInt.FILE || data.pasteType === PasteTypeInt.IMAGE) &&
    (availableFiles.length > 0 || (data.cloudBlobs?.some((b) => b.kind !== "payload") ?? false));
  const canCopy = canCopyPasteData(data, availableFiles);
  const dragText = getDragText(data);

  const imageItem = displayItem?.type === PasteType.IMAGE ? (displayItem as ImagesPasteItem) : undefined;
  // Original full-resolution URL only (never falls back to low-res cloud thumbnail).
  const fullImageUrl = useImageUrl(
    imageItem?.hash,
    imageItem?.relativePathList?.[0],
    imageItem?.dataUrl,
  );
  // Display preview may show the inline cloud thumbnail until the original finishes downloading.
  const previewImageUrl = fullImageUrl ?? data.thumbnailDataUrl;
  const dragImageFileName = imageItem?.relativePathList?.[0];

  const handleDownload = useCallback(
    () => downloadPasteFiles(data, availableFiles, t("file_content_not_saved")),
    [data, availableFiles, t],
  );

  const handleDragStart = useCallback((e: React.DragEvent<HTMLDivElement>) => {
    if (data.pasteType === PasteTypeInt.FILE) {
      e.preventDefault();
      NotificationManager.warning(
        t("file_drag_not_supported"),
        isDownloadable ? undefined : t("file_content_not_saved"),
        3000,
        isDownloadable
          ? {
              label: t("download"),
              onClick: handleDownload,
            }
          : undefined,
      );
      return;
    }
    if (data.pasteType === PasteTypeInt.IMAGE) {
      if (!fullImageUrl || !dragImageFileName) {
        e.preventDefault();
        if (isDownloadable) {
          NotificationManager.warning(
            t("file_content_not_saved"),
            undefined,
            3000,
            {
              label: t("download"),
              onClick: handleDownload,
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
  }, [data.pasteType, dragText, fullImageUrl, dragImageFileName, isDownloadable, t, handleDownload]);

  const canDrag =
    !!dragText ||
    data.pasteType === PasteTypeInt.FILE ||
    (data.pasteType === PasteTypeInt.IMAGE && !!fullImageUrl && !!dragImageFileName);

  const handleContextMenu = useCallback((e: React.MouseEvent) => {
    e.preventDefault();
    const maxY = window.innerHeight - 90;
    const maxX = window.innerWidth - 160;
    setContextMenu({ x: Math.min(e.clientX, maxX), y: Math.min(e.clientY, maxY) });
  }, []);

  useEffect(() => {
    if (!contextMenu) return;
    const handleClick = (e: MouseEvent) => {
      if (menuRef.current && !menuRef.current.contains(e.target as Node)) setContextMenu(null);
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

  return (
    <>
      <div
        onClick={onClick}
        onContextMenu={handleContextMenu}
        draggable={canDrag}
        onDragStart={handleDragStart}
        className="flex flex-col aspect-square rounded-[14px] bg-m3-surface-container overflow-hidden cursor-pointer hover:bg-m3-surface-container-high transition-colors"
      >
        {/* Title Bar */}
        <GridTitle data={data} />

        {/* Content */}
        {renderContent(displayItem, previewImageUrl)}
      </div>

      {/* Context Menu */}
      {contextMenu && (
        <div
          ref={menuRef}
          className="fixed z-50 min-w-[140px] rounded-xl bg-m3-surface-bright shadow-lg border border-m3-outline-variant/20 py-1"
          style={{ left: contextMenu.x, top: contextMenu.y }}
        >
          {canCopy && (
            <button
              onClick={() => { setContextMenu(null); handleCopy(); }}
              className="flex items-center gap-3 w-full px-4 py-2.5 text-sm text-m3-on-surface hover:bg-m3-surface-container transition-colors"
            >
              <Copy size={16} className="text-m3-on-surface-variant" />
              <span>{t("copy")}</span>
            </button>
          )}
          {isDownloadable && (
            <button
              onClick={() => { setContextMenu(null); handleDownload(); }}
              className="flex items-center gap-3 w-full px-4 py-2.5 text-sm text-m3-on-surface hover:bg-m3-surface-container transition-colors"
            >
              <Download size={16} className="text-m3-on-surface-variant" />
              <span>{t("download")}</span>
            </button>
          )}
          {onDelete && (
            <button
              onClick={() => { setContextMenu(null); onDelete(); }}
              className="flex items-center gap-3 w-full px-4 py-2.5 text-sm text-m3-error hover:bg-m3-error-container/30 transition-colors"
            >
              <Trash2 size={16} />
              <span>{t("delete")}</span>
            </button>
          )}
        </div>
      )}
    </>
  );
}
