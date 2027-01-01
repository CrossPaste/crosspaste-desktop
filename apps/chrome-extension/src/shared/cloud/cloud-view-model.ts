/**
 * Pure presentation helpers & view-model selectors for CrossPaste Cloud Side Panel UI.
 *
 * Strictly pure/stateless (no DOM, React, or chrome.* APIs) so every rule can be
 * exhaustively unit-tested and shared across Account, Devices, Clipboard, and Settings views.
 */

import type { DesktopConflictState } from "@/shared/conflict/desktop-conflict-types";
import type { TranslateFn } from "@/shared/i18n/i18n-core";
import type { PasteData } from "@/shared/models/paste-data";
import { PasteTypeInt } from "@/shared/models/paste-item";
import { formatUtcDate, normalizeEpochMs } from "@/shared/utils/date";
import { formatSize } from "@/shared/utils/format";
import type { CloudLinkState } from "./cloud-link";
import {
  CloudFailureCode,
  hasCloudEntitlement,
  isRateLimitedFailure,
  isUnauthorizedFailure,
  type CloudDevice,
  type CloudFailure,
  type CloudPlan,
  type CloudSessionSnapshot,
  type CloudSyncNotice,
  type CloudSyncSettings,
} from "./types";
import { isValidCloudItemId } from "./uuidv7";

export type SubscriptionBadgeState = "active" | "expired" | "unsubscribed";

export type SidePanelLinkStatus =
  | "paused_desktop_conflict"
  | "connected"
  | "reconnecting"
  | "inactive";

export type DevicePlatformKind =
  | "macos"
  | "windows"
  | "linux"
  | "ios"
  | "android"
  | "extension"
  | "other";

export interface StorageUsageViewModel {
  readonly usedBytes: number;
  readonly quotaBytes: number;
  readonly ratio: number;
  readonly percent: number;
  readonly isWarning: boolean;
  readonly isCritical: boolean;
  readonly label: string;
}

export interface PasteOriginViewModel {
  readonly isRemote: boolean;
  readonly label: string;
  readonly platformKind: DevicePlatformKind;
  readonly synced: boolean;
}

export interface CloudNoticeViewModel {
  readonly kind: CloudSyncNotice["kind"];
  readonly title: string;
  readonly detail: string | null;
  readonly severity: "warning" | "error";
  readonly showUpgradeLink: boolean;
}

/** 5 GiB fallback display denominator when server reports 0 storage quota for Free plan. */
export const DEFAULT_CLOUD_STORAGE_QUOTA_BYTES = 5 * 1024 * 1024 * 1024;

export function getAvatarInitial(email: string | null | undefined): string {
  const trimmed = email?.trim() ?? "";
  if (!trimmed) return "?";
  const first = [...trimmed][0] ?? "?";
  return first.toUpperCase();
}

export function getPlanI18nKey(plan: CloudPlan): string {
  switch (plan) {
    case "cloud_monthly":
      return "account_plan_cloud_monthly";
    case "cloud_yearly":
      return "account_plan_cloud_yearly";
    case "cloud_lifetime":
      return "account_plan_cloud_lifetime";
    case "none":
    default:
      return "account_plan_free";
  }
}

/**
 * Classifies a signed-in account's subscription status into Active / Expired / Unsubscribed.
 */
export function deriveSubscriptionBadgeState(
  session: CloudSessionSnapshot,
  nowMs: number = Date.now(),
): SubscriptionBadgeState {
  const { plan, entitlementEndsAt } = session.entitlement;
  const endsAtMs =
    entitlementEndsAt !== null && entitlementEndsAt > 0
      ? normalizeEpochMs(entitlementEndsAt)
      : null;

  if (hasCloudEntitlement(plan)) {
    if (plan === "cloud_lifetime") {
      return "active";
    }
    if (endsAtMs !== null && endsAtMs <= nowMs) {
      return "expired";
    }
    return "active";
  }

  if (endsAtMs !== null && endsAtMs <= nowMs) {
    return "expired";
  }
  return "unsubscribed";
}

/**
 * Returns remaining whole days (rounded up, clamped at 0) for renewable plans,
 * or `null` for Free / Lifetime / unknown expiry.
 */
export function computeRemainingDays(
  session: CloudSessionSnapshot,
  nowMs: number = Date.now(),
): number | null {
  const { plan, entitlementEndsAt } = session.entitlement;
  if (plan === "none" || plan === "cloud_lifetime") {
    return null;
  }
  if (entitlementEndsAt === null || entitlementEndsAt <= 0) {
    return null;
  }
  const endsAtMs = normalizeEpochMs(entitlementEndsAt);
  const diffMs = endsAtMs - nowMs;
  if (diffMs <= 0) return 0;
  return Math.ceil(diffMs / 86_400_000);
}

