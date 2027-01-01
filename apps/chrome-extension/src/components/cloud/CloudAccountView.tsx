import { useEffect, useId, useState } from "react";
import {
  AlertTriangle,
  Cloud,
  CreditCard,
  ExternalLink,
  HardDrive,
  LogOut,
  RefreshCw,
  RotateCw,
  ShieldAlert,
  Sparkles,
  Wifi,
  WifiOff,
} from "lucide-react";
import { ConfirmDialog } from "@/components/common/ConfirmDialog";
import { AppUrls } from "@/shared/app/app-urls";
import { openUrlInBrowser } from "@/shared/app/ui-support";
import {
  computeRemainingDays,
  computeStorageUsage,
  deriveSubscriptionBadgeState,
  formatEntitlementEndDate,
  getAvatarInitial,
  getPlanI18nKey,
  resolveSidePanelLinkStatus,
  type SidePanelLinkStatus,
  type SubscriptionBadgeState,
} from "@/shared/cloud";
import {
  INITIAL_DESKTOP_CONFLICT_STATE,
  type DesktopConflictState,
} from "@/shared/conflict/desktop-conflict-types";
import { useCloudState } from "@/shared/hooks/use-cloud-state";
import { useI18n } from "@/shared/i18n/use-i18n";
import { NotificationManager } from "@/shared/notification/notification-manager";
import { CloudNoticeBanner } from "./CloudNoticeBanner";
import { EmailLoginCard } from "./EmailLoginCard";

interface Props {
  conflictState?: DesktopConflictState;
}

function SubscriptionBadge({ state }: { state: SubscriptionBadgeState }) {
  const t = useI18n();
  if (state === "active") {
    return (
      <span className="inline-flex items-center gap-1 rounded-full bg-m3-success-container px-2 py-0.5 text-[11px] font-medium text-m3-success">
        <span className="w-1.5 h-1.5 rounded-full bg-m3-success" aria-hidden="true" />
        <span>{t("cloud_subscription_status_active")}</span>
      </span>
    );
  }
  if (state === "expired") {
    return (
      <span className="inline-flex items-center gap-1 rounded-full bg-m3-error-container px-2 py-0.5 text-[11px] font-medium text-m3-error">
        <span className="w-1.5 h-1.5 rounded-full bg-m3-error" aria-hidden="true" />
        <span>{t("cloud_subscription_status_expired")}</span>
      </span>
    );
  }
  return (
    <span className="inline-flex items-center gap-1 rounded-full bg-m3-warning-container px-2 py-0.5 text-[11px] font-medium text-m3-warning">
      <span className="w-1.5 h-1.5 rounded-full bg-m3-warning" aria-hidden="true" />
      <span>{t("cloud_subscription_status_unsubscribed")}</span>
    </span>
  );
}

function LinkStatusIndicator({
  status,
  syncEnabled,
  badgeState,
}: {
  status: SidePanelLinkStatus;
  syncEnabled: boolean;
  badgeState: SubscriptionBadgeState;
}) {
  const t = useI18n();

  if (status === "connected") {
    return (
      <div className="flex items-center gap-2 text-xs font-medium text-m3-success">
        <Wifi size={14} aria-hidden="true" />
        <span>{t("cloud_sync_status_connected")}</span>
      </div>
    );
  }
  if (status === "reconnecting") {
    return (
      <div className="flex items-center gap-2 text-xs font-medium text-m3-warning">
        <RefreshCw size={14} aria-hidden="true" className="animate-spin" />
        <span>{t("cloud_sync_status_reconnecting")}</span>
      </div>
    );
  }
  if (status === "paused_desktop_conflict") {
    return (
      <div className="flex items-center gap-2 text-xs font-medium text-m3-warning">
        <ShieldAlert size={14} aria-hidden="true" />
        <span>{t("cloud_sync_status_paused_desktop")}</span>
      </div>
    );
  }
  const inactiveLabel =
    badgeState !== "active"
      ? t("cloud_sync_status_inactive")
      : syncEnabled
        ? t("cloud_sync_status_inactive")
        : t("cloud_sync_status_disabled");
  return (
    <div className="flex items-center gap-2 text-xs font-medium text-m3-on-surface-variant">
      <WifiOff size={14} aria-hidden="true" />
      <span>{inactiveLabel}</span>
    </div>
  );
}

