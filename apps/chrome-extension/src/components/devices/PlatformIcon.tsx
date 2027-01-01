import {
  Chrome,
  Laptop,
  Monitor,
  Smartphone,
  Terminal,
  Cpu,
} from "lucide-react";
import type { DevicePlatformKind } from "@/shared/cloud";

interface Props {
  kind: DevicePlatformKind;
  size?: number;
  className?: string;
}

const PLATFORM_STYLES: Record<
  DevicePlatformKind,
  { bg: string; color: string; Icon: typeof Laptop }
> = {
  macos: {
    bg: "bg-settings-indigo-bg",
    color: "text-settings-indigo",
    Icon: Laptop,
  },
  windows: {
    bg: "bg-settings-blue-bg",
    color: "text-settings-blue",
    Icon: Monitor,
  },
  linux: {
    bg: "bg-settings-purple-bg",
    color: "text-settings-purple",
    Icon: Terminal,
  },
  ios: {
    bg: "bg-settings-cyan-bg",
    color: "text-settings-cyan",
    Icon: Smartphone,
  },
  android: {
    bg: "bg-settings-green-bg",
    color: "text-settings-green",
    Icon: Smartphone,
  },
  extension: {
    bg: "bg-m3-primary-container",
    color: "text-m3-primary",
    Icon: Chrome,
  },
  other: {
    bg: "bg-m3-surface-container-high",
    color: "text-m3-on-surface-variant",
    Icon: Cpu,
  },
};

export function PlatformBadgeIcon({ kind, size = 18 }: { kind: DevicePlatformKind; size?: number }) {
  const { bg, color, Icon } = PLATFORM_STYLES[kind] ?? PLATFORM_STYLES.other;
  return (
    <div
      aria-hidden="true"
      className={`flex items-center justify-center w-9 h-9 rounded-[10px] shrink-0 ${bg} ${color}`}
    >
      <Icon size={size} />
    </div>
  );
}

export function PlatformInlineIcon({ kind, size = 12, className = "" }: Props) {
  const { Icon } = PLATFORM_STYLES[kind] ?? PLATFORM_STYLES.other;
  return <Icon size={size} aria-hidden="true" className={className} />;
}
