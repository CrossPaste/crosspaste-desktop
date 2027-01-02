# CrossPaste Plugins (desktop)

A plugin is a directory with a `manifest.json` and an executable or script inside the CrossPaste plugins folder.
Desktop supports two runtimes:

- **`runtime: "process"`**: runs on demand when clicked in a clipboard item's right-click menu.
- **`runtime: "service"`**: runs as a long-lived background daemon supervised by CrossPaste with a local NDJSON control channel and capability-gated `/plugin/v1` API.

## Installing

1. Open **Extensions → Plugins** and click **Plugin folder**
   (macOS: `~/Library/Application Support/CrossPaste/plugins`; Windows/Linux: `plugins` under the CrossPaste data
   directory).
2. Copy the plugin into its own sub-folder, e.g. `plugins/uppercase/manifest.json`.
3. Click **Reload plugins**, then turn the plugin on. Plugins start disabled; enabling one asks for confirmation and
   shows the network hosts (and, for `service` plugins, declared capabilities) it requests.
   - **Persisted approval (enabled plugins):** replacing an enabled plugin with a different `version`, `runtime`, or
     `capabilities` turns it off again on reload until you re-confirm.
   - **Pending consent dialog:** if `version`, `runtime`, `pasteTypes`, `hosts`, or `capabilities` change while the
     enable confirmation dialog is open, the dialog is dismissed and the stale approval is rejected.
   - **Headless / terminal usage:** you can also manage plugins from the CLI via `crosspaste plugins list`,
     `crosspaste plugins enable <plugin>` (interactive review prompt, or `--yes` for scripts),
     `crosspaste plugins disable <plugin>`, and `crosspaste plugins restart <plugin>`.

CrossPaste ships one plugin, **Translate** (a submenu of target languages; the source language is detected), and
copies it into the plugin folder on first launch (disabled, like any
plugin). Its source is in [`crates/crosspaste-app/plugins/translate`](../../crates/crosspaste-app/plugins/translate)
and needs nothing beyond what each OS ships: JavaScript for Automation on macOS, `python3` on Linux and Windows
PowerShell on Windows. It is copied only once, so deleting or editing it sticks.

[`uppercase/`](uppercase) is a minimal sample with `run.sh` (macOS/Linux) and `run.ps1` (Windows).

## manifest.json

```json
{
  "id": "com.example.translate",
  "version": "1.2.0",
  "minAppVersion": "2.3.0",
  "name": { "en": "Translate", "zh": "翻译" },
  "pasteTypes": ["text", "html"],
  "runtime": "process",
  "headless": false,
  "hosts": ["api.example.com"],
  "platforms": {
    "macos":   { "arch": ["arm64", "x64"], "command": ["/bin/sh", "run.sh"], "requires": ["curl"] },
    "linux":   { "command": ["/bin/sh", "run.sh"], "requires": ["curl"] },
    "windows": { "arch": ["x64"], "command": ["powershell", "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", "run.ps1"] }
  },
  "actions": [
    { "id": "en", "name": { "en": "English" } },
    { "id": "zh-CN", "name": { "zh": "简体中文" } }
  ],
  "output": "replaceClipboard"
}
```

