import { useState, useEffect, useCallback } from "react";
import {
  INITIAL_DESKTOP_CONFLICT_STATE,
  type DesktopConflictState,
} from "@/shared/conflict/desktop-conflict-types";

export interface DesktopConflictController {
  readonly state: DesktopConflictState;
  readonly loading: boolean;
  readonly setAllowSyncDespiteConflict: (allow: boolean) => Promise<void>;
  readonly ignoreHeuristicDevice: (deviceId: string) => Promise<void>;
  readonly unignoreHeuristicDevice: (deviceId: string) => Promise<void>;
  readonly dismissHeuristicConflict: () => Promise<void>;
}

/**
 * Reactive Side Panel hook backed by MV3 Service Worker persistent conflict state.
 * Survives Service Worker sleep/restart and Side Panel reopen without stale state.
 */
export function useDesktopConflictState(): DesktopConflictController {
  const [state, setState] = useState<DesktopConflictState>(
    INITIAL_DESKTOP_CONFLICT_STATE,
  );
  const [loading, setLoading] = useState(true);

  useEffect(() => {
    let active = true;
    (async () => {
      try {
        const res = (await chrome.runtime.sendMessage({
          type: "GET_DESKTOP_CONFLICT_STATE",
        })) as { conflictState?: DesktopConflictState } | undefined;
        if (active && res?.conflictState) {
          setState(res.conflictState);
        }
      } catch {
        // Ignore when background worker is unavailable (e.g. unit/stub env).
      } finally {
        if (active) setLoading(false);
      }
    })();

    const listener = (message: {
      type?: string;
      conflictState?: DesktopConflictState;
      connected?: boolean;
    }) => {
      if (message.type === "DESKTOP_CONFLICT_CHANGED" && message.conflictState) {
        setState(message.conflictState);
      } else if (message.type === "DESKTOP_STATUS_CHANGED") {
        setState((prev) => ({
          ...prev,
          desktopConnected: Boolean(message.connected),
        }));
      }
    };
    chrome.runtime.onMessage.addListener(listener);
    return () => {
      active = false;
      chrome.runtime.onMessage.removeListener(listener);
    };
  }, []);

  const setAllowSyncDespiteConflict = useCallback(async (allow: boolean) => {
    try {
      const res = (await chrome.runtime.sendMessage({
        type: "SET_DESKTOP_CONFLICT_OVERRIDE",
        allow,
      })) as { conflictState?: DesktopConflictState } | undefined;
      if (res?.conflictState) {
        setState(res.conflictState);
      }
    } catch {
      // Ignore transient messaging failure.
    }
  }, []);

  const ignoreHeuristicDevice = useCallback(async (deviceId: string) => {
    try {
      const res = (await chrome.runtime.sendMessage({
        type: "IGNORE_HEURISTIC_DEVICE",
        deviceId,
      })) as { conflictState?: DesktopConflictState } | undefined;
      if (res?.conflictState) {
        setState(res.conflictState);
      }
    } catch {
      // Ignore transient messaging failure.
    }
  }, []);

  const unignoreHeuristicDevice = useCallback(async (deviceId: string) => {
    try {
      const res = (await chrome.runtime.sendMessage({
        type: "UNIGNORE_HEURISTIC_DEVICE",
        deviceId,
      })) as { conflictState?: DesktopConflictState } | undefined;
      if (res?.conflictState) {
        setState(res.conflictState);
      }
    } catch {
      // Ignore transient messaging failure.
    }
  }, []);

  const dismissHeuristicConflict = useCallback(async () => {
    try {
      const res = (await chrome.runtime.sendMessage({
        type: "DISMISS_HEURISTIC_CONFLICT",
      })) as { conflictState?: DesktopConflictState } | undefined;
      if (res?.conflictState) {
        setState(res.conflictState);
      }
    } catch {
      // Ignore transient messaging failure.
    }
  }, []);

  return {
    state,
    loading,
    setAllowSyncDespiteConflict,
    ignoreHeuristicDevice,
    unignoreHeuristicDevice,
    dismissHeuristicConflict,
  };
}

/** Convenience boolean hook preserving existing API surface. */
export function useDesktopStatus(): boolean {
  return useDesktopConflictState().state.desktopConnected;
}