export function CloudAccountView({
  conflictState = INITIAL_DESKTOP_CONFLICT_STATE,
}: Props) {
  const t = useI18n();
  const {
    session,
    linkState,
    settings,
    outboxPendingCount,
    outboxFailedCount,
    lastNotice,
    refreshingAccount,
    syncingNow,
    refreshAccount,
    signOut,
    dismissRevoked,
    syncNow,
    retryFailedOutbox,
    dismissNotice,
  } = useCloudState();

  const [signOutDialogOpen, setSignOutDialogOpen] = useState(false);
  const [signingOut, setSigningOut] = useState(false);
  const storageLabelId = useId();

  const isSignedIn =
    session.status === "Ready" || session.status === "SignedInNoPlan";

  // Refresh account quota & entitlement metadata whenever the Account page opens while signed in.
  useEffect(() => {
    if (isSignedIn) {
      void refreshAccount();
    }
  }, [isSignedIn, refreshAccount]);

  if (session.status === "Revoked") {
    return (
      <div className="flex flex-col gap-3 h-full overflow-y-auto px-4 py-4">
        <div
          role="alert"
          className="rounded-2xl bg-m3-error-container/80 border border-m3-error/30 p-4 flex flex-col gap-2"
        >
          <div className="flex items-start gap-2.5">
            <AlertTriangle
              size={18}
              aria-hidden="true"
              className="text-m3-error shrink-0 mt-0.5"
            />
            <div className="flex-1 min-w-0 flex flex-col gap-1">
              <p className="text-sm font-semibold text-m3-on-surface">
                {t("account_removed_title")}
              </p>
              <p className="text-xs text-m3-on-surface/85 leading-relaxed">
                {t("account_removed_message")}
              </p>
            </div>
          </div>
          <div className="flex justify-end">
            <button
              type="button"
              onClick={() => void dismissRevoked()}
              className="min-h-[28px] px-3 py-1 rounded-lg text-xs font-medium bg-m3-surface text-m3-on-surface ring-1 ring-m3-outline-variant/60 hover:bg-m3-surface-container transition-colors"
            >
              {t("confirm")}
            </button>
          </div>
        </div>
        <EmailLoginCard />
      </div>
    );
  }

  if (!isSignedIn) {
    return (
      <div className="flex flex-col gap-3 h-full overflow-y-auto px-4 py-4">
        <EmailLoginCard />
      </div>
    );
  }

  const badgeState = deriveSubscriptionBadgeState(session);
  const remainingDays = computeRemainingDays(session);
  const endDate = formatEntitlementEndDate(session.entitlement.entitlementEndsAt);
  const storage = computeStorageUsage(
    session.entitlement.usedBytes,
    session.entitlement.quota.storageBytes,
  );
  const resolvedLink = resolveSidePanelLinkStatus({
    session,
    settings,
    linkState,
    conflictState,
  });

  const handleConfirmSignOut = async () => {
    setSigningOut(true);
    const res = await signOut();
    setSigningOut(false);
    setSignOutDialogOpen(false);
    if (res.ok) {
      NotificationManager.info(t("cloud_signed_out_notice"));
    } else {
      NotificationManager.error(t("cloud_sign_out_failed"));
    }
  };

  const handleRetryOutbox = async () => {
    const retried = await retryFailedOutbox();
    if (retried > 0) {
      NotificationManager.info(t("cloud_outbox_retrying"));
    }
  };

  const visibleNotice =
    lastNotice &&
    !(badgeState !== "active" && lastNotice.kind === "subscription_required")
      ? lastNotice
      : null;

  return (
    <div className="flex flex-col gap-3 h-full overflow-y-auto px-4 py-4">
      <CloudNoticeBanner
        notice={visibleNotice}
        onDismiss={() => void dismissNotice()}
      />

      {/* Account identity & subscription status */}
      <div className="rounded-2xl bg-m3-surface-container p-4 flex flex-col gap-3.5">
        <div className="flex items-center gap-3">
          <div
            aria-hidden="true"
            className="flex items-center justify-center w-11 h-11 rounded-full bg-m3-primary-container text-m3-on-primary-container text-base font-semibold shrink-0"
          >
            {getAvatarInitial(session.email)}
          </div>
          <div className="flex-1 min-w-0 flex flex-col gap-1">
            <h1 className="text-sm font-semibold text-m3-on-surface truncate">
              {session.email || t("account")}
            </h1>
            <div className="flex flex-wrap items-center gap-1.5">
              <SubscriptionBadge state={badgeState} />
              <span className="text-[11px] text-m3-on-surface-variant">
                {t(getPlanI18nKey(session.entitlement.plan))}
              </span>
            </div>
          </div>
          <button
            type="button"
            onClick={() => void refreshAccount()}
            disabled={refreshingAccount}
            aria-label={t("refresh")}
            className="flex items-center justify-center w-8 h-8 rounded-lg text-m3-on-surface-variant hover:text-m3-on-surface hover:bg-m3-surface-container-high transition-colors disabled:opacity-50 shrink-0"
          >
            <RefreshCw
              size={15}
              aria-hidden="true"
              className={refreshingAccount ? "animate-spin" : ""}
            />
          </button>
        </div>

        {/* Plan renewal / lifetime details */}
        {badgeState === "active" && (
          <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-m3-on-surface-variant bg-m3-surface rounded-xl px-3 py-2">
            {session.entitlement.plan === "cloud_lifetime" ? (
              <span className="inline-flex items-center gap-1.5 text-m3-on-surface font-medium">
                <Sparkles size={13} aria-hidden="true" className="text-m3-primary" />
                {t("account_cloud_lifetime_active")}
              </span>
            ) : (
              <>
                {endDate && (
                  <span>{t("account_cloud_active_until", endDate)}</span>
                )}
                {remainingDays !== null && (
                  <span className="font-medium text-m3-on-surface">
                    {t("account_cloud_days_remaining", remainingDays)}
                  </span>
                )}
              </>
            )}
          </div>
        )}

        {/* Friendly unsubscribed / expired product boundary guidance */}
        {badgeState !== "active" && (
          <div className="rounded-xl bg-m3-surface p-3 flex flex-col gap-2 border border-m3-outline-variant/50">
            <p className="text-xs font-medium text-m3-on-surface">
              {badgeState === "expired"
                ? t("cloud_subscription_expired_title")
                : t("cloud_free_boundary_title")}
            </p>
            <p className="text-xs text-m3-on-surface-variant leading-relaxed">
              {t("cloud_free_boundary_desc")}
            </p>
            <button
              type="button"
              onClick={() => openUrlInBrowser(AppUrls.cloudUrl)}
              className="inline-flex items-center justify-center gap-1.5 w-full min-h-[34px] px-3 py-1.5 rounded-lg text-xs font-semibold bg-m3-primary text-m3-on-primary hover:opacity-95 transition-opacity"
            >
              <Cloud size={14} aria-hidden="true" />
              <span>{t("account_cloud_upgrade")}</span>
              <ExternalLink size={12} aria-hidden="true" />
            </button>
          </div>
        )}
      </div>

      {/* 5 GB Cloud Storage Usage Meter */}
      <div className="rounded-2xl bg-m3-surface-container p-4 flex flex-col gap-2.5">
        <div className="flex items-center justify-between gap-2">
          <div className="flex items-center gap-2 min-w-0">
            <HardDrive
              size={15}
              aria-hidden="true"
              className="text-m3-primary shrink-0"
            />
            <span
              id={storageLabelId}
              className="text-xs font-semibold text-m3-on-surface truncate"
            >
              {t("account_cloud_storage")}
            </span>
          </div>
          <span className="text-xs font-medium font-mono text-m3-on-surface-variant shrink-0">
            {storage.label}
          </span>
        </div>

        <progress
          className="cp-progress w-full h-2"
          value={storage.usedBytes}
          max={storage.quotaBytes}
          data-tone={
            storage.isCritical
              ? "error"
              : storage.isWarning
                ? "warning"
                : "primary"
          }
          aria-labelledby={storageLabelId}
        />

        <div className="flex items-center justify-between text-[11px] text-m3-on-surface-variant">
          <span>{storage.percent}%</span>
          {session.entitlement.quota.retentionDays > 0 && (
            <span>
              {t(
                "account_cloud_retention_days",
                session.entitlement.quota.retentionDays,
              )}
            </span>
          )}
        </div>
      </div>

      {/* Real-time Cloud Sync Link Status */}
      <div className="rounded-2xl bg-m3-surface-container p-4 flex flex-col gap-2.5">
        <div className="flex items-center justify-between gap-2">
          <span className="text-xs font-semibold text-m3-on-surface">
            {t("cloud_sync_link_status")}
          </span>
          {badgeState === "active" &&
            settings.enableCloudSync &&
            resolvedLink !== "paused_desktop_conflict" && (
              <button
                type="button"
                onClick={() => void syncNow()}
                disabled={syncingNow}
                className="inline-flex items-center gap-1 min-h-[26px] px-2.5 py-1 rounded-lg text-[11px] font-medium bg-m3-surface text-m3-on-surface ring-1 ring-m3-outline-variant/60 hover:bg-m3-surface-container-high transition-colors disabled:opacity-50"
              >
                <RotateCw
                  size={12}
                  aria-hidden="true"
                  className={syncingNow ? "animate-spin" : ""}
                />
                <span>{t("cloud_sync_now")}</span>
              </button>
            )}
        </div>

        <LinkStatusIndicator
          status={resolvedLink}
          syncEnabled={settings.enableCloudSync}
          badgeState={badgeState}
        />

        {(outboxPendingCount > 0 || outboxFailedCount > 0) && (
          <div className="flex items-center justify-between gap-2 pt-1 border-t border-m3-outline-variant/40 text-[11px] text-m3-on-surface-variant">
            <span>
              {outboxFailedCount > 0
                ? t("cloud_outbox_failed_count", outboxFailedCount)
                : t("cloud_outbox_pending_count", outboxPendingCount)}
            </span>
            {outboxFailedCount > 0 && (
              <button
                type="button"
                onClick={() => void handleRetryOutbox()}
                className="min-h-[24px] px-2 py-0.5 rounded font-medium text-m3-primary hover:underline underline-offset-2"
              >
                {t("retry")}
              </button>
            )}
          </div>
        )}
      </div>

      {/* Billing & Account Actions */}
      <div className="rounded-2xl bg-m3-surface-container overflow-hidden flex flex-col">
        <button
          type="button"
          onClick={() => openUrlInBrowser(AppUrls.cloudUrl)}
          className="flex items-center gap-3 px-4 py-3 text-left hover:bg-m3-surface-container-high transition-colors"
        >
          <div className="flex items-center justify-center w-8 h-8 rounded-[10px] bg-settings-blue-bg text-settings-blue shrink-0">
            <CreditCard size={16} aria-hidden="true" />
          </div>
          <div className="flex-1 min-w-0 flex flex-col gap-0.5">
            <span className="text-sm font-medium text-m3-on-surface truncate">
              {badgeState === "active"
                ? t("account_cloud_manage_subscription")
                : t("account_cloud_upgrade")}
            </span>
            <span className="text-[11px] text-m3-on-surface-variant truncate">
              crosspaste.com/cloud
            </span>
          </div>
          <ExternalLink
            size={14}
            aria-hidden="true"
            className="text-m3-outline shrink-0"
          />
        </button>

        <div className="pl-[58px]">
          <div className="h-px bg-m3-outline-variant/50" />
        </div>

        <button
          type="button"
          disabled={signingOut}
          onClick={() => setSignOutDialogOpen(true)}
          className="flex items-center gap-3 px-4 py-3 text-left hover:bg-m3-error-container/30 transition-colors disabled:opacity-50"
        >
          <div className="flex items-center justify-center w-8 h-8 rounded-[10px] bg-settings-red-bg text-settings-red shrink-0">
            <LogOut size={16} aria-hidden="true" />
          </div>
          <span className="text-sm font-medium text-m3-error">
            {t("account_sign_out")}
          </span>
        </button>
      </div>

      <ConfirmDialog
        open={signOutDialogOpen}
        title={t("cloud_sign_out_confirm_title")}
        description={t("cloud_sign_out_confirm_desc")}
        confirmLabel={t("account_sign_out")}
        cancelLabel={t("cancel")}
        tone="danger"
        busy={signingOut}
        onCancel={() => setSignOutDialogOpen(false)}
        onConfirm={() => void handleConfirmSignOut()}
      />
    </div>
  );
}
