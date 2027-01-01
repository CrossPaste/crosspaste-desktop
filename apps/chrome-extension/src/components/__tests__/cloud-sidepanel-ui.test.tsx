import { createElement, type ReactNode } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { CloudAccountView } from "@/components/cloud/CloudAccountView";
import { CloudNoticeBanner } from "@/components/cloud/CloudNoticeBanner";
import { DevicesView } from "@/components/devices/DevicesView";
import { Header } from "@/components/layout/Header";
import { PasteCard } from "@/components/paste-grid/PasteCard";
import { PasteDetailView } from "@/components/paste-grid/PasteDetailView";
import { SettingsView } from "@/components/settings/SettingsView";
import {
  DEFAULT_CLOUD_SYNC_SETTINGS,
  createInitialSessionState,
  toSessionSnapshot,
  type CloudDevice,
  type CloudSessionSnapshot,
  type CloudSyncNotice,
  type CloudSyncSettings,
} from "@/shared/cloud";
import { INITIAL_DESKTOP_CONFLICT_STATE } from "@/shared/conflict/desktop-conflict-types";
import type { PasteData } from "@/shared/models/paste-data";
import { PasteType, PasteTypeInt } from "@/shared/models/paste-item";

// Mock React context hooks cleanly for deterministic SSR rendering across UI states.
let mockCloudState = {
  session: toSessionSnapshot(createInitialSessionState()) as CloudSessionSnapshot,
  linkState: "disconnected" as "disconnected" | "connecting" | "connected",
  settings: { ...DEFAULT_CLOUD_SYNC_SETTINGS } as CloudSyncSettings,
  devices: [] as CloudDevice[],
  maxDevices: 5,
  canManageDevices: true,
  outboxPendingCount: 0,
  outboxFailedCount: 0,
  lastNotice: null as CloudSyncNotice | null,
  downloadProgress: {},
  pendingEmailSignIn: null as {
    readonly email: string;
    readonly challengeId: string;
    readonly expiresAtMs: number;
    readonly cooldownUntilMs: number;
  } | null,
  loading: false,
  refreshingAccount: false,
  refreshingDevices: false,
  syncingNow: false,
  startEmailCode: vi.fn(),
  verifyEmailCode: vi.fn(),
  cancelPendingSignIn: vi.fn(),
  signOut: vi.fn(),
  dismissRevoked: vi.fn(),
  refreshAccount: vi.fn(),
  refreshDevices: vi.fn(),
  removeDevice: vi.fn(),
  updateSettings: vi.fn(),
  syncNow: vi.fn(),
  retryFailedOutbox: vi.fn(),
  dismissNotice: vi.fn(),
  downloadCloudBlob: vi.fn(),
};

vi.mock("@/shared/hooks/use-cloud-state", () => ({
  blobProgressKey: (pasteUuid: string, blobIdx: number) => `${pasteUuid}:${blobIdx}`,
  useCloudState: () => mockCloudState,
  CloudStateProvider: ({ children }: { children: ReactNode }) => children,
}));

vi.mock("@/shared/i18n/use-i18n", async () => {
  const { buildTranslator } = await import("@/shared/i18n/i18n-core");
  const { translations } = await import("@/shared/i18n/translations.generated");
  return {
    SUPPORTED_LANGUAGES: Object.keys(translations).sort(),
    getLanguageName: (code: string) => translations[code]?.current_language ?? code,
    useI18n: () => buildTranslator("en"),
    useLanguageSettings: () => ({ language: "en", setLanguage: vi.fn() }),
  };
});

vi.mock("@/shared/theme/use-theme", () => ({
  useTheme: () => ({
    themeMode: "system" as const,
    isDark: false,
    setThemeMode: vi.fn(),
  }),
}));

vi.mock("@/shared/hooks/use-available-files", () => ({
  useAvailableFiles: () => ({ availableFiles: [], checked: true }),
}));

vi.mock("@/shared/hooks/use-image-url", () => ({
  useImageUrl: () => undefined,
  useImageItemUrl: () => undefined,
}));

