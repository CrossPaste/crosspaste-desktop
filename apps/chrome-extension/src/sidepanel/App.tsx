import { useState, useCallback } from "react";
import { Header, type Tab } from "@/components/layout/Header";
import { CloudAccountView } from "@/components/cloud/CloudAccountView";
import { DevicesView } from "@/components/devices/DevicesView";
import { PasteGrid } from "@/components/paste-grid/PasteGrid";
import { SettingsView } from "@/components/settings/SettingsView";
import { DesktopConflictBanner } from "@/components/conflict/DesktopConflictBanner";
import { resolveSidePanelLinkStatus } from "@/shared/cloud";
import {
  CloudStateProvider,
  useCloudState,
} from "@/shared/hooks/use-cloud-state";
import { useDesktopConflictState } from "@/shared/hooks/use-desktop-status";
import { I18nProvider } from "@/shared/i18n/use-i18n";
import { ThemeProvider } from "@/shared/theme/use-theme";
import { NotificationHost } from "@/components/notification/NotificationHost";

const TAB_STORAGE_KEY = "ui_active_tab";
const VALID_TABS: Tab[] = ["clipboard", "devices", "settings", "account"];

function usePersistedTab(): [Tab, (tab: Tab) => void] {
  const [tab, setTab] = useState<Tab>(() => {
    const saved = localStorage.getItem(TAB_STORAGE_KEY);
    return saved && VALID_TABS.includes(saved as Tab)
      ? (saved as Tab)
      : "clipboard";
  });

  const setAndPersist = useCallback((newTab: Tab) => {
    setTab(newTab);
    localStorage.setItem(TAB_STORAGE_KEY, newTab);
  }, []);

  return [tab, setAndPersist];
}

function SidePanelShell() {
  const [activeTab, setActiveTab] = usePersistedTab();
  const conflict = useDesktopConflictState();
  const { session, linkState, settings } = useCloudState();
  const desktopConnected = conflict.state.desktopConnected;

  const isSignedIn =
    session.status === "Ready" || session.status === "SignedInNoPlan";
  const resolvedLink = resolveSidePanelLinkStatus({
    session,
    settings,
    linkState,
    conflictState: conflict.state,
  });

  return (
    <div className="relative flex flex-col h-screen bg-m3-surface">
      <NotificationHost />
      <Header
        activeTab={activeTab}
        onTabChange={setActiveTab}
        accountEmail={session.email}
        signedIn={isSignedIn}
        revoked={session.status === "Revoked"}
        linkStatus={resolvedLink}
      />
      <DesktopConflictBanner
        state={conflict.state}
        onSetAllowOverride={conflict.setAllowSyncDespiteConflict}
        onIgnoreHeuristicDevice={conflict.ignoreHeuristicDevice}
        onDismissHeuristicConflict={conflict.dismissHeuristicConflict}
      />
      <main className="flex-1 overflow-hidden">
        {activeTab === "account" ? (
          <CloudAccountView conflictState={conflict.state} />
        ) : activeTab === "devices" ? (
          <DevicesView
            desktopConnected={desktopConnected}
            conflictState={conflict.state}
            onOpenAccount={() => setActiveTab("account")}
          />
        ) : activeTab === "clipboard" ? (
          <div className="h-full overflow-y-auto py-1">
            <PasteGrid />
          </div>
        ) : (
          <SettingsView
            desktopConnected={desktopConnected}
            conflictState={conflict.state}
            onSetAllowConflictOverride={conflict.setAllowSyncDespiteConflict}
            onUnignoreHeuristicDevice={conflict.unignoreHeuristicDevice}
            onOpenAccount={() => setActiveTab("account")}
          />
        )}
      </main>
    </div>
  );
}

export default function App() {
  return (
    <ThemeProvider>
      <I18nProvider>
        <CloudStateProvider>
          <SidePanelShell />
        </CloudStateProvider>
      </I18nProvider>
    </ThemeProvider>
  );
}
