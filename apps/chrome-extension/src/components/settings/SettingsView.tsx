import { useEffect, useId, useRef, useState } from "react";
import {
  Globe,
  Palette,
  Info,
  ChevronDown,
  ChevronRight,
  Check,
  Cloud,
  Download,
  ArrowRight,
  ShieldAlert,
  ShieldCheck,
  ExternalLink,
  X,
} from "lucide-react";
import {
  useI18n,
  useLanguageSettings,
  SUPPORTED_LANGUAGES,
  getLanguageName,
} from "@/shared/i18n/use-i18n";
import { useTheme, type ThemeMode } from "@/shared/theme/use-theme";
import { AppUrls } from "@/shared/app/app-urls";
import {
  openCrossPasteWebInBrowser,
  openUrlInBrowser,
} from "@/shared/app/ui-support";
import { APP_VERSION } from "@/shared/app/version.generated";
import {
  MAX_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB,
  MIN_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB,
  deriveSubscriptionBadgeState,
  getAvatarInitial,
  resolveSidePanelLinkStatus,
  type CloudSyncSettings,
} from "@/shared/cloud";
import {
  INITIAL_DESKTOP_CONFLICT_STATE,
  type DesktopConflictState,
} from "@/shared/conflict/desktop-conflict-types";
import { useCloudState } from "@/shared/hooks/use-cloud-state";
import { NotificationManager } from "@/shared/notification/notification-manager";
import { ConfirmOverrideDialog } from "@/components/conflict/ConfirmOverrideDialog";
import { AboutView } from "./AboutView";

