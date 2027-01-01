import { useState } from "react";
import {
  Globe,
  Palette,
  Info,
  ChevronDown,
  ChevronRight,
  Check,
  Download,
  ArrowRight,
  ShieldAlert,
  ShieldCheck,
  X,
} from "lucide-react";
import {
  useI18n,
  useLanguageSettings,
  SUPPORTED_LANGUAGES,
  getLanguageName,
} from "@/shared/i18n/use-i18n";
import { useTheme, type ThemeMode } from "@/shared/theme/use-theme";
import { openCrossPasteWebInBrowser } from "@/shared/app/ui-support";
import { APP_VERSION } from "@/shared/app/version.generated";
import {
  INITIAL_DESKTOP_CONFLICT_STATE,
  type DesktopConflictState,
} from "@/shared/conflict/desktop-conflict-types";
import { ConfirmOverrideDialog } from "@/components/conflict/ConfirmOverrideDialog";
import { AboutView } from "./AboutView";

// ─── Segmented Control ──────────────────────────────────────────────────

const THEME_OPTIONS: { mode: ThemeMode; labelKey: string }[] = [
  { mode: "light", labelKey: "light" },
  { mode: "system", labelKey: "system" },
  { mode: "dark", labelKey: "dark" },
];

function ThemeSegmentedControl() {
  const t = useI18n();
  const { themeMode, setThemeMode } = useTheme();

  return (
    <div className="flex rounded-[10px] bg-m3-outline-variant/30 p-0.5 gap-0.5">
      {THEME_OPTIONS.map(({ mode, labelKey }) => {
        const isActive = themeMode === mode;
        return (
          <button
            key={mode}
            type="button"
            onClick={(e) => {
              e.stopPropagation();
              setThemeMode(mode);
            }}
            className={`flex-1 flex items-center justify-center gap-1 py-1.5 rounded-[8px] text-xs font-medium transition-colors ${
              isActive
                ? "bg-m3-surface text-m3-on-surface shadow-sm"
                : "text-m3-on-surface-variant hover:text-m3-on-surface"
            }`}
          >
            {isActive && <Check size={12} aria-hidden="true" />}
            <span>{t(labelKey)}</span>
          </button>
        );
      })}
    </div>
  );
}

// ─── Language Dropdown ──────────────────────────────────────────────────

function LanguageDropdown({ onClose }: { onClose: () => void }) {
  const { language, setLanguage } = useLanguageSettings();

  return (
    <div className="flex flex-col">
      {SUPPORTED_LANGUAGES.map((code) => {
        const isActive = code === language;
        return (
          <button
            key={code}
            type="button"
            onClick={() => {
              setLanguage(code);
              onClose();
            }}
            className={`flex items-center justify-between pl-[66px] pr-4 py-2.5 text-sm transition-colors ${
              isActive
                ? "bg-m3-primary-container/50"
                : "hover:bg-m3-surface-container-high"
            }`}
          >
            <span
              className={`font-medium ${isActive ? "text-m3-primary" : "text-m3-on-surface"}`}
            >
              {getLanguageName(code)}
            </span>
            {isActive && (
              <Check size={14} aria-hidden="true" className="text-m3-primary" />
            )}
          </button>
        );
      })}
    </div>
  );
}

// ─── Download Banner ────────────────────────────────────────────────────

function DownloadBanner() {
  const t = useI18n();
  return (
    <button
      type="button"
      onClick={() => {
        void openCrossPasteWebInBrowser("download");
      }}
      className="group relative flex items-center gap-3 w-full overflow-hidden rounded-[14px] px-4 py-3 text-left bg-gradient-to-r from-settings-indigo-bg via-settings-blue-bg to-settings-purple-bg ring-1 ring-settings-indigo/10 hover:ring-settings-indigo/30 hover:shadow-md shadow-sm transition-shadow"
    >
      <div className="flex items-center justify-center w-10 h-10 rounded-[12px] bg-m3-surface/70 shrink-0 shadow-sm">
        <Download size={20} aria-hidden="true" className="text-settings-indigo" />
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
        aria-hidden="true"
        className="text-settings-indigo shrink-0 transition-transform group-hover:translate-x-0.5"
      />
    </button>
  );
}

// ─── Divider ────────────────────────────────────────────────────────────

function Divider() {
  return (
    <div className="pl-[66px]">
      <div className="h-px bg-m3-outline-variant/50" />
    </div>
  );
}

// ─── Main View ──────────────────────────────────────────────────────────