describe("Cloud Side Panel UI components", () => {
  beforeEach(() => {
    mockCloudState = {
      ...mockCloudState,
      session: toSessionSnapshot(createInitialSessionState()),
      linkState: "disconnected",
      settings: { ...DEFAULT_CLOUD_SYNC_SETTINGS },
      devices: [],
      maxDevices: 5,
      canManageDevices: true,
      outboxPendingCount: 0,
      outboxFailedCount: 0,
      lastNotice: null,
      downloadProgress: {},
      pendingEmailSignIn: null,
    };
  });

  afterEach(() => {
    vi.clearAllMocks();
  });

  it("renders EmailLoginCard when logged out with single-field email form and product boundary note", () => {
    const html = renderToStaticMarkup(createElement(CloudAccountView));
    expect(html).toContain("Sign in with email");
    expect(html).toContain('type="email"');
    expect(html.toLowerCase()).toContain('autocomplete="email"');
    expect(html).toContain("Local history is free");
    expect(html).toContain("crosspaste.com/cloud");
  });

  it("renders active subscription, 5 GB storage meter, sync link status, and sign-out dialog", () => {
    const futureSecs = Math.floor(Date.now() / 1000) + 86_400 * 45;
    mockCloudState.session = {
      status: "Ready",
      accountId: "acc-1",
      deviceId: "dev-ext",
      email: "alex@crosspaste.com",
      entitlement: {
        plan: "cloud_yearly",
        entitlementEndsAt: futureSecs,
        entitlementResolved: true,
        quota: {
          storageBytes: 5 * 1024 * 1024 * 1024,
          maxItemBytes: 100 * 1024 * 1024,
          retentionDays: 30,
        },
        usedBytes: 1024 * 1024 * 512,
      },
      canDeleteAccount: true,
      lastCheckedAt: Date.now(),
      revokedReason: null,
      revokedAt: null,
      resendCooldownUntil: null,
      resendCooldownEmail: null,
    };
    mockCloudState.linkState = "connected";

    const html = renderToStaticMarkup(createElement(CloudAccountView));
    expect(html).toContain("alex@crosspaste.com");
    expect(html).toContain("Active");
    expect(html).toContain("512.0 MB / 5.0 GB");
    expect(html).toContain("<progress");
    expect(html).toContain("Connected");
    expect(html).toContain("Manage subscription");
    expect(html).toContain("Sign out");
    expect(html).toContain("<dialog");
  });

  it("renders friendly unsubscribed guidance and pauses status when desktop conflict is active", () => {
    mockCloudState.session = {
      ...mockCloudState.session,
      status: "SignedInNoPlan",
      accountId: "acc-2",
      deviceId: "dev-ext",
      email: "free@crosspaste.com",
      entitlement: {
        plan: "none",
        entitlementEndsAt: null,
        entitlementResolved: true,
        quota: { storageBytes: 0, maxItemBytes: 0, retentionDays: 0 },
        usedBytes: 0,
      },
    };
    const freeHtml = renderToStaticMarkup(createElement(CloudAccountView));
    expect(freeHtml).toContain("Not subscribed");
    expect(freeHtml).toContain("Upgrade to Cloud");
    expect(freeHtml).toContain("Clipboard history in this extension is free to use locally");

    mockCloudState.session = {
      ...mockCloudState.session,
      status: "Ready",
      entitlement: {
        plan: "cloud_monthly",
        entitlementEndsAt: Math.floor(Date.now() / 1000) + 86_400 * 10,
        entitlementResolved: true,
        quota: {
          storageBytes: 5 * 1024 * 1024 * 1024,
          maxItemBytes: 100 * 1024 * 1024,
          retentionDays: 30,
        },
        usedBytes: 0,
      },
    };
    mockCloudState.linkState = "connected";
    const pausedHtml = renderToStaticMarkup(
      createElement(CloudAccountView, {
        conflictState: {
          ...INITIAL_DESKTOP_CONFLICT_STATE,
          kind: "desktop_cloud_duplicate_risk",
          desktopConnected: true,
          capturePaused: true,
          uploadPaused: true,
        },
      }),
    );
    expect(pausedHtml).toContain("Paused (desktop app running on this PC)");
  });

  it("replaces old DevicesView placeholder with real cloud devices list and remove buttons", () => {
    mockCloudState.session = {
      ...mockCloudState.session,
      status: "Ready",
      accountId: "acc-1",
      deviceId: "dev-ext",
      email: "alex@crosspaste.com",
      entitlement: {
        plan: "cloud_yearly",
        entitlementEndsAt: Math.floor(Date.now() / 1000) + 86_400 * 100,
        entitlementResolved: true,
        quota: {
          storageBytes: 5 * 1024 * 1024 * 1024,
          maxItemBytes: 100 * 1024 * 1024,
          retentionDays: 30,
        },
        usedBytes: 0,
      },
    };
    mockCloudState.linkState = "connected";
    mockCloudState.devices = [
      {
        deviceId: "dev-ext",
        appInstanceId: "inst-ext",
        name: "Chrome on macOS",
        platform: "extension",
        createdAt: 1_700_000_000,
        lastSeenAt: 1_700_000_500,
        online: true,
        isCurrent: true,
        isOwner: true,
        canRemove: false,
      },
      {
        deviceId: "dev-mac",
        appInstanceId: "inst-mac",
        name: "MacBook Pro",
        platform: "macos",
        createdAt: 1_700_000_000,
        lastSeenAt: 1_700_000_200,
        online: false,
        isCurrent: false,
        isOwner: false,
        canRemove: true,
      },
    ];

    const html = renderToStaticMarkup(
      createElement(DevicesView, { desktopConnected: true }),
    );
    expect(html).not.toContain("coming soon");
    expect(html).toContain("Chrome on macOS");
    expect(html).toContain("This device");
    expect(html).toContain("MacBook Pro");
    expect(html).toContain("macOS");
    expect(html).toContain("Online");
    expect(html).toContain('aria-label="Remove device MacBook Pro"');
  });

  it("renders SettingsView cloud controls (sync toggle, auto-write, auto-download, threshold slider)", () => {
    mockCloudState.session = {
      ...mockCloudState.session,
      status: "Ready",
      accountId: "acc-1",
      email: "alex@crosspaste.com",
      entitlement: {
        plan: "cloud_yearly",
        entitlementEndsAt: Math.floor(Date.now() / 1000) + 86_400 * 60,
        entitlementResolved: true,
        quota: {
          storageBytes: 5 * 1024 * 1024 * 1024,
          maxItemBytes: 100 * 1024 * 1024,
          retentionDays: 30,
        },
        usedBytes: 0,
      },
    };
    const html = renderToStaticMarkup(
      createElement(SettingsView, { onOpenAccount: vi.fn() }),
    );
    expect(html).toContain("Cloud clipboard sync");
    expect(html).toContain("Auto-write cloud items to clipboard");
    expect(html).toContain("Auto-download original images");
    expect(html).toContain("Auto-upload max size");
    expect(html).toContain("25 MB");
    expect(html).toContain('type="range"');
    expect(html).toContain("Same-PC Desktop Protection");
  });

  it("renders remote cloud image thumbnail card and detail view with on-demand download controls", () => {
    mockCloudState.devices = [
      {
        deviceId: "dev-iphone",
        appInstanceId: "inst-ios",
        name: "iPhone 16 Pro",
        platform: "ios",
        createdAt: 1_700_000_000,
        lastSeenAt: 1_700_000_500,
        online: true,
        isCurrent: false,
        isOwner: false,
        canRemove: true,
      },
    ];

    const remoteImagePaste: PasteData = {
      _id: 99,
      id: 1_700_000_000_000,
      appInstanceId: "inst-ios",
      originDeviceId: "dev-iphone",
      pasteUuid: "01950000-0000-7000-8000-000000000099",
      remote: true,
      favorite: false,
      pasteAppearItem: {
        type: PasteType.IMAGE,
        identifiers: ["image/png"],
        hash: "img-hash-1",
        size: 3_145_728,
        count: 1,
        relativePathList: ["photo.png"],
        fileInfoTreeMap: {},
      },
      pasteCollection: { pasteItems: [] },
      pasteType: PasteTypeInt.IMAGE,
      source: "Photos",
      size: 3_145_728,
      hash: "img-hash-1",
      pasteState: 1,
      receivedAt: Date.now() - 60_000,
      thumbnailDataUrl: "data:image/webp;base64,UklGRh4AAABXRUJQVlA4TBEAAAAvAAAAAAfQ//73v/+BiOh/AAA=",
      cloudBlobs: [
        {
          idx: 0,
          fileName: "photo.png",
          size: 3_145_728,
          sha256: "abc",
          mimeType: "image/png",
          kind: "image",
          chunkSize: 4_194_304,
          status: "pending",
        },
      ],
    };

    const cardHtml = renderToStaticMarkup(
      createElement(PasteCard, { data: remoteImagePaste }),
    );
    expect(cardHtml).toContain("iPhone 16 Pro");
    expect(cardHtml).toContain("Original");
    expect(cardHtml).toContain("3.0 MB");

    const detailHtml = renderToStaticMarkup(
      createElement(PasteDetailView, {
        data: remoteImagePaste,
        onBack: vi.fn(),
        onCopy: vi.fn(),
      }),
    );
    expect(detailHtml).toContain("Download original image");
    expect(detailHtml).toContain("iPhone 16 Pro");
    expect(detailHtml).toContain("Cloud");
  });

  it("renders Header account avatar with status dot and CloudNoticeBanner for 413 quota exceeded", () => {
    const headerHtml = renderToStaticMarkup(
      createElement(Header, {
        activeTab: "clipboard",
        onTabChange: vi.fn(),
        accountEmail: "alex@crosspaste.com",
        signedIn: true,
        linkStatus: "connected",
      }),
    );
    expect(headerHtml).toContain('aria-label="Account (alex@crosspaste.com)"');
    expect(headerHtml).toContain(">A<");

    const noticeHtml = renderToStaticMarkup(
      createElement(CloudNoticeBanner, {
        notice: {
          kind: "quota_exceeded",
          pasteUuid: "u1",
          message: null,
        },
        onDismiss: vi.fn(),
      }),
    );
    expect(noticeHtml).toContain('role="alert"');
    expect(noticeHtml).toContain("Cloud sync quota reached");
  });

  it("restores pending OTP verification step and countdown on remount when challenge is unexpired", () => {
    const now = Date.now();
    mockCloudState.pendingEmailSignIn = {
      email: "alex@crosspaste.com",
      challengeId: "chg-123",
      expiresAtMs: now + 300_000,
      cooldownUntilMs: now + 59_000,
    };

    const html = renderToStaticMarkup(createElement(CloudAccountView));
    expect(html).toContain("Enter verification code");
    expect(html).toContain("alex@crosspaste.com");
    expect(html).toContain('name="one-time-code"');
    expect(html).toContain("Resend code in");

    // Expired challenge falls back cleanly to email step.
    mockCloudState.pendingEmailSignIn = {
      email: "alex@crosspaste.com",
      challengeId: "chg-expired",
      expiresAtMs: now - 1_000,
      cooldownUntilMs: now - 1_000,
    };
    const expiredHtml = renderToStaticMarkup(createElement(CloudAccountView));
    expect(expiredHtml).toContain("Sign in with email");
    expect(expiredHtml).toContain('type="email"');
  });

  it("shows disabled sync subtitle in SettingsView when Cloud Sync is turned off on an active subscription", () => {
    mockCloudState.session = {
      ...mockCloudState.session,
      status: "Ready",
      accountId: "acc-1",
      email: "alex@crosspaste.com",
      entitlement: {
        plan: "cloud_yearly",
        entitlementEndsAt: Math.floor(Date.now() / 1000) + 86_400 * 60,
        entitlementResolved: true,
        quota: {
          storageBytes: 5 * 1024 * 1024 * 1024,
          maxItemBytes: 100 * 1024 * 1024,
          retentionDays: 30,
        },
        usedBytes: 0,
      },
    };
    mockCloudState.settings = {
      ...DEFAULT_CLOUD_SYNC_SETTINGS,
      enableCloudSync: false,
    };
    mockCloudState.linkState = "disconnected";

    const html = renderToStaticMarkup(
      createElement(SettingsView, { onOpenAccount: vi.fn() }),
    );
    expect(html).toContain("Active · Paused (sync turned off)");
    expect(html).not.toContain("Reconnecting");
  });

  it("renders error alert and Retry button in PasteDetailView when first file fails and second remains pending", () => {
    const multiFilePaste: PasteData = {
      _id: 201,
      id: 1_700_000_000_000,
      appInstanceId: "inst-mac",
      pasteUuid: "01950000-0000-7000-8000-000000000201",
      remote: true,
      favorite: false,
      pasteAppearItem: {
        type: PasteType.FILE,
        identifiers: ["application/pdf", "application/pdf"],
        hash: "multi-file-hash",
        size: 4096,
        count: 2,
        relativePathList: ["a.pdf", "b.pdf"],
        fileInfoTreeMap: {},
      },
      pasteCollection: { pasteItems: [] },
      pasteType: PasteTypeInt.FILE,
      source: "Finder",
      size: 4096,
      hash: "multi-file-hash",
      pasteState: 1,
      receivedAt: Date.now() - 10_000,
      cloudBlobs: [
        {
          idx: 0,
          fileName: "a.pdf",
          size: 2048,
          sha256: "a".repeat(64),
          kind: "file",
          chunkSize: 4_194_304,
          status: "failed",
          lastError: "http_500",
        },
        {
          idx: 1,
          fileName: "b.pdf",
          size: 2048,
          sha256: "b".repeat(64),
          kind: "file",
          chunkSize: 4_194_304,
          status: "pending",
        },
      ],
    };

    const html = renderToStaticMarkup(
      createElement(PasteDetailView, {
        data: multiFilePaste,
        onBack: vi.fn(),
        onCopy: vi.fn(),
      }),
    );
    expect(html).not.toContain("<progress");
    expect(html).toContain('role="alert"');
    expect(html).toContain("Retry");
  });
});