const AUTO_UPLOAD_PRESETS_MIB = [5, 10, 25, 50, 100] as const;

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
            className={`flex items-center justify-between ps-[66px] pe-4 py-2.5 text-sm transition-colors ${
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

// ─── Toggle Switch ──────────────────────────────────────────────────────

function SettingSwitch({
  checked,
  disabled,
  label,
  tone = "primary",
  onToggle,
}: {
  checked: boolean;
  disabled?: boolean;
  label: string;
  tone?: "primary" | "danger";
  onToggle: () => void;
}) {
  const activeBg = tone === "danger" ? "bg-m3-error" : "bg-m3-primary";
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={onToggle}
      className={`relative inline-flex h-6 w-11 shrink-0 items-center rounded-full transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-m3-primary disabled:opacity-45 ${
        checked ? activeBg : "bg-m3-outline-variant"
      }`}
    >
      <span
        className={`inline-block h-4 w-4 transform rounded-full bg-white shadow transition-transform ${
          checked ? "translate-x-6 rtl:-translate-x-6" : "translate-x-1 rtl:-translate-x-1"
        }`}
      />
    </button>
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
        <Download
          size={20}
          aria-hidden="true"
          className="text-settings-indigo"
        />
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

function Divider({ inset = true }: { inset?: boolean }) {
  return (
    <div className={inset ? "ps-[66px]" : "px-4"}>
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
  onOpenAccount?: () => void;
}

export function SettingsView({
  desktopConnected,
  conflictState = INITIAL_DESKTOP_CONFLICT_STATE,
  onSetAllowConflictOverride,
  onUnignoreHeuristicDevice,
  onOpenAccount,
}: Props) {
  const t = useI18n();
  const { language } = useLanguageSettings();
  const { session, linkState, settings, updateSettings } = useCloudState();
  const [showAbout, setShowAbout] = useState(false);
  const [showLanguages, setShowLanguages] = useState(false);
  const [confirmOverrideOpen, setConfirmOverrideOpen] = useState(false);
  const [draftUploadMaxMib, setDraftUploadMaxMib] = useState(
    settings.autoUploadMaxSizeMib,
  );
  const draftUploadMaxMibRef = useRef(settings.autoUploadMaxSizeMib);
  const committedUploadMaxMibRef = useRef(settings.autoUploadMaxSizeMib);
  const pendingRangeCommitRef = useRef(false);
  const inFlightThresholdCommitsRef = useRef(0);
  const uploadThresholdEditSeqRef = useRef(0);
  const mountedRef = useRef(true);
  const updateSettingsRef = useRef(updateSettings);
  updateSettingsRef.current = updateSettings;
  committedUploadMaxMibRef.current = settings.autoUploadMaxSizeMib;
  const tRef = useRef(t);
  tRef.current = t;
  const draggingRangeRef = useRef(false);
  const rangeDebounceTimerRef = useRef<number | null>(null);
  const autoUploadRangeId = useId();

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      if (rangeDebounceTimerRef.current !== null) {
        window.clearTimeout(rangeDebounceTimerRef.current);
        rangeDebounceTimerRef.current = null;
      }
      if (
        pendingRangeCommitRef.current &&
        (inFlightThresholdCommitsRef.current > 0 ||
          draftUploadMaxMibRef.current !== committedUploadMaxMibRef.current)
      ) {
        pendingRangeCommitRef.current = false;
        void updateSettingsRef.current({
          autoUploadMaxSizeMib: draftUploadMaxMibRef.current,
        }).then((res) => {
          if (!res.ok) {
            NotificationManager.error(tRef.current("cloud_settings_save_failed"));
          }
        });
      }
    };
  }, []);

  useEffect(() => {
    if (
      !draggingRangeRef.current &&
      !pendingRangeCommitRef.current &&
      inFlightThresholdCommitsRef.current === 0
    ) {
      draftUploadMaxMibRef.current = settings.autoUploadMaxSizeMib;
      setDraftUploadMaxMib(settings.autoUploadMaxSizeMib);
    }
  }, [settings.autoUploadMaxSizeMib]);

  const handleToggleCloudSetting = async (patch: Partial<CloudSyncSettings>) => {
    const res = await updateSettingsRef.current(patch);
    if (!res.ok) {
      NotificationManager.error(tRef.current("cloud_settings_save_failed"));
    }
  };

  const commitUploadMaxMib = async (value: number, force = false) => {
    if (rangeDebounceTimerRef.current !== null) {
      window.clearTimeout(rangeDebounceTimerRef.current);
      rangeDebounceTimerRef.current = null;
    }
    if (!force && !pendingRangeCommitRef.current) return;
    pendingRangeCommitRef.current = false;
    if (
      inFlightThresholdCommitsRef.current === 0 &&
      value === committedUploadMaxMibRef.current
    ) {
      return;
    }
    const seq = ++uploadThresholdEditSeqRef.current;
    inFlightThresholdCommitsRef.current += 1;
    let res;
    try {
      res = await updateSettingsRef.current({
        autoUploadMaxSizeMib: value,
      });
    } finally {
      inFlightThresholdCommitsRef.current = Math.max(
        0,
        inFlightThresholdCommitsRef.current - 1,
      );
    }
    if (!res.ok && seq === uploadThresholdEditSeqRef.current) {
      if (mountedRef.current) {
        const confirmed = committedUploadMaxMibRef.current;
        draftUploadMaxMibRef.current = confirmed;
        setDraftUploadMaxMib(confirmed);
      }
      NotificationManager.error(tRef.current("cloud_settings_save_failed"));
    }
  };

  if (showAbout) {
    return <AboutView onBack={() => setShowAbout(false)} />;
  }

  const isSignedIn =
    session.status === "Ready" || session.status === "SignedInNoPlan";
  const badgeState = deriveSubscriptionBadgeState(session);
  const isEntitled = isSignedIn && badgeState === "active";
  const resolvedLink = resolveSidePanelLinkStatus({
    session,
    settings,
    linkState,
    conflictState,
  });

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

  const accountSubtitle = !isSignedIn
    ? t("cloud_settings_account_signed_out_desc")
    : badgeState === "expired"
      ? t("cloud_subscription_status_expired")
      : badgeState !== "active"
        ? t("cloud_subscription_status_unsubscribed")
        : resolvedLink === "connected"
          ? `${t("cloud_subscription_status_active")} · ${t("cloud_sync_status_connected")}`
          : resolvedLink === "paused_desktop_conflict"
            ? t("cloud_sync_status_paused_desktop")
            : resolvedLink === "reconnecting"
              ? `${t("cloud_subscription_status_active")} · ${t("cloud_sync_status_reconnecting")}`
              : `${t("cloud_subscription_status_active")} · ${t(
                  settings.enableCloudSync
                    ? "cloud_sync_status_inactive"
                    : "cloud_sync_status_disabled",
                )}`;

  return (
    <div className="flex flex-col gap-3.5 h-full overflow-y-auto px-4 py-4">
      {/* Cloud Account Summary Entry */}
      {onOpenAccount && (
        <div className="flex flex-col gap-2">
          <span className="text-[13px] font-semibold text-m3-on-surface-variant">
            {t("account")}
          </span>
          <button
            type="button"
            onClick={onOpenAccount}
            className="flex items-center gap-3.5 px-4 py-3 rounded-[14px] bg-m3-surface-container hover:bg-m3-surface-container-high transition-colors text-left"
          >
            <div
              aria-hidden="true"
              className={`flex items-center justify-center w-9 h-9 rounded-full shrink-0 text-sm font-semibold ${
                isSignedIn
                  ? "bg-m3-primary-container text-m3-on-primary-container"
                  : "bg-settings-blue-bg text-settings-blue"
              }`}
            >
              {isSignedIn ? (
                getAvatarInitial(session.email)
              ) : (
                <Cloud size={18} />
              )}
            </div>
            <div className="flex-1 min-w-0 flex flex-col gap-0.5">
              <span className="text-sm font-medium text-m3-on-surface truncate">
                {isSignedIn
                  ? session.email || t("account")
                  : t("account_email_sign_in_title")}
              </span>
              <span className="text-xs text-m3-on-surface-variant truncate">
                {accountSubtitle}
              </span>
            </div>
            <ChevronRight
              size={18}
              aria-hidden="true"
              className="text-m3-on-surface-variant shrink-0"
            />
          </button>
        </div>
      )}

      {/* Cloud Clipboard Sync Settings Section */}
      <div className="flex flex-col gap-2">
        <span className="text-[13px] font-semibold text-m3-on-surface-variant">
          {t("cloud_sync_settings")}
        </span>

        <div className="flex flex-col rounded-[14px] bg-m3-surface-container overflow-hidden">
          {!isEntitled && (
            <>
              <div className="flex items-center justify-between gap-2 px-4 py-2.5 bg-m3-warning-container/45 text-xs">
                <span className="text-m3-on-surface leading-snug">
                  {t("cloud_sync_requires_subscription")}
                </span>
                <button
                  type="button"
                  onClick={() => openUrlInBrowser(AppUrls.cloudUrl)}
                  className="inline-flex items-center gap-1 min-h-[24px] px-2 py-0.5 rounded-md text-[11px] font-semibold text-m3-primary hover:underline shrink-0"
                >
                  <span>{t("account_cloud_upgrade")}</span>
                  <ExternalLink size={11} aria-hidden="true" />
                </button>
              </div>
              <Divider inset={false} />
            </>
          )}

          {/* Master Cloud Sync toggle */}
          <div className="flex items-center gap-3 px-4 py-3">
            <div className="flex-1 min-w-0 flex flex-col gap-0.5">
              <span className="text-sm font-medium text-m3-on-surface">
                {t("cloud_sync_enable")}
              </span>
              <span className="text-xs text-m3-on-surface-variant leading-relaxed">
                {t("cloud_sync_enable_ext_desc")}
              </span>
            </div>
            <SettingSwitch
              checked={settings.enableCloudSync}
              disabled={!isEntitled}
              label={t("cloud_sync_enable")}
              onToggle={() => {
                void handleToggleCloudSetting({
                  enableCloudSync: !settings.enableCloudSync,
                });
              }}
            />
          </div>

          <Divider inset={false} />

          {/* Auto-write remote cloud items to system clipboard */}
          <div className="flex items-center gap-3 px-4 py-3">
            <div className="flex-1 min-w-0 flex flex-col gap-0.5">
              <span className="text-sm font-medium text-m3-on-surface">
                {t("cloud_sync_auto_write_clipboard")}
              </span>
              <span className="text-xs text-m3-on-surface-variant leading-relaxed">
                {t("cloud_sync_auto_write_clipboard_desc")}
              </span>
            </div>
            <SettingSwitch
              checked={settings.autoWriteRemoteToClipboard}
              disabled={!isEntitled || !settings.enableCloudSync}
              label={t("cloud_sync_auto_write_clipboard")}
              onToggle={() => {
                void handleToggleCloudSetting({
                  autoWriteRemoteToClipboard:
                    !settings.autoWriteRemoteToClipboard,
                });
              }}
            />
          </div>

          <Divider inset={false} />

          {/* Auto-download original images */}
          <div className="flex items-center gap-3 px-4 py-3">
            <div className="flex-1 min-w-0 flex flex-col gap-0.5">
              <span className="text-sm font-medium text-m3-on-surface">
                {t("cloud_sync_auto_download_original")}
              </span>
              <span className="text-xs text-m3-on-surface-variant leading-relaxed">
                {t("cloud_sync_auto_download_original_desc")}
              </span>
            </div>
            <SettingSwitch
              checked={settings.autoDownloadOriginalImage}
              disabled={!isEntitled || !settings.enableCloudSync}
              label={t("cloud_sync_auto_download_original")}
              onToggle={() => {
                void handleToggleCloudSetting({
                  autoDownloadOriginalImage: !settings.autoDownloadOriginalImage,
                });
              }}
            />
          </div>

          <Divider inset={false} />

          {/* Auto-upload max size threshold (1 - 100 MB) */}
          <div className="flex flex-col gap-2 px-4 py-3">
            <div className="flex items-center justify-between gap-2">
              <label
                htmlFor={autoUploadRangeId}
                className="text-sm font-medium text-m3-on-surface"
              >
                {t("cloud_sync_auto_upload_max_size")}
              </label>
              <span className="inline-flex items-center rounded-md bg-m3-surface px-2 py-0.5 text-xs font-mono font-semibold text-m3-primary ring-1 ring-m3-outline-variant/60">
                {draftUploadMaxMib} MB
              </span>
            </div>
            <p className="text-xs text-m3-on-surface-variant leading-relaxed">
              {t("cloud_sync_auto_upload_max_size_ext_desc")}
            </p>
            <input
              id={autoUploadRangeId}
              type="range"
              min={MIN_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB}
              max={MAX_CLOUD_AUTO_UPLOAD_MAX_SIZE_MIB}
              step={1}
              disabled={!isEntitled || !settings.enableCloudSync}
              value={draftUploadMaxMib}
              onPointerDown={() => {
                draggingRangeRef.current = true;
              }}
              onChange={(e) => {
                const next = Number(e.target.value);
                if (!Number.isFinite(next)) return;
                uploadThresholdEditSeqRef.current += 1;
                draftUploadMaxMibRef.current = next;
                pendingRangeCommitRef.current = true;
                setDraftUploadMaxMib(next);
                if (!draggingRangeRef.current) {
                  if (rangeDebounceTimerRef.current !== null) {
                    window.clearTimeout(rangeDebounceTimerRef.current);
                  }
                  rangeDebounceTimerRef.current = window.setTimeout(() => {
                    void commitUploadMaxMib(draftUploadMaxMibRef.current);
                  }, 250);
                }
              }}
              onPointerUp={() => {
                if (!draggingRangeRef.current) return;
                draggingRangeRef.current = false;
                void commitUploadMaxMib(draftUploadMaxMibRef.current);
              }}
              onPointerCancel={() => {
                if (!draggingRangeRef.current) return;
                draggingRangeRef.current = false;
                void commitUploadMaxMib(draftUploadMaxMibRef.current);
              }}
              onKeyUp={() => {
                void commitUploadMaxMib(draftUploadMaxMibRef.current);
              }}
              onBlur={() => {
                draggingRangeRef.current = false;
                void commitUploadMaxMib(draftUploadMaxMibRef.current);
              }}
              className="cp-range w-full disabled:opacity-45"
            />
            <div className="flex items-center justify-between gap-1 pt-0.5">
              {AUTO_UPLOAD_PRESETS_MIB.map((preset) => {
                const active = draftUploadMaxMib === preset;
                return (
                  <button
                    key={preset}
                    type="button"
                    disabled={!isEntitled || !settings.enableCloudSync}
                    onClick={() => {
                      draggingRangeRef.current = false;
                      uploadThresholdEditSeqRef.current += 1;
                      draftUploadMaxMibRef.current = preset;
                      pendingRangeCommitRef.current = true;
                      setDraftUploadMaxMib(preset);
                      void commitUploadMaxMib(preset, true);
                    }}
                    className={`flex-1 min-h-[26px] rounded-lg text-[11px] font-medium transition-colors disabled:opacity-45 ${
                      active
                        ? "bg-m3-primary text-m3-on-primary"
                        : "bg-m3-surface text-m3-on-surface-variant hover:text-m3-on-surface"
                    }`}
                  >
                    {preset} MB
                  </button>
                );
              })}
            </div>
          </div>
        </div>
      </div>

      {/* Desktop Conflict Protection Section */}
      <div className="flex flex-col gap-2">
        <span className="text-[13px] font-semibold text-m3-on-surface-variant">
          {t("desktop_conflict_settings_section")}
        </span>

        <div className="flex flex-col rounded-[14px] bg-m3-surface-container overflow-hidden">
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

          <Divider inset={false} />

          <div className="flex items-center gap-3 px-4 py-3">
            <div className="flex-1 min-w-0 flex flex-col gap-0.5">
              <span className="text-sm font-medium text-m3-on-surface">
                {t("desktop_conflict_override_toggle_label")}
              </span>
              <span className="text-xs text-m3-on-surface-variant leading-relaxed">
                {t("desktop_conflict_override_toggle_desc")}
              </span>
            </div>
            <SettingSwitch
              checked={allowOverride}
              label={t("desktop_conflict_override_toggle_label")}
              tone="danger"
              onToggle={handleToggleOverride}
            />
          </div>

          {conflictState.ignoredHeuristicDevices.length > 0 && (
            <>
              <Divider inset={false} />
              <div className="flex flex-col gap-2 px-4 py-3">
                <span className="text-xs font-medium text-m3-on-surface-variant">
                  {t("desktop_conflict_ignored_devices_title")}
                </span>
                <ul role="list" className="flex flex-col gap-1.5">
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

      {/* General Section */}
      <div className="flex flex-col gap-2">
        <span className="text-[13px] font-semibold text-m3-on-surface-variant">
          {t("general")}
        </span>

        <div className="flex flex-col rounded-[14px] bg-m3-surface-container overflow-hidden">
          <button
            type="button"
            aria-expanded={showLanguages}
            onClick={() => setShowLanguages(!showLanguages)}
            className="flex items-center gap-3.5 px-4 py-3 hover:bg-m3-surface-container-high transition-colors"
          >
            <div className="flex items-center justify-center w-9 h-9 rounded-[10px] bg-settings-indigo-bg shrink-0">
              <Globe
                size={18}
                aria-hidden="true"
                className="text-settings-indigo"
              />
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

          <div className="flex items-center gap-3.5 px-4 py-3">
            <div className="flex items-center justify-center w-9 h-9 rounded-[10px] bg-settings-purple-bg shrink-0">
              <Palette
                size={18}
                aria-hidden="true"
                className="text-settings-purple"
              />
            </div>
            <div className="flex-1 min-w-0 flex flex-col gap-1.5">
              <span className="text-sm font-medium text-m3-on-surface">
                {t("theme")}
              </span>
              <ThemeSegmentedControl />
            </div>
          </div>

          <Divider />

          <button
            type="button"
            onClick={() => setShowAbout(true)}
            className="flex items-center gap-3.5 px-4 py-3 hover:bg-m3-surface-container-high transition-colors"
          >
            <div className="flex items-center justify-center w-9 h-9 rounded-[10px] bg-settings-blue-bg shrink-0">
              <Info
                size={18}
                aria-hidden="true"
                className="text-settings-blue"
              />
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

      {!desktopConnected && (
        <div className="pt-0.5 pb-1">
          <DownloadBanner />
        </div>
      )}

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