/** Formats `entitlementEndsAt` as UTC `YYYY-MM-DD`, or `null` when absent. */
export function formatEntitlementEndDate(
  entitlementEndsAt: number | null,
): string | null {
  if (entitlementEndsAt === null || entitlementEndsAt <= 0) return null;
  return formatUtcDate(entitlementEndsAt);
}

export function computeStorageUsage(
  usedBytes: number,
  quotaStorageBytes: number,
): StorageUsageViewModel {
  const safeUsed = Math.max(0, Number.isFinite(usedBytes) ? usedBytes : 0);
  const safeQuota = Math.max(
    0,
    Number.isFinite(quotaStorageBytes) ? quotaStorageBytes : 0,
  );
  const effectiveQuota =
    safeQuota > 0 ? safeQuota : DEFAULT_CLOUD_STORAGE_QUOTA_BYTES;
  const ratio =
    effectiveQuota > 0 ? Math.min(1, safeUsed / effectiveQuota) : 0;
  const percent = Math.round(ratio * 100);
  return {
    usedBytes: safeUsed,
    quotaBytes: effectiveQuota,
    ratio,
    percent,
    isWarning: ratio >= 0.8 && ratio < 0.95,
    isCritical: ratio >= 0.95,
    label: `${formatSize(safeUsed)} / ${formatSize(effectiveQuota)}`,
  };
}

/**
 * Resolves pure-cloud sync link status for the Side Panel (never surfaces LAN states).
 */
export function resolveSidePanelLinkStatus(params: {
  session: CloudSessionSnapshot;
  settings: CloudSyncSettings;
  linkState: CloudLinkState;
  conflictState: DesktopConflictState;
  nowMs?: number;
}): SidePanelLinkStatus {
  const { session, settings, linkState, conflictState, nowMs } = params;
  const badge = deriveSubscriptionBadgeState(session, nowMs);
  if (
    session.status !== "Ready" ||
    badge !== "active" ||
    !settings.enableCloudSync
  ) {
    return "inactive";
  }
  if (conflictState.uploadPaused || conflictState.capturePaused) {
    return "paused_desktop_conflict";
  }
  if (linkState === "connected") {
    return "connected";
  }
  return "reconnecting";
}

export function mapAuthStartFailureKey(failure: CloudFailure): string {
  if (failure.status === null) return "account_network_error";
  if (
    failure.code === CloudFailureCode.INVALID_REQUEST ||
    failure.status === 400
  ) {
    return "account_email_invalid";
  }
  if (isRateLimitedFailure(failure)) return "account_email_rate_limited";
  return "account_email_send_failed";
}

export function mapAuthVerifyFailureKey(failure: CloudFailure): string {
  if (failure.code === CloudFailureCode.SESSION_PERSIST_FAILED) {
    return "account_sign_in_save_failed";
  }
  if (failure.status === null) return "account_network_error";
  if (
    isUnauthorizedFailure(failure) ||
    failure.code === CloudFailureCode.INVALID_REQUEST ||
    failure.status === 400
  ) {
    return "account_email_code_invalid";
  }
  if (isRateLimitedFailure(failure)) return "account_email_rate_limited";
  return "account_sign_in_failed";
}

export function mapDeviceRemoveFailureKey(failure: CloudFailure): string {
  if (failure.status === null) return "account_network_error";
  if (
    failure.code === CloudFailureCode.DEVICE_MANAGE_FORBIDDEN ||
    failure.status === 403
  ) {
    return "account_device_manage_owner_only";
  }
  return "account_device_remove_failed";
}

export function normalizePlatformKind(platform: string): DevicePlatformKind {
  switch (platform.trim().toLowerCase()) {
    case "macos":
    case "darwin":
    case "mac":
      return "macos";
    case "windows":
    case "win":
    case "win32":
      return "windows";
    case "linux":
      return "linux";
    case "ios":
    case "ipados":
    case "ipad":
      return "ios";
    case "android":
    case "harmonyos":
    case "harmony":
      return "android";
    case "extension":
    case "chrome_extension":
    case "chrome-extension":
    case "chromeextension":
      return "extension";
    default:
      return "other";
  }
}

