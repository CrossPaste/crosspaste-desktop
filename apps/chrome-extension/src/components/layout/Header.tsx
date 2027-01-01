import { Clipboard, Cloud, MonitorSmartphone, Settings } from "lucide-react";
import { getAvatarInitial, type SidePanelLinkStatus } from "@/shared/cloud";
import { useI18n } from "@/shared/i18n/use-i18n";

export type Tab = "clipboard" | "devices" | "settings" | "account";

interface Props {
  activeTab: Tab;
  onTabChange: (tab: Tab) => void;
  accountEmail?: string | null;
  signedIn?: boolean;
  revoked?: boolean;
  linkStatus?: SidePanelLinkStatus;
}

const navTabs: { id: Exclude<Tab, "account">; labelKey: string; Icon: typeof Clipboard }[] = [
  { id: "clipboard", labelKey: "clipboard", Icon: Clipboard },
  { id: "devices", labelKey: "devices", Icon: MonitorSmartphone },
  { id: "settings", labelKey: "settings", Icon: Settings },
];

function statusDotClass(
  signedIn: boolean,
  revoked: boolean,
  linkStatus: SidePanelLinkStatus,
): string {
  if (revoked) return "bg-m3-error";
  if (!signedIn) return "bg-m3-outline";
  switch (linkStatus) {
    case "connected":
      return "bg-m3-success";
    case "reconnecting":
    case "paused_desktop_conflict":
      return "bg-m3-warning";
    case "inactive":
    default:
      return "bg-m3-outline";
  }
}

export function Header({
  activeTab,
  onTabChange,
  accountEmail = null,
  signedIn = false,
  revoked = false,
  linkStatus = "inactive",
}: Props) {
  const t = useI18n();
  const isAccountActive = activeTab === "account";
  const accountLabel = signedIn && accountEmail
    ? `${t("account")} (${accountEmail})`
    : t("account");

  return (
    <header className="flex items-center justify-between gap-2 px-3 py-2.5 bg-m3-surface">
      <nav
        aria-label={t("cloud_primary_navigation")}
        className="flex-1 min-w-0 flex items-center gap-0.5 rounded-full bg-m3-surface-container p-1"
      >
        {navTabs.map(({ id, labelKey, Icon }) => {
          const isActive = activeTab === id;
          return (
            <button
              key={id}
              type="button"
              aria-current={isActive ? "page" : undefined}
              onClick={() => onTabChange(id)}
              className={`flex-1 min-w-0 flex items-center justify-center gap-1.5 rounded-full px-2.5 py-1.5 text-xs font-medium transition-colors focus-visible:outline-2 focus-visible:outline-offset-1 focus-visible:outline-m3-primary ${
                isActive
                  ? "bg-m3-primary text-m3-on-primary shadow-xs"
                  : "text-m3-on-surface-variant hover:text-m3-on-surface"
              }`}
            >
              <Icon size={15} aria-hidden="true" className="shrink-0" />
              <span className="truncate">{t(labelKey)}</span>
            </button>
          );
        })}
      </nav>

      <button
        type="button"
        aria-label={accountLabel}
        aria-current={isAccountActive ? "page" : undefined}
        title={accountLabel}
        onClick={() => onTabChange("account")}
        className={`relative flex items-center justify-center w-9 h-9 rounded-full shrink-0 text-xs font-semibold transition-colors focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-m3-primary ${
          isAccountActive
            ? "bg-m3-primary text-m3-on-primary ring-2 ring-m3-primary/35"
            : signedIn
              ? "bg-m3-primary-container text-m3-on-primary-container hover:opacity-90"
              : "bg-m3-surface-container text-m3-on-surface-variant hover:text-m3-on-surface hover:bg-m3-surface-container-high"
        }`}
      >
        {signedIn ? (
          <span aria-hidden="true">{getAvatarInitial(accountEmail)}</span>
        ) : (
          <Cloud size={17} aria-hidden="true" />
        )}
        <span
          aria-hidden="true"
          className={`absolute bottom-0 end-0 w-2.5 h-2.5 rounded-full ring-2 ring-m3-surface ${statusDotClass(
            signedIn,
            revoked,
            linkStatus,
          )}`}
        />
      </button>
    </header>
  );
}
