import { useEffect, useMemo, useState } from "react";
import {
  AlertCircle,
  ArrowRight,
  Cloud,
  Download,
  ExternalLink,
  LogIn,
  RefreshCw,
  ShieldAlert,
  Trash2,
  Wifi,
  WifiOff,
} from "lucide-react";
import { ConfirmDialog } from "@/components/common/ConfirmDialog";
import { AppUrls } from "@/shared/app/app-urls";
import {
  openCrossPasteWebInBrowser,
  openUrlInBrowser,
} from "@/shared/app/ui-support";
import {
  deriveSubscriptionBadgeState,
  formatPlatformDisplayName,
  mapDeviceRemoveFailureKey,
  normalizePlatformKind,
  resolveSidePanelLinkStatus,
  sortCloudDevices,
  type CloudDevice,
} from "@/shared/cloud";
import {
  INITIAL_DESKTOP_CONFLICT_STATE,
  type DesktopConflictState,
} from "@/shared/conflict/desktop-conflict-types";
import { useCloudState } from "@/shared/hooks/use-cloud-state";
import { useI18n, useLanguageSettings } from "@/shared/i18n/use-i18n";
import { NotificationManager } from "@/shared/notification/notification-manager";
import { relativeTime } from "@/shared/utils/date";
import { PlatformBadgeIcon } from "./PlatformIcon";

interface Props {
  desktopConnected?: boolean;
  conflictState?: DesktopConflictState;
  onOpenAccount?: () => void;
}

function NativeAppBanner() {
  const t = useI18n();
  return (
    <div className="rounded-2xl bg-m3-surface-container p-3.5">
      <button
        type="button"
        onClick={() => {
          void openCrossPasteWebInBrowser("download");
        }}
        className="group relative flex items-center gap-3 w-full overflow-hidden rounded-[12px] px-3.5 py-2.5 text-left bg-gradient-to-r from-settings-indigo-bg via-settings-blue-bg to-settings-purple-bg ring-1 ring-settings-indigo/10 hover:ring-settings-indigo/30 hover:shadow-sm transition-shadow"
      >
        <div className="flex items-center justify-center w-9 h-9 rounded-[10px] bg-m3-surface/75 shrink-0 shadow-xs">
          <Download
            size={17}
            aria-hidden="true"
            className="text-settings-indigo"
          />
        </div>
        <div className="flex-1 min-w-0 flex flex-col gap-0.5">
          <span className="text-xs font-semibold text-m3-on-surface truncate">
            {t("get_native_app")}
          </span>
          <span className="text-[11px] text-m3-on-surface-variant truncate">
            {t("download")} · crosspaste.com
          </span>
        </div>
        <ArrowRight
          size={16}
          aria-hidden="true"
          className="text-settings-indigo shrink-0 transition-transform group-hover:translate-x-0.5"
        />
      </button>
    </div>
  );
}

