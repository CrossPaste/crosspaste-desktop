import { useState, useCallback, useEffect } from "react";
import { Cloud, Monitor, X } from "lucide-react";
import { Header, type Tab } from "@/components/layout/Header";
import { DevicesView } from "@/components/devices/DevicesView";
import { PasteGrid } from "@/components/paste-grid/PasteGrid";
import { SettingsView } from "@/components/settings/SettingsView";
import { useDesktopStatus } from "@/shared/hooks/use-desktop-status";
import { useI18n, I18nProvider } from "@/shared/i18n/use-i18n";
import { ThemeProvider } from "@/shared/theme/use-theme";
import { NotificationHost } from "@/components/notification/NotificationHost";

const TAB_STORAGE_KEY = "ui_active_tab";
const VALID_TABS: Tab[] = ["clipboard", "devices", "settings"];

function usePersistedTab(): [Tab, (tab: Tab) => void] {
  const [tab, setTab] = useState<Tab>(() => {
    const saved = localStorage.getItem(TAB_STORAGE_KEY);
    return saved && VALID_TABS.includes(saved as Tab) ? (saved as Tab) : "clipboard";
  });

  const setAndPersist = useCallback((newTab: Tab) => {
    setTab(newTab);
    localStorage.setItem(TAB_STORAGE_KEY, newTab);
  }, []);

  return [tab, setAndPersist];
}

function DesktopActiveBanner() {
  const t = useI18n();
  return (
    <div className="flex justify-center mt-2 px-3">
      <div className="inline-flex items-center gap-2 px-3 py-2 rounded-lg bg-m3-warning-container text-m3-warning text-sm flex-wrap justify-center">
        <Monitor size={16} className="shrink-0" />
        <span>{t("desktop_app_active")}</span>
      </div>
    </div>
  );
}

interface SyncRetiredBannerProps {
  onLearnMore: () => void;
  onDismiss: () => void;
}

function SyncRetiredBanner({ onLearnMore, onDismiss }: SyncRetiredBannerProps) {
  const t = useI18n();
  return (
    <div className="px-3 pt-2">
      <div className="flex items-start gap-2.5 rounded-xl bg-m3-surface-container px-3 py-2.5 text-xs text-m3-on-surface-variant ring-1 ring-m3-outline-variant/50">
        <Cloud size={16} className="text-m3-primary shrink-0 mt-0.5" />
        <div className="flex-1 min-w-0 leading-relaxed">
          <span>{t("sync_retired_banner")}</span>{" "}
          <button
            type="button"
            onClick={onLearnMore}
            className="font-medium text-m3-primary hover:underline"
          >
            {t("sync_retired_learn_more")}
          </button>
        </div>
        <button
          type="button"
          aria-label="Dismiss"
          onClick={onDismiss}
          className="p-0.5 rounded-md text-m3-on-surface-variant hover:text-m3-on-surface hover:bg-m3-surface-container-high transition-colors shrink-0"
        >
          <X size={14} />
        </button>
      </div>
    </div>
  );
}

export default function App() {
  const [activeTab, setActiveTab] = usePersistedTab();
  const desktopConnected = useDesktopStatus();
  const [showSyncRetiredBanner, setShowSyncRetiredBanner] = useState(false);

  useEffect(() => {
    let cancelled = false;
    (async () => {
      try {
        const result = (await chrome.runtime.sendMessage({
          type: "GET_SYNC_RETIRED_NOTICE",
        })) as { show?: boolean } | undefined;
        if (!cancelled && result?.show) {
          setShowSyncRetiredBanner(true);
        }
      } catch {
        // Ignore when background worker is unavailable
      }
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  const dismissBanner = useCallback(() => {
    setShowSyncRetiredBanner(false);
    chrome.runtime
      .sendMessage({ type: "DISMISS_SYNC_RETIRED_NOTICE" })
      .catch(() => {});
  }, []);

  const handleLearnMore = useCallback(() => {
    dismissBanner();
    setActiveTab("devices");
  }, [dismissBanner, setActiveTab]);

  return (
    <ThemeProvider>
      <I18nProvider>
        <div className="relative flex flex-col h-screen bg-m3-surface">
          <NotificationHost />
          <Header activeTab={activeTab} onTabChange={setActiveTab} />
          {desktopConnected && <DesktopActiveBanner />}
          {activeTab === "clipboard" && showSyncRetiredBanner && (
            <SyncRetiredBanner
              onLearnMore={handleLearnMore}
              onDismiss={dismissBanner}
            />
          )}
          <main className="flex-1 overflow-hidden">
            {activeTab === "devices" ? (
              <DevicesView desktopConnected={desktopConnected} />
            ) : activeTab === "clipboard" ? (
              <div className="h-full overflow-y-auto py-2">
                <PasteGrid />
              </div>
            ) : (
              <SettingsView desktopConnected={desktopConnected} />
            )}
          </main>
        </div>
      </I18nProvider>
    </ThemeProvider>
  );
}