| Field | Meaning |
|---|---|
| `id` | Reverse-domain id, unique across plugins. Letters, digits, `.`, `_`, `-`. |
| `version` | Semver. |
| `minAppVersion` | Optional. Oldest CrossPaste version the plugin works with. |
| `name` | Menu label per language (`en`, `zh`, `zh_hant`, `ja`, ...). Falls back to English. |
| `pasteTypes` | Required for `process` plugins (optional for `service`). Any of `text`, `html`, `rtf`, `url`, `color`, `image`, `files`. |
| `runtime` | `process` (right-click action) or `service` (background daemon). |
| `hosts` | Hosts the plugin sends data to. Shown on the enable confirmation; not enforced for process/service plugins. |
| `capabilities` | `service` plugins only. Supported values: `devices.read`, `peer.psk`, `clipboard.sync`, `account.read`. Shown on the enable confirmation and enforced by `/plugin/v1`. |
| `service` | Optional `service` lifecycle tuning: `startupTimeoutMs` (`100..=60000`, default `10000`), `shutdownTimeoutMs` (`100..=30000`, default `5000`), `restartPolicy` (`onFailure` default, or `never`). |
| `platforms` | One entry per supported OS (`macos`, `windows`, `linux`). An OS that is missing is unsupported. |
| `platforms.*.arch` | Optional `arm64` / `x64` list; omit for architecture-independent scripts. |
| `platforms.*.command` | argv, run **without a shell**. The working directory is the plugin directory, so `run.sh` resolves there; a relative executable with a separator (`./bin/tool`) resolves strictly inside the plugin directory (`..` traversal and symlinks escaping the plugin directory are rejected, as are UNC, device, and Windows rooted/drive-relative paths). |
| `platforms.*.requires` | Bare executable names on `PATH` or local absolute executable paths (UNC, device, and relative paths are rejected); the plugin is marked unavailable while one is missing. |
| `actions` | Optional. Turns the menu entry into a submenu with one item per action, in the listed order. Each has an `id` (letters, digits, `.`, `_`, `-`), unique within the plugin, and a `name` map (at least one entry, none blank, same language fallback as `name`, then the first declared label). The chosen `id` is passed as `CROSSPASTE_ACTION`. |
| `output` | What CrossPaste does with stdout: `replaceClipboard` (put it on the clipboard), `newPaste` (add it to history without touching the clipboard), `notification` (show it), `openUrl` (open a well-formed `http://` or `https://` URL in the browser; other schemes, bare hosts, control characters, and malformed authorities are rejected). |

## Input and output

- **stdin**: the clicked item as UTF-8 JSON, the same shape as `crosspaste paste --json` with `rawContent` included:
  `id`, `typeName`, `source`, `size`, `tagged`, `createTime`, `remote`, `hash`, `content` (plain-text summary),
  `rawContent` (exact stored text, e.g. HTML markup), `filePaths` (absolute, OS-native paths for `image`/`files`).
- **stdout**: the result as UTF-8. A leading BOM, CRLF line endings and trailing newlines are removed. Empty output is
  reported as an error.
- **stderr**: written to the CrossPaste log. When the process exits non-zero, its tail is shown to the user.
- **Timeout**: 30 seconds, after which the process and all its children are killed.

## Environment

To avoid leaking host credentials, agent sockets, or runtime-injection hooks to plugin subprocesses, CrossPaste filters
the inherited host environment through a cross-platform allowlist rather than forwarding every host variable:

