const NATIVE_HOST_NAME = "com.crosspaste.desktop";
const RECONNECT_BASE_MS = 10_000;
const RECONNECT_MAX_MS = 60_000;
const INITIAL_PROBE_TIMEOUT_MS = 1_500;

type NativeHostCallbacks = {
  onDesktopConnected: () => void;
  onDesktopDisconnected: () => void;
};

let port: chrome.runtime.Port | null = null;
let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
let initialProbeTimer: ReturnType<typeof setTimeout> | null = null;
let callbacks: NativeHostCallbacks | null = null;
let desktopConnected = false;
let initialResolve: ((connected: boolean) => void) | null = null;
let reconnectDelay = RECONNECT_BASE_MS;

export function isDesktopConnected(): boolean {
  return desktopConnected;
}

function settleInitialProbe(connected: boolean): void {
  if (initialProbeTimer !== null) {
    clearTimeout(initialProbeTimer);
    initialProbeTimer = null;
  }
  if (initialResolve) {
    const resolve = initialResolve;
    initialResolve = null;
    resolve(connected);
  }
}

export function initNativeHost(cbs: NativeHostCallbacks): Promise<boolean> {
  callbacks = cbs;
  return new Promise((resolve) => {
    initialResolve = resolve;
    initialProbeTimer = setTimeout(() => {
      settleInitialProbe(desktopConnected);
    }, INITIAL_PROBE_TIMEOUT_MS);
    attemptConnect();
  });
}

function attemptConnect(): void {
  try {
    port = chrome.runtime.connectNative(NATIVE_HOST_NAME);

    port.onMessage.addListener((_msg: unknown) => {
      if (!desktopConnected) {
        desktopConnected = true;
        reconnectDelay = RECONNECT_BASE_MS;
        settleInitialProbe(true);
        callbacks?.onDesktopConnected();
      }
    });

    port.onDisconnect.addListener(() => {
      // Reading lastError marks it as checked, silencing Chrome's
      // "Unchecked runtime.lastError" console noise on every reconnect.
      const reason =
        chrome.runtime.lastError?.message ?? "host closed the connection";
      console.log(`[NativeMessaging] disconnected: ${reason}`);
      port = null;
      if (initialResolve) {
        settleInitialProbe(false);
      } else if (desktopConnected) {
        desktopConnected = false;
        callbacks?.onDesktopDisconnected();
      }
      scheduleReconnect();
    });
  } catch (e) {
    console.log("[NativeMessaging] connectNative failed:", e);
    settleInitialProbe(false);
    scheduleReconnect();
  }
}

function scheduleReconnect(): void {
  if (reconnectTimer) clearTimeout(reconnectTimer);
  const delay = reconnectDelay;
  reconnectDelay = Math.min(reconnectDelay * 2, RECONNECT_MAX_MS);
  reconnectTimer = setTimeout(() => {
    reconnectTimer = null;
    attemptConnect();
  }, delay);
}