interface Props {
  desktopConnected?: boolean;
  conflictState?: DesktopConflictState;
  onSetAllowConflictOverride?: (allow: boolean) => Promise<void>;
  onUnignoreHeuristicDevice?: (deviceId: string) => Promise<void>;
}

export function SettingsView({
  desktopConnected,
  conflictState = INITIAL_DESKTOP_CONFLICT_STATE,
  onSetAllowConflictOverride,
  onUnignoreHeuristicDevice,
}: Props) {
  const t = useI18n();
  const { language } = useLanguageSettings();
  const [showAbout, setShowAbout] = useState(false);
  const [showLanguages, setShowLanguages] = useState(false);
  const [confirmOverrideOpen, setConfirmOverrideOpen] = useState(false);

  if (showAbout) {
    return <AboutView onBack={() => setShowAbout(false)} />;
  }

  const isConflictActive = conflictState.kind !== "none";
  const allowOverride = conflictState.allowSyncDespiteConflict;

  let conflictStatusText: string;
  if (!isConflictActive) {
    conflictStatusText = t("desktop_conflict_settings_status_clear");
  } else if (allowOverride) {
    conflictStatusText = t("desktop_conflict_settings_status_override");
  } else if (conflictState.kind === "desktop_cloud_duplicate_risk") {
    conflictStatusText = t("desktop_conflict_settings_status_cloud_paused");
  } else if (conflictState.kind === "heuristic_duplicate_detected") {
    conflictStatusText = t("desktop_conflict_settings_status_heuristic_paused");
  } else {
    conflictStatusText = t("desktop_conflict_settings_status_local_paused");
  }

  const handleToggleOverride = () => {
    if (!onSetAllowConflictOverride) return;
    if (allowOverride) {
      void onSetAllowConflictOverride(false);
    } else {
      setConfirmOverrideOpen(true);
    }
  };

  return (
    <div className="flex flex-col gap-3 h-full overflow-y-auto px-5 py-4">
      {!desktopConnected && (
        <div className="pb-1">
          <DownloadBanner />
        </div>
      )}

      {/* General Section */}
      <div className="flex flex-col gap-2">
        <span className="text-[13px] font-semibold text-m3-on-surface-variant">
          {t("general")}
        </span>

        <div className="flex flex-col rounded-[14px] bg-m3-surface-container overflow-hidden">
          {/* Language */}
          <button
            type="button"
            onClick={() => setShowLanguages(!showLanguages)}
            className="flex items-center gap-3.5 px-4 py-3 hover:bg-m3-surface-container-high transition-colors"
          >
            <div className="flex items-center justify-center w-9 h-9 rounded-[10px] bg-settings-indigo-bg shrink-0">
              <Globe size={18} aria-hidden="true" className="text-settings-indigo" />
            </div>
            <div className="flex-1 min-w-0 flex flex-col gap-0.5 text-left">
              <span className="text-sm font-medium text-m3-on-surface">
                {t("language")}
              </span>
              <span className="text-xs text-m3-on-surface-variant">
                {getLanguageName(language)}
              </span>
            </div>
            <ChevronDown
              size={18}
              aria-hidden="true"
              className={`text-m3-on-surface-variant transition-transform ${showLanguages ? "rotate-180" : ""}`}
            />
          </button>

          {showLanguages && (
            <>
              <Divider />
              <LanguageDropdown onClose={() => setShowLanguages(false)} />
            </>
          )}

          <Divider />

          {/* Theme */}
          <div className="flex items-center gap-3.5 px-4 py-3">
            <div className="flex items-center justify-center w-9 h-9 rounded-[10px] bg-settings-purple-bg shrink-0">
              <Palette size={18} aria-hidden="true" className="text-settings-purple" />
            </div>
            <div className="flex-1 min-w-0 flex flex-col gap-1.5">
              <span className="text-sm font-medium text-m3-on-surface">
                {t("theme")}
              </span>
              <ThemeSegmentedControl />
            </div>
          </div>

          <Divider />

          {/* About */}
          <button
            type="button"
            onClick={() => setShowAbout(true)}
            className="flex items-center gap-3.5 px-4 py-3 hover:bg-m3-surface-container-high transition-colors"
          >
            <div className="flex items-center justify-center w-9 h-9 rounded-[10px] bg-settings-blue-bg shrink-0">
              <Info size={18} aria-hidden="true" className="text-settings-blue" />
            </div>
            <div className="flex-1 min-w-0 flex flex-col gap-0.5 text-left">
              <span className="text-sm font-medium text-m3-on-surface">
                {t("about")}
              </span>
              <span className="text-xs text-m3-on-surface-variant">
                v{APP_VERSION}
              </span>
            </div>
            <ChevronRight
              size={18}
              aria-hidden="true"
              className="text-m3-on-surface-variant"
            />
          </button>
        </div>
      </div>

      {/* Desktop Conflict Protection Section */}
      <div className="flex flex-col gap-2">
        <span className="text-[13px] font-semibold text-m3-on-surface-variant">
          {t("desktop_conflict_settings_section")}
        </span>

        <div className="flex flex-col rounded-[14px] bg-m3-surface-container overflow-hidden">
          {/* Status summary */}
          <div className="flex items-start gap-3.5 px-4 py-3">
            <div
              className={`flex items-center justify-center w-9 h-9 rounded-[10px] shrink-0 ${
                isConflictActive
                  ? "bg-settings-red-bg text-settings-red"
                  : "bg-settings-green-bg text-settings-green"
              }`}
            >
              {isConflictActive ? (
                <ShieldAlert size={18} aria-hidden="true" />
              ) : (
                <ShieldCheck size={18} aria-hidden="true" />
              )}
            </div>
            <div className="flex-1 min-w-0 flex flex-col gap-0.5">
              <span className="text-sm font-medium text-m3-on-surface">
                {conflictStatusText}
              </span>
              <span className="text-xs text-m3-on-surface-variant leading-relaxed">
                {t(
                  conflictState.kind === "heuristic_duplicate_detected"
                    ? "desktop_conflict_heuristic_resume_hint"
                    : "desktop_conflict_auto_resume_hint",
                )}
              </span>
            </div>
          </div>

          <Divider />

          {/* Secondary-confirmed override toggle */}
          <div className="flex items-center gap-3 px-4 py-3">
            <div className="flex-1 min-w-0 flex flex-col gap-0.5">
              <span className="text-sm font-medium text-m3-on-surface">
                {t("desktop_conflict_override_toggle_label")}
              </span>
              <span className="text-xs text-m3-on-surface-variant leading-relaxed">
                {t("desktop_conflict_override_toggle_desc")}
              </span>
            </div>
            <button
              type="button"
              role="switch"
              aria-checked={allowOverride}
              aria-label={t("desktop_conflict_override_toggle_label")}
              onClick={handleToggleOverride}
              className={`relative inline-flex h-6 w-11 shrink-0 items-center rounded-full transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-m3-primary ${
                allowOverride ? "bg-m3-error" : "bg-m3-outline-variant"
              }`}
            >
              <span
                className={`inline-block h-4 w-4 transform rounded-full bg-white shadow transition-transform ${
                  allowOverride ? "translate-x-6" : "translate-x-1"
                }`}
              />
            </button>
          </div>

          {/* Ignored "another PC" devices */}
          {conflictState.ignoredHeuristicDevices.length > 0 && (
            <>
              <Divider />
              <div className="flex flex-col gap-2 px-4 py-3">
                <span className="text-xs font-medium text-m3-on-surface-variant">
                  {t("desktop_conflict_ignored_devices_title")}
                </span>
                <ul className="flex flex-col gap-1.5">
                  {conflictState.ignoredHeuristicDevices.map((dev) => (
                    <li
                      key={dev.deviceId}
                      className="flex items-center justify-between gap-2 rounded-lg bg-m3-surface px-2.5 py-1.5 text-xs"
                    >
                      <span className="truncate text-m3-on-surface">
                        {dev.deviceName || dev.deviceId} ({dev.platform})
                      </span>
                      {onUnignoreHeuristicDevice && (
                        <button
                          type="button"
                          onClick={() => {
                            void onUnignoreHeuristicDevice(dev.deviceId);
                          }}
                          aria-label={`${t("desktop_conflict_remove_ignored")} ${dev.deviceName || dev.deviceId}`}
                          className="inline-flex items-center gap-1 min-h-[24px] px-1.5 py-0.5 rounded text-[11px] text-m3-on-surface-variant hover:text-m3-error hover:bg-m3-error-container/50 transition-colors shrink-0"
                        >
                          <X size={12} aria-hidden="true" />
                          <span>{t("desktop_conflict_remove_ignored")}</span>
                        </button>
                      )}
                    </li>
                  ))}
                </ul>
              </div>
            </>
          )}
        </div>
      </div>

      <ConfirmOverrideDialog
        open={confirmOverrideOpen}
        isHeuristic={conflictState.kind === "heuristic_duplicate_detected"}
        onCancel={() => setConfirmOverrideOpen(false)}
        onConfirm={() => {
          setConfirmOverrideOpen(false);
          void onSetAllowConflictOverride?.(true);
        }}
      />
    </div>
  );
}
