import { useState } from "react";
import { AlertTriangle, Monitor, ShieldCheck } from "lucide-react";
import type { DesktopConflictState } from "@/shared/conflict/desktop-conflict-types";
import { useI18n } from "@/shared/i18n/use-i18n";
import { ConfirmOverrideDialog } from "./ConfirmOverrideDialog";

interface Props {
  state: DesktopConflictState;
  onSetAllowOverride: (allow: boolean) => Promise<void>;
  onIgnoreHeuristicDevice: (deviceId: string) => Promise<void>;
  onDismissHeuristicConflict: () => Promise<void>;
}

/**
 * Prominent top warning banner displayed in the Side Panel whenever a same-machine
 * native CrossPaste Desktop app or duplicate same-OS cloud upload is detected.
 */
export function DesktopConflictBanner({
  state,
  onSetAllowOverride,
  onIgnoreHeuristicDevice,
  onDismissHeuristicConflict,
}: Props) {
  const t = useI18n();
  const [confirmOpen, setConfirmOpen] = useState(false);

  if (state.kind === "none") {
    return null;
  }

  const isHighRisk =
    state.kind === "desktop_cloud_duplicate_risk" ||
    state.kind === "heuristic_duplicate_detected";

  let title: string;
  let description: string;

  if (state.kind === "desktop_cloud_duplicate_risk") {
    title = t("desktop_conflict_banner_cloud_title");
    description =
      state.accountMatch === "different"
        ? t("desktop_conflict_banner_cloud_diff_account")
        : t("desktop_conflict_banner_cloud_desc");
  } else if (state.kind === "heuristic_duplicate_detected") {
    title = t("desktop_conflict_banner_heuristic_title");
    description = t(
      "desktop_conflict_banner_heuristic_desc",
      state.heuristicMatch?.originDeviceName || "CrossPaste Desktop",
    );
  } else {
    title = t("desktop_conflict_banner_local_title");
    description = state.allowSyncDespiteConflict
      ? t("desktop_conflict_banner_local_desc_override")
      : t("desktop_conflict_banner_local_desc");
  }

  const isHeuristic = state.kind === "heuristic_duplicate_detected";
  const statusLine = state.allowSyncDespiteConflict
    ? t("desktop_conflict_status_override_active")
    : isHeuristic
      ? t("desktop_conflict_status_heuristic_paused_readonly")
      : t("desktop_conflict_status_paused_readonly");

  return (
    <>
      <div className="px-3 pt-1 pb-1.5">
        <div
          role={isHighRisk ? "alert" : "status"}
          className={`flex flex-col gap-2 rounded-xl px-3.5 py-3 border text-xs leading-relaxed ${
            isHighRisk
              ? "bg-m3-error-container/85 border-m3-error/35 text-m3-on-surface"
              : "bg-m3-warning-container/85 border-m3-warning/35 text-m3-on-surface"
          }`}
        >
          <div className="flex items-start gap-2.5">
            {isHighRisk ? (
              <AlertTriangle
                size={16}
                aria-hidden="true"
                className="text-m3-error shrink-0 mt-0.5"
              />
            ) : (
              <Monitor
                size={16}
                aria-hidden="true"
                className="text-m3-warning shrink-0 mt-0.5"
              />
            )}
            <div className="flex-1 min-w-0 flex flex-col gap-1">
              <p className="font-semibold text-m3-on-surface leading-snug">
                {title}
              </p>
              <p className="text-m3-on-surface/90">{description}</p>
              <p className="text-[11px] text-m3-on-surface/80">{statusLine}</p>
            </div>
          </div>

          <div className="flex flex-wrap items-center gap-1.5 pl-6">
            {state.kind === "heuristic_duplicate_detected" &&
              state.heuristicMatch && (
                <>
                  <button
                    type="button"
                    onClick={() => {
                      void onIgnoreHeuristicDevice(
                        state.heuristicMatch!.originDeviceId,
                      );
                    }}
                    className="min-h-[26px] px-2.5 py-1 rounded-lg text-[11px] font-medium bg-m3-surface/90 text-m3-on-surface ring-1 ring-m3-outline-variant/60 hover:bg-m3-surface transition-colors"
                  >
                    {t("desktop_conflict_ignore_other_pc")}
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      void onDismissHeuristicConflict();
                    }}
                    className="min-h-[26px] px-2.5 py-1 rounded-lg text-[11px] font-medium bg-m3-surface/75 text-m3-on-surface hover:bg-m3-surface transition-colors"
                  >
                    {t("desktop_conflict_dismiss_heuristic")}
                  </button>
                </>
              )}

            {state.allowSyncDespiteConflict ? (
              <button
                type="button"
                onClick={() => {
                  void onSetAllowOverride(false);
                }}
                className="inline-flex items-center gap-1 min-h-[26px] px-2.5 py-1 rounded-lg text-[11px] font-medium bg-m3-surface text-m3-on-surface ring-1 ring-m3-outline-variant/60 hover:bg-m3-surface-container-high transition-colors"
              >
                <ShieldCheck size={13} aria-hidden="true" />
                <span>{t("desktop_conflict_restore_protection")}</span>
              </button>
            ) : (
              <button
                type="button"
                onClick={() => setConfirmOpen(true)}
                className="min-h-[26px] px-2 py-1 rounded-lg text-[11px] font-medium underline underline-offset-2 text-m3-on-surface/85 hover:text-m3-on-surface transition-colors"
              >
                {t("desktop_conflict_allow_anyway_action")}
              </button>
            )}
          </div>
        </div>
      </div>

      <ConfirmOverrideDialog
        open={confirmOpen}
        isHeuristic={isHeuristic}
        onCancel={() => setConfirmOpen(false)}
        onConfirm={() => {
          setConfirmOpen(false);
          void onSetAllowOverride(true);
        }}
      />
    </>
  );
}