export function formatPlatformDisplayName(
  platform: string,
  t: TranslateFn,
): string {
  switch (platform.trim().toLowerCase()) {
    case "macos":
    case "darwin":
    case "mac":
      return "macOS";
    case "windows":
    case "win":
    case "win32":
      return "Windows";
    case "linux":
      return "Linux";
    case "ios":
      return "iOS";
    case "ipad":
    case "ipados":
      return "iPadOS";
    case "android":
      return "Android";
    case "harmonyos":
    case "harmony":
      return "HarmonyOS";
    case "extension":
    case "chrome_extension":
    case "chrome-extension":
    case "chromeextension":
      return t("cloud_platform_chrome_extension");
    default:
      return platform.trim() || t("unknown");
  }
}

/**
 * Sorts cloud account devices deterministically:
 * current device first -> online devices -> most recently active -> name ascending.
 */
export function sortCloudDevices<T extends CloudDevice>(
  devices: readonly T[],
): T[] {
  return [...devices].sort((a, b) => {
    if (a.isCurrent !== b.isCurrent) return a.isCurrent ? -1 : 1;
    if (a.online !== b.online) return a.online ? -1 : 1;
    const seenA = a.lastSeenAt ?? a.createdAt ?? 0;
    const seenB = b.lastSeenAt ?? b.createdAt ?? 0;
    if (seenA !== seenB) return seenB - seenA;
    return a.name.localeCompare(b.name);
  });
}

export function resolvePasteOrigin(
  paste: PasteData,
  devices: readonly CloudDevice[],
  t: TranslateFn,
): PasteOriginViewModel {
  if (paste.remote !== true) {
    return {
      isRemote: false,
      label: t("this_device"),
      platformKind: "extension",
      synced: paste.cloudSeq !== undefined,
    };
  }

  const matched = devices.find(
    (d) =>
      (paste.originDeviceId && d.deviceId === paste.originDeviceId) ||
      (paste.originAppInstanceId &&
        d.appInstanceId &&
        d.appInstanceId === paste.originAppInstanceId),
  );

  if (matched) {
    return {
      isRemote: true,
      label: matched.name,
      platformKind: normalizePlatformKind(matched.platform),
      synced: true,
    };
  }

  return {
    isRemote: true,
    label: t("cloud_origin_remote_device"),
    platformKind: "other",
    synced: true,
  };
}

export function isCloudDeletablePaste(
  paste: PasteData,
  session: CloudSessionSnapshot,
): boolean {
  if (
    (session.status !== "Ready" && session.status !== "SignedInNoPlan") ||
    !session.accountId
  ) {
    return false;
  }
  const uuid = paste.pasteUuid?.trim() ?? "";
  if (!isValidCloudItemId(uuid)) return false;
  const entryAcc = paste.cloudAccountId?.trim() ?? "";
  return entryAcc.length === 0 || entryAcc === session.accountId;
}

export function formatCloudNotice(
  notice: CloudSyncNotice,
  t: TranslateFn,
): CloudNoticeViewModel {
  switch (notice.kind) {
    case "subscription_required":
      return {
        kind: notice.kind,
        title: t("cloud_subscription_required"),
        detail: t("cloud_free_boundary_desc"),
        severity: "warning",
        showUpgradeLink: true,
      };
    case "quota_exceeded":
      return {
        kind: notice.kind,
        title: t("cloud_quota_exceeded"),
        detail: notice.message,
        severity: "error",
        showUpgradeLink: false,
      };
    case "item_too_large": {
      let title: string;
      if (notice.pasteType === PasteTypeInt.IMAGE) {
        title = t("cloud_limit_image_too_large");
      } else if (notice.pasteType === PasteTypeInt.FILE) {
        title = t("cloud_limit_file_too_large");
      } else {
        title = t("cloud_limit_content_too_large");
      }
      return {
        kind: notice.kind,
        title,
        detail:
          notice.actualBytes > 0 && notice.maxBytes > 0
            ? `${formatSize(notice.actualBytes)} / ${formatSize(notice.maxBytes)}`
            : notice.message,
        severity: "warning",
        showUpgradeLink: false,
      };
    }
    case "auto_upload_size_exceeded":
      return {
        kind: notice.kind,
        title: t("cloud_notice_auto_upload_skipped", formatSize(notice.maxBytes)),
        detail:
          notice.actualBytes > 0
            ? `${formatSize(notice.actualBytes)} > ${formatSize(notice.maxBytes)}`
            : null,
        severity: "warning",
        showUpgradeLink: false,
      };
  }
}
