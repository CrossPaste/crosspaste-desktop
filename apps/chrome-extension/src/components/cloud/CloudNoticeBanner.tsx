import { AlertCircle, AlertTriangle, ExternalLink, X } from "lucide-react";
import { AppUrls } from "@/shared/app/app-urls";
import { openUrlInBrowser } from "@/shared/app/ui-support";
import { formatCloudNotice, type CloudSyncNotice } from "@/shared/cloud";
import { useI18n } from "@/shared/i18n/use-i18n";

interface Props {
  notice: CloudSyncNotice | null;
  onDismiss: () => void;
  compact?: boolean;
}

/**
 * Non-intrusive inline alert for 413 quota exceeded, 402 subscription required,
 * single-item cloud limits (2 MB text / 25 MB image / 100 MB file), or auto-upload threshold skips.
 */
export function CloudNoticeBanner({ notice, onDismiss, compact = false }: Props) {
  const t = useI18n();

  if (!notice) return null;

  const vm = formatCloudNotice(notice, t);
  const isError = vm.severity === "error";

  return (
    <div className={compact ? "px-3 pt-1 pb-1" : ""}>
      <div
        role={isError ? "alert" : "status"}
        className={`flex items-start gap-2.5 rounded-xl px-3 py-2.5 border text-xs leading-relaxed ${
          isError
            ? "bg-m3-error-container/80 border-m3-error/30 text-m3-on-surface"
            : "bg-m3-warning-container/80 border-m3-warning/30 text-m3-on-surface"
        }`}
      >
        {isError ? (
          <AlertCircle
            size={15}
            aria-hidden="true"
            className="text-m3-error shrink-0 mt-0.5"
          />
        ) : (
          <AlertTriangle
            size={15}
            aria-hidden="true"
            className="text-m3-warning shrink-0 mt-0.5"
          />
        )}

        <div className="flex-1 min-w-0 flex flex-col gap-1">
          <p className="font-medium text-m3-on-surface leading-snug">
            {vm.title}
          </p>
          {vm.detail && (
            <p className="text-[11px] text-m3-on-surface/80 break-words">
              {vm.detail}
            </p>
          )}
          {vm.showUpgradeLink && (
            <button
              type="button"
              onClick={() => openUrlInBrowser(AppUrls.cloudUrl)}
              className="inline-flex items-center gap-1 w-fit mt-0.5 text-[11px] font-semibold text-m3-primary hover:underline underline-offset-2"
            >
              <span>{t("account_cloud_upgrade")}</span>
              <ExternalLink size={11} aria-hidden="true" />
            </button>
          )}
        </div>

        <button
          type="button"
          onClick={onDismiss}
          aria-label={t("close")}
          className="flex items-center justify-center min-w-[24px] min-h-[24px] rounded-md text-m3-on-surface-variant hover:text-m3-on-surface hover:bg-m3-surface/60 transition-colors shrink-0"
        >
          <X size={13} aria-hidden="true" />
        </button>
      </div>
    </div>
  );
}