- **Core execution and locale**: `PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `TMPDIR`, `TMP`, `TEMP`, `TZ`, `LANG`,
  `LANGUAGE`, `LC_*`, `TERM`, `COLORTERM`, `NO_COLOR`.
- **Network proxy and CA trust**: `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY`, `NO_PROXY`, `FTP_PROXY` (and lowercase
  equivalents), `SSL_CERT_FILE`, `SSL_CERT_DIR`, `REQUESTS_CA_BUNDLE`, `CURL_CA_BUNDLE`, `NODE_EXTRA_CA_CERTS`.
- **macOS / Linux desktop session and XDG**: `__CF_USER_TEXT_ENCODING`, `DISPLAY`, `WAYLAND_DISPLAY`, `XDG_CONFIG_HOME`,
  `XDG_DATA_HOME`, `XDG_CACHE_HOME`, `XDG_STATE_HOME`, `XDG_RUNTIME_DIR`, `XDG_DATA_DIRS`, `XDG_CONFIG_DIRS`,
  `XDG_SESSION_TYPE`, `XDG_CURRENT_DESKTOP`.
- **Windows runtime essentials**: `SYSTEMROOT`, `WINDIR`, `COMSPEC`, `PATHEXT`, `OS`, `SYSTEMDRIVE`, `USERPROFILE`,
  `HOMEDRIVE`, `HOMEPATH`, `APPDATA`, `LOCALAPPDATA`, `PROGRAMDATA`, `ALLUSERSPROFILE`, `PUBLIC`, `PROGRAMFILES`,
  `PROGRAMFILES(X86)`, `PROGRAMW6432`, `COMMONPROGRAMFILES`, `COMMONPROGRAMFILES(X86)`, `COMMONPROGRAMW6432`,
  `USERNAME`, `USERDOMAIN`, `USERDOMAIN_ROAMINGPROFILE`, `COMPUTERNAME`, `NUMBER_OF_PROCESSORS`,
  `PROCESSOR_ARCHITECTURE`, `PROCESSOR_IDENTIFIER`, `PROCESSOR_LEVEL`, `PROCESSOR_REVISION`, `PSMODULEPATH`.
- **Isolated CLI discovery**: `CROSSPASTE_USER_DATA_DIR`, when set on the host, so `$CROSSPASTE_CLI` targets the same
  instance.

Arbitrary host variables (such as API tokens or custom shell exports) are **not** passed automatically; plugins that
need their own configuration or secrets should read them from a plugin-managed config file or OS credential store.

In addition, CrossPaste explicitly sets:

- `CROSSPASTE_CLI`: absolute path of the bundled `crosspaste` CLI, when available.
- `CROSSPASTE_LANGUAGE`: the CrossPaste UI language (`en`, `zh`, `zh_hant`, `ja`, `ko`, `de`, `es`, `fr`, `pt`, `fa`), for
  plugins whose output depends on the user's language.
- `CROSSPASTE_ACTION`: the `id` of the submenu item the user picked; unset for plugins without `actions`.
- `PYTHONIOENCODING=utf-8`.

On macOS the app is started by launchd with a minimal `PATH` (`/usr/bin:/bin:/usr/sbin:/sbin`). CrossPaste appends
`/opt/homebrew/bin` and `/usr/local/bin`, both when checking `requires` and when running the plugin, so Homebrew tools
are found either way.

## Platform notes

- **Windows PowerShell 5.1** reads and writes the console in the OEM code page. Read stdin and write stdout and stderr as raw
  UTF-8 bytes, as `uppercase/run.ps1` does.
- **macOS**: running a script through an interpreter (`/bin/sh run.sh`) is not affected by Gatekeeper quarantine;
  a downloaded native binary is.
- **Linux**: scripts run through `/bin/sh` need no executable bit; native binaries do.

## Service plugins (`runtime: "service"`)

Service plugins do not appear in clipboard card context menus. While enabled and compatible, CrossPaste starts them
under a supervisor, isolates persistent data under `<storage_root>/plugin-data/<id>`, and stops them cleanly on
disable, manifest reload, or app exit (terminating the Unix process group / Windows Job Object if shutdown times out).

### Control protocol (NDJSON v1 over `stdin`/`stdout`)

Each message is a single UTF-8 JSON line (maximum 64 KiB, `camelCase` fields, discriminated by `type`).

- **Host → Plugin (`stdin`)**:
  - `bootstrap`: `{ protocolVersion: 1, pluginId, pluginVersion, runId, api: { endpoint, token }, dataDir, language, capabilities }`
  - `localeChanged`: `{ language }`
  - `openSettings`: asks the plugin to open its own settings UI
  - `shutdown`: `{ reason: "disabled" | "reload" | "appExit" }`
- **Plugin → Host (`stdout`)**:
  - `ready`: `{ hasSettingsUi?, summary? }`
  - `status`: `{ state: "running" | "degraded" | "permissionRequired", message?, permissionHint? }` (known hints: `macos_accessibility`, `linux_input_group`, `linux_uinput_access`)
  - `notify`: `{ level: "info" | "success" | "warning" | "error", title, message? }`
  - `heartbeat`

Plugins that exit `0` after reporting `ready` remain `Stopped` until manually restarted or re-enabled. Unexpected exits
apply exponential backoff and open a crash circuit breaker after repeated failures; users can recover from the
**Plugins** page using **Restart plugin**.

### Local control-plane API (`/plugin/v1`)

The `api.endpoint` from `bootstrap` serves `/plugin/v1/*` alongside the local CLI transport, using an isolated ephemeral
per-run bearer token (`Authorization: Bearer <token>`) that is revoked immediately when the plugin stops or exits:

| Endpoint | Capability | Purpose |
|---|---|---|
| `GET /plugin/v1/self` | (valid session) | Local device identity, platform, and bound sync port |
| `GET /plugin/v1/devices` | `devices.read` | Paired devices and current online status |
| `GET /plugin/v1/devices/watch` | `devices.read` | Stream/poll device list and transport changes |
| `POST /plugin/v1/peers/{id}/derive-psk` | `peer.psk` | Domain-separated peer PSK derived from long-term ECDH keys |
| `POST /plugin/v1/clipboard/sync-hint` | `clipboard.sync` | Trigger reconnect hint for a disconnected paired peer |
| `GET /plugin/v1/account` | `account.read` | Signed-in account metadata and short-lived plugin assertion token |

## App-bundled read-only plugins & packaging channels

Official prebuilt CrossPaste distributions may ship read-only official plugins (such as `com.crosspaste.mouse`) inside
the application installation alongside the user-writable `plugins/` folder. Native app-bundled plugins are **never**
copied into the user-writable `plugins/` directory so code signatures, macOS nested bundle TCC attribution, and
whole-package updates stay intact.

### Read-only directory layout

| Platform / Package | Default read-only plugins directory | Notes |
|---|---|---|
| macOS `.app` | `CrossPaste.app/Contents/Resources/plugins/` | Nested helper bundles live under `CrossPaste.app/Contents/Helpers/<Helper>.app` (Apple TN2206). Relative `..` executable paths in app-bundled manifests are validated lexically and after symlink resolution to remain strictly inside `CrossPaste.app/Contents`. |
| Windows (Inno Setup, Portable ZIP, MSIX) | `<ExeDir>\plugins\` | Sibling to `CrossPaste.exe` (and `bin\crosspaste-cli.exe` in Inno Setup/MSIX, or inside `bin\plugins\` next to `bin\CrossPaste.exe` in Portable ZIP). |
| Linux (`.deb` / `.rpm`) | `/usr/lib/crosspaste/plugins/` | Resolved automatically relative to `/usr/lib/crosspaste/bin/crosspaste-linux`. |
| Linux (`.tar.gz` / AppImage) | `<root>/plugins/` or `$APPDIR/usr/lib/crosspaste/plugins/` | Resolved automatically relative to the running executable / AppImage `$APPDIR`. |

For local development and testing:
- Set `CROSSPASTE_BUNDLED_PLUGINS_DIR=/path/to/plugins` to point at an explicit read-only bundled plugins directory (or
  set it to an empty string to disable bundled discovery).
- Set `CROSSPASTE_PREFER_USER_PLUGINS=1` in direct (non-Store) builds to prefer a user-directory copy over an equal or
  newer app-bundled version.

### Source precedence, defaults, and seamless upgrades

- **Disabled by default**: app-bundled plugins start disabled with zero process startup, zero OS permission prompts, and
  zero network requests until the user explicitly reviews and confirms the enable dialog.
- **No false `DuplicateId`**: when the same plugin `id` exists in both the app-bundled directory (`AppBundled`) and the
  user-writable directory (`UserInstalled`), CrossPaste arbitrates a single active copy instead of flagging `DuplicateId`:
  - In direct builds, a compatible `UserInstalled` copy with a strictly higher SemVer version (or
    `CROSSPASTE_PREFER_USER_PLUGINS=1`) takes precedence; otherwise `AppBundled` wins.
  - Active `AppBundled` plugins cannot be uninstalled (the Uninstall button is hidden), but can be turned off at any
    time.
- **Seamless host upgrades**: when an enabled `AppBundled` plugin advances to a newer `version` as part of a CrossPaste
  upgrade without changing `runtime` or expanding `capabilities`, `hosts`, `pasteTypes`, or `output`, CrossPaste keeps
  it enabled and atomically advances the persisted approval record in SQLite. Any permission expansion fails closed and
  disables the plugin until the user re-confirms.

### Microsoft Store (MSIX) constraints

On Windows, CrossPaste detects MSIX package identity at runtime via Win32 `GetCurrentPackageFullName` (overridable for
testing via `CROSSPASTE_PACKAGING_CHANNEL=msstore`). Under the Microsoft Store channel:
- In-app remote catalog fetches, archive downloads, and hot-overwriting `.exe` binaries are strictly disabled.
- Active `AppBundled` plugins always take precedence over user-directory copies with the same `id`.
- Official plugin updates are delivered exclusively through Microsoft Store MSIX whole-package updates.