export function DevicesView({
  desktopConnected,
  conflictState = INITIAL_DESKTOP_CONFLICT_STATE,
  onOpenAccount,
}: Props) {
  const t = useI18n();
  const { language } = useLanguageSettings();
  const {
    session,
    linkState,
    settings,
    devices,
    maxDevices,
    canManageDevices,
    refreshingDevices,
    refreshDevices,
    removeDevice,
  } = useCloudState();

  const [loadError, setLoadError] = useState<string | null>(null);
  const [removingDevice, setRemovingDevice] = useState<CloudDevice | null>(
    null,
  );
  const [removeBusy, setRemoveBusy] = useState(false);

  const isSignedIn =
    session.status === "Ready" || session.status === "SignedInNoPlan";

  useEffect(() => {
    if (!isSignedIn) {
      setLoadError(null);
      return;
    }
    let active = true;
    (async () => {
      const res = await refreshDevices();
      if (!active) return;
      if (!res.ok && res.kind === "failed") {
        setLoadError(
          res.failure.status === null
            ? t("account_network_error")
            : t("cloud_devices_load_failed"),
        );
      } else {
        setLoadError(null);
      }
    })();
    return () => {
      active = false;
    };
  }, [isSignedIn, refreshDevices, t]);

  const sortedDevices = useMemo(() => sortCloudDevices(devices), [devices]);

  const handleManualRefresh = async () => {
    const res = await refreshDevices();
    if (!res.ok && res.kind === "failed") {
      setLoadError(
        res.failure.status === null
          ? t("account_network_error")
          : t("cloud_devices_load_failed"),
      );
    } else {
      setLoadError(null);
    }
  };

  const handleConfirmRemove = async () => {
    if (!removingDevice) return;
    const target = removingDevice;
    setRemovingDevice(null);
    setRemoveBusy(true);
    const res = await removeDevice(target.deviceId);
    setRemoveBusy(false);

    if (res.ok) {
      NotificationManager.success(t("cloud_device_removed", target.name));
    } else if (res.kind === "failed") {
      NotificationManager.error(t(mapDeviceRemoveFailureKey(res.failure)));
    } else {
      NotificationManager.error(t("account_device_remove_failed"));
    }
  };

  if (!isSignedIn) {
    return (
      <div className="flex flex-col h-full overflow-y-auto px-4 py-4 gap-3.5">
        <div className="rounded-2xl bg-m3-surface-container p-5 flex flex-col gap-3.5">
          <div className="flex items-start gap-3">
            <div className="flex items-center justify-center w-10 h-10 rounded-xl bg-m3-primary-container shrink-0">
              <Cloud size={20} aria-hidden="true" className="text-m3-primary" />
            </div>
            <div className="flex flex-col gap-1 min-w-0">
              <span className="inline-flex items-center gap-1 w-fit rounded-full bg-m3-primary-container px-2.5 py-0.5 text-[11px] font-medium text-m3-on-primary-container">
                {t("device_channel_cloud")}
              </span>
              <h1 className="text-base font-semibold text-m3-on-surface leading-snug">
                {t("cloud_devices_sign_in_title")}
              </h1>
            </div>
          </div>

          <p className="text-xs text-m3-on-surface-variant leading-relaxed">
            {t("cloud_devices_sign_in_desc")}
          </p>

          <div className="flex flex-col gap-2 pt-0.5">
            {onOpenAccount && (
              <button
                type="button"
                onClick={onOpenAccount}
                className="flex items-center justify-center gap-2 w-full min-h-[38px] px-4 py-2 rounded-xl text-xs font-semibold bg-m3-primary text-m3-on-primary hover:opacity-95 transition-opacity"
              >
                <LogIn size={14} aria-hidden="true" />
                <span>{t("account_email_sign_in_title")}</span>
              </button>
            )}
            <button
              type="button"
              onClick={() => openUrlInBrowser(AppUrls.cloudUrl)}
              className="flex items-center justify-center gap-1.5 w-full min-h-[34px] px-3 py-1.5 rounded-xl text-xs font-medium bg-m3-surface text-m3-on-surface ring-1 ring-m3-outline-variant/60 hover:bg-m3-surface-container-high transition-colors"
            >
              <span>{t("cloud_learn_more_action")}</span>
              <ExternalLink size={12} aria-hidden="true" />
            </button>
          </div>
        </div>

        {!desktopConnected && <NativeAppBanner />}
      </div>
    );
  }

  const badgeState = deriveSubscriptionBadgeState(session);
  const resolvedLink = resolveSidePanelLinkStatus({
    session,
    settings,
    linkState,
    conflictState,
  });

  return (
    <div className="flex flex-col h-full overflow-y-auto px-4 py-4 gap-3">
      {/* Header bar: count + link status + refresh */}
      <div className="flex items-center justify-between gap-2">
        <div className="flex items-center gap-2 min-w-0">
          <h1 className="text-sm font-semibold text-m3-on-surface truncate">
            {t("my_devices")}
          </h1>
          <span className="inline-flex items-center rounded-full bg-m3-surface-container px-2 py-0.5 text-[11px] font-medium text-m3-on-surface-variant shrink-0">
            {sortedDevices.length} / {maxDevices}
          </span>
        </div>

        <div className="flex items-center gap-1.5 shrink-0">
          <span
            className={`inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[11px] font-medium ${
              resolvedLink === "connected"
                ? "bg-m3-success-container text-m3-success"
                : resolvedLink === "reconnecting" ||
                    resolvedLink === "paused_desktop_conflict"
                  ? "bg-m3-warning-container text-m3-warning"
                  : "bg-m3-surface-container text-m3-on-surface-variant"
            }`}
          >
            {resolvedLink === "connected" ? (
              <Wifi size={11} aria-hidden="true" />
            ) : resolvedLink === "paused_desktop_conflict" ? (
              <ShieldAlert size={11} aria-hidden="true" />
            ) : resolvedLink === "reconnecting" ? (
              <RefreshCw size={11} aria-hidden="true" className="animate-spin" />
            ) : (
              <WifiOff size={11} aria-hidden="true" />
            )}
            <span>
              {resolvedLink === "connected"
                ? t("cloud_sync_status_connected")
                : resolvedLink === "reconnecting"
                  ? t("cloud_sync_status_reconnecting")
                  : resolvedLink === "paused_desktop_conflict"
                    ? t("cloud_sync_status_paused_desktop_short")
                    : t("cloud_sync_status_inactive")}
            </span>
          </span>

          <button
            type="button"
            onClick={() => void handleManualRefresh()}
            disabled={refreshingDevices}
            aria-label={t("refresh")}
            className="flex items-center justify-center w-8 h-8 rounded-lg bg-m3-surface-container text-m3-on-surface-variant hover:text-m3-on-surface hover:bg-m3-surface-container-high transition-colors disabled:opacity-50"
          >
            <RefreshCw
              size={14}
              aria-hidden="true"
              className={refreshingDevices ? "animate-spin" : ""}
            />
          </button>
        </div>
      </div>

      {/* Unsubscribed / expired gentle prompt */}
      {badgeState !== "active" && (
        <div className="rounded-xl bg-m3-warning-container/70 border border-m3-warning/30 px-3.5 py-2.5 flex items-center justify-between gap-2 text-xs">
          <p className="text-m3-on-surface leading-snug">
            {t("cloud_sync_requires_subscription")}
          </p>
          <button
            type="button"
            onClick={() => openUrlInBrowser(AppUrls.cloudUrl)}
            className="inline-flex items-center gap-1 min-h-[26px] px-2.5 py-1 rounded-lg text-[11px] font-semibold bg-m3-primary text-m3-on-primary hover:opacity-95 transition-opacity shrink-0"
          >
            <span>{t("account_cloud_upgrade")}</span>
            <ExternalLink size={11} aria-hidden="true" />
          </button>
        </div>
      )}

      {/* Load error */}
      {loadError && (
        <div
          role="alert"
          className="rounded-xl bg-m3-error-container/75 border border-m3-error/30 px-3.5 py-2.5 flex items-center justify-between gap-2 text-xs"
        >
          <div className="flex items-center gap-2 min-w-0">
            <AlertCircle
              size={14}
              aria-hidden="true"
              className="text-m3-error shrink-0"
            />
            <span className="text-m3-on-surface truncate">{loadError}</span>
          </div>
          <button
            type="button"
            onClick={() => void handleManualRefresh()}
            className="min-h-[24px] px-2 py-0.5 rounded text-[11px] font-medium text-m3-primary hover:underline shrink-0"
          >
            {t("retry")}
          </button>
        </div>
      )}

      {/* Device list */}
      {refreshingDevices && sortedDevices.length === 0 ? (
        <div className="rounded-2xl bg-m3-surface-container p-6 flex items-center justify-center gap-2 text-xs text-m3-on-surface-variant">
          <RefreshCw size={14} aria-hidden="true" className="animate-spin" />
          <span>{t("loading")}</span>
        </div>
      ) : sortedDevices.length === 0 ? (
        <div className="rounded-2xl bg-m3-surface-container p-6 text-center flex flex-col items-center gap-2">
          <Cloud
            size={28}
            aria-hidden="true"
            className="text-m3-on-surface-variant/60"
          />
          <p className="text-xs text-m3-on-surface-variant">
            {t("cloud_devices_empty")}
          </p>
        </div>
      ) : (
        <ul
          role="list"
          className="flex flex-col rounded-2xl bg-m3-surface-container overflow-hidden divide-y divide-m3-outline-variant/40"
        >
          {sortedDevices.map((device) => {
            const platformKind = normalizePlatformKind(device.platform);
            const platformLabel = formatPlatformDisplayName(device.platform, t);
            const isOnline =
              device.online ||
              (device.isCurrent && linkState === "connected");
            const lastSeenLabel =
              device.lastSeenAt && device.lastSeenAt > 0
                ? relativeTime(device.lastSeenAt, language)
                : "";
            const presenceText = isOnline
              ? t("cloud_device_online")
              : lastSeenLabel
                ? t("cloud_device_last_seen", lastSeenLabel)
                : t("sync_status_disconnected");
            const showRemove =
              !device.isCurrent && device.canRemove && canManageDevices;

            return (
              <li
                key={device.deviceId}
                className="flex items-center gap-3 px-3.5 py-3"
              >
                <div className="relative shrink-0">
                  <PlatformBadgeIcon kind={platformKind} />
                  <span
                    aria-hidden="true"
                    className={`absolute -bottom-0.5 -end-0.5 w-2.5 h-2.5 rounded-full ring-2 ring-m3-surface-container ${
                      isOnline ? "bg-m3-success" : "bg-m3-outline"
                    }`}
                  />
                </div>

                <div className="flex-1 min-w-0 flex flex-col gap-0.5">
                  <div className="flex items-center gap-1.5 min-w-0">
                    <span className="text-sm font-medium text-m3-on-surface truncate">
                      {device.name}
                    </span>
                    {device.isCurrent && (
                      <span className="inline-flex items-center rounded-full bg-m3-primary-container px-1.5 py-0.5 text-[10px] font-medium text-m3-on-primary-container shrink-0">
                        {t("this_device")}
                      </span>
                    )}
                    {device.isOwner && !device.isCurrent && (
                      <span className="inline-flex items-center rounded-full bg-m3-surface-container-high px-1.5 py-0.5 text-[10px] font-medium text-m3-on-surface-variant shrink-0">
                        {t("account_device_owner")}
                      </span>
                    )}
                  </div>

                  <div className="flex flex-wrap items-center gap-x-1.5 text-[11px] text-m3-on-surface-variant">
                    <span>{platformLabel}</span>
                    <span aria-hidden="true">·</span>
                    <span className={isOnline ? "text-m3-success font-medium" : ""}>
                      {presenceText}
                    </span>
                  </div>
                </div>

                {showRemove && (
                  <button
                    type="button"
                    disabled={removeBusy}
                    onClick={() => setRemovingDevice(device)}
                    aria-label={t("cloud_device_remove_aria", device.name)}
                    title={t("remove_device")}
                    className="flex items-center justify-center min-w-[32px] min-h-[32px] rounded-lg text-m3-on-surface-variant hover:text-m3-error hover:bg-m3-error-container/40 transition-colors disabled:opacity-50 shrink-0"
                  >
                    <Trash2 size={15} aria-hidden="true" />
                  </button>
                )}
              </li>
            );
          })}
        </ul>
      )}

      {/* Owner-only note & 5-device limit hint */}
      <div className="flex flex-col gap-1 px-1 text-[11px] text-m3-on-surface-variant leading-relaxed">
        {!canManageDevices && <p>{t("account_device_manage_owner_only")}</p>}
        <p>{t("account_devices_limit_hint")}</p>
      </div>

      {!desktopConnected && <NativeAppBanner />}

      <ConfirmDialog
        open={removingDevice !== null}
        title={t("account_device_remove_confirm_title")}
        description={
          removingDevice
            ? `${removingDevice.name} — ${t("account_device_remove_confirm_message")}`
            : t("account_device_remove_confirm_message")
        }
        confirmLabel={t("remove")}
        cancelLabel={t("cancel")}
        tone="danger"
        busy={removeBusy}
        onCancel={() => setRemovingDevice(null)}
        onConfirm={() => void handleConfirmRemove()}
      />
    </div>
  );
}
