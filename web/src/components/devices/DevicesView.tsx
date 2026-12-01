import { ArrowRight, Cloud, Download, ShieldAlert } from "lucide-react";
import { openCrossPasteWebInBrowser } from "@/shared/app/ui-support";
import { useI18n } from "@/shared/i18n/use-i18n";

interface Props {
  desktopConnected?: boolean;
}

export function DevicesView({ desktopConnected }: Props) {
  const t = useI18n();

  return (
    <div className="flex flex-col h-full overflow-y-auto px-5 py-4 gap-4">
      {/* Main notice card */}
      <div className="rounded-2xl bg-m3-surface-container p-5 flex flex-col gap-4">
        <div className="flex items-start gap-3">
          <div className="flex items-center justify-center w-10 h-10 rounded-xl bg-m3-primary-container shrink-0">
            <Cloud size={20} className="text-m3-primary" />
          </div>
          <div className="flex flex-col gap-1 min-w-0">
            <span className="inline-flex items-center gap-1.5 w-fit rounded-full bg-m3-primary-container px-2.5 py-0.5 text-[11px] font-medium text-m3-primary">
              {t("sync_retired_cloud_badge")}
            </span>
            <h2 className="text-base font-semibold text-m3-on-surface leading-snug">
              {t("sync_retired_title")}
            </h2>
          </div>
        </div>

        <div className="flex flex-col gap-2.5 text-xs text-m3-on-surface-variant leading-relaxed">
          <div className="flex items-start gap-2 rounded-xl bg-m3-warning-container/60 text-m3-on-surface p-3">
            <ShieldAlert size={16} className="text-m3-warning shrink-0 mt-0.5" />
            <p>{t("sync_retired_apology")}</p>
          </div>
          <p>{t("sync_retired_local_only")}</p>
          <p>{t("sync_retired_cloud_coming")}</p>
        </div>
      </div>

      {/* Desktop client recommendation */}
      {!desktopConnected && (
        <div className="rounded-2xl bg-m3-surface-container p-4 flex flex-col gap-3">
          <p className="text-xs text-m3-on-surface-variant leading-relaxed">
            {t("sync_retired_desktop_hint")}
          </p>
          <button
            type="button"
            onClick={() => {
              void openCrossPasteWebInBrowser("download");
            }}
            className="group relative flex items-center gap-3 w-full overflow-hidden rounded-[14px] px-4 py-3 text-left bg-gradient-to-r from-settings-indigo-bg via-settings-blue-bg to-settings-purple-bg ring-1 ring-settings-indigo/10 hover:ring-settings-indigo/30 hover:shadow-md shadow-sm transition-shadow"
          >
            <div className="flex items-center justify-center w-9 h-9 rounded-[10px] bg-m3-surface/70 shrink-0 shadow-sm">
              <Download size={18} className="text-settings-indigo" />
            </div>
            <div className="flex-1 min-w-0 flex flex-col gap-0.5">
              <span className="text-sm font-semibold text-m3-on-surface truncate">
                {t("get_native_app")}
              </span>
              <span className="text-xs text-m3-on-surface-variant truncate">
                {t("download")} · crosspaste.com
              </span>
            </div>
            <ArrowRight
              size={18}
              className="text-settings-indigo shrink-0 transition-transform group-hover:translate-x-0.5"
            />
          </button>
        </div>
      )}
    </div>
  );
}
