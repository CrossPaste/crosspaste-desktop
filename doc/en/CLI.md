---
outline: deep
---

# Command-Line Interface

CrossPaste ships with a native command-line client (`crosspaste`) that talks to the CrossPaste application running on the same machine — the desktop app, or the [headless daemon](#headless-daemon-linux-servers) on a server without a graphical session. Use it to copy, paste, search, and manage your clipboard history from the terminal and from shell scripts.

The CLI is a thin client: every command goes through the local CrossPaste application (over a Unix domain socket on macOS/Linux, or an authenticated loopback TCP endpoint on Windows), so the terminal always sees the same history, tags, and devices as the UI, and text copied from the CLI syncs to your other devices like any other paste.

## Installation

The CLI binary is bundled with every desktop package. What differs per platform is how it gets on your `PATH`:

| Platform | Terminal command | PATH setup |
|---|---|---|
| macOS | `crosspaste` | On first launch the app offers to install the command; you can also install or repair it any time from **Extensions → Command Line** in the app. This creates a `/usr/local/bin/crosspaste` symlink to `/Applications/CrossPaste.app/Contents/Resources/bin/crosspaste-cli`. |
| Windows (Inno Setup installer) | `crosspaste-cli` | Optional during setup ("Add CrossPaste CLI to user PATH"), or managed later from **Extensions → Command Line** in the app. |
| Windows (Microsoft Store) | `crosspaste` / `crosspaste-cli` | Automatic. The MSIX package registers both `crosspaste.exe` and `crosspaste-cli.exe` execution aliases pointing to `bin\crosspaste-cli.exe`. |
| Windows (Portable ZIP) | `crosspaste-cli` | Manual: add the extracted `app\bin\` directory to your `PATH` (the binary is named `crosspaste-cli.exe` there). |
| Linux (deb / rpm) | `crosspaste` | Automatic. The package installs `/usr/bin/crosspaste` linked to `/usr/lib/crosspaste/bin/crosspaste`. |
| Linux (tarball) | `crosspaste` | Run `./install-user.sh` inside the extracted directory to symlink `~/.local/bin/crosspaste` (and `crosspaste-linux`), or link `<install-dir>/bin/crosspaste` into your `PATH`. |
| Linux (AppImage) | `crosspaste` / `--cli` | Symlink the AppImage as `crosspaste` (e.g. `ln -s /path/to/CrossPaste.AppImage ~/.local/bin/crosspaste`) or invoke `./CrossPaste.AppImage --cli <args>`. |

## Commands

| Command | Description |
|---|---|
| `status` | Show whether the app is running, plus version, device and paste counts. Never auto-starts the app. |
| `paste [id]` | Show the most recent paste, or a specific paste by ID. Image pastes render inline in terminals that support it (iTerm2, WezTerm, Kitty, Ghostty) and always list their stored file paths. |
| `history [query]` | List recent paste history, or search it when query words are given. Filters mirror the search window: `--type` (repeat for several), `--tag`, `--sort newest\|oldest`, plus `--limit` and `--format`. |
| `pick [query]` | Full-screen interactive picker: type to fuzzy-filter, ↑/↓ to select, Enter copies the selected paste (any type) via CrossPaste. Ctrl-E edits it in `$EDITOR`; Ctrl-T/Ctrl-G open a type/tag selector bar where ←/→ choose a value live; Ctrl-S toggles the sort order; Tab toggles a preview panel (image pastes render their first image inline, size-capped, on iTerm2/WezTerm/Kitty/Ghostty); `?` shows help; Esc cancels (exit code 130). |
| `copy [text]` | Copy text via CrossPaste: stores it in history and syncs it to your devices; the system clipboard is set when the desktop app (not the headless daemon) is running. Reads stdin when piped. |
| `edit [id]` | Open the most recent paste (or a specific paste by ID) in `$VISUAL`/`$EDITOR` and update it in place: the paste keeps its ID, type, and tags. HTML/RTF edit their source markup and stay HTML/RTF, links edit the URL, colors edit the `#RRGGBBAA` value. Saving without changes updates nothing. Like editing inside the app, the change is not re-synced to devices that already received the original. |
| `delete <id>` | Delete a paste by ID. |
| `devices` | List paired devices and their connection state. |
| `devices add <host[:port]>` | Manually add or refresh a device by IPv4 address or hostname (default port `13129`), for networks without mDNS (containers, VMs/NAT, routed servers, VPNs) or to update a paired device's address. |
| `devices remove <id>` | Unpair a device (a unique prefix of its app instance id is enough); it stops syncing until paired again. |
| `devices block <id>` | Hide a nearby unpaired device from discovery (same as Block on the Devices page, a unique prefix is enough). |
| `devices unblock <id>` | Let a blocked device show up in discovery again (requires the full app instance id). |
| `pair` | Pair with a nearby device, or connect directly with `--address <host[:port]>` (or positional `<host[:port]>`) when mDNS is unavailable (see [Pairing from the terminal](#pairing-from-the-terminal)). |
| `token` | Show this device's 6-digit pairing code while another device is pairing with it — the acceptor-side counterpart of `pair`, needed when this machine runs the headless daemon. `--wait` blocks until a pairing request arrives (`--timeout` seconds, default 600). |
| `config` | View configuration; `config set <key> <value>` changes it. |
| `tags` | Manage paste tags (`create`, `delete`). |
| `plugins` / `plugins list` | List installed local `process` and `service` plugins, their directory, runtime, enable state, capabilities, and live service status. |
| `plugins enable <plugin>` | Review a plugin's runtime, paste types, declared hosts, and capabilities, then approve and enable it (`--yes` / `-y` skips the interactive prompt for scripts). Accepts a plugin `id` or directory name. |
| `plugins disable <plugin>` | Disable an enabled plugin (stops running `service` plugins). Accepts a plugin `id` or directory name. |
| `plugins restart <plugin>` | Restart an enabled `service` plugin (for example after granting permissions or recovering from a crash). |
| `version` | Show the CLI version. |
| `watch` | Stream new pastes as they arrive — including entries synced from other devices — one per line, until interrupted. Filters: `--type` (repeat for several), `--tag`; `--format line\|json\|id`. |

The most common commands have single-letter aliases: `c` = `copy`, `p` = `paste`, `h` = `history`.

Global options:

- `--json` — machine-readable JSON output for any command.
- `--start` / `--no-start` — when the app is not running, launch it without asking / never launch it. The default is to ask on an interactive terminal, and to fail fast with exit code 3 otherwise (a script is never blocked waiting for input).
- `--generate-completion <shell>` — print a completion script for `bash`, `zsh`, `fish`, `powershell`, or `elvish` and exit.

On Linux, the GUI binary (`crosspaste-linux`) also accepts `--minimize`, `--probe-session`, and `--trigger <action>` (e.g. `crosspaste-linux --trigger show_search`) for binding compositor-level global shortcuts on Wayland.

Run `crosspaste --help` or `crosspaste <command> --help` for the full reference.

## Piping and scripting

The CLI is built to compose with other tools. Prompts and progress messages go to stderr, so stdout stays clean for pipes.

Copy from a pipe — when input is piped and no command is given, the CLI behaves as `copy`, so the command name can be dropped entirely:

```sh
git log -1 --format=%H | crosspaste
cat notes.md | crosspaste
history | grep test | crosspaste copy   # the explicit form works the same
```

Print only the paste content (no decoration), for piping onward. `--raw` reproduces the content exactly as stored — HTML/RTF pastes print their source markup; `--summary` prints the plain-text rendering instead:

```sh
crosspaste paste --raw | pbcopy
crosspaste paste --raw --no-newline > snippet.html
crosspaste paste --summary            # HTML/RTF converted to plain text
```

For an image paste, `--raw` dumps the stored image bytes, so a screenshot copied on any device can be piped straight into a file or another tool. This works for single-image pastes; a paste containing several images fails with the list of stored file paths instead:

```sh
crosspaste paste --raw > screenshot.png
crosspaste paste --raw | magick - -resize 50% small.png
```

On Windows, redirect through cmd — `cmd /c "crosspaste paste --raw > shot.png"` (Microsoft Store) or `cmd /c "crosspaste-cli paste --raw > shot.png"` (Inno Setup installer / Portable ZIP) — or use PowerShell 7.4+. Windows PowerShell 5.1's `>` re-encodes native command output as UTF-16 text and corrupts binary data.

List and bulk-process history:

```sh
# One paste ID per line — combine with xargs (read-only example)
crosspaste history --format id | xargs -n1 -I{} crosspaste paste {} --summary

# Search with filters — query words need no quotes
crosspaste history TODO --type text --sort oldest

# JSON output — combine with jq
crosspaste history TODO --format json | jq '.items[].preview'
```

React to new pastes as they arrive — `watch` streams every new entry (a copy on this machine, a `crosspaste copy`, or an entry synced from another device) and runs until interrupted. Existing history is not replayed; the stream starts at "now". The default `line` output prints each item's single-line preview (`preview`, which uses the custom title/edited name if one is set rather than the raw stored content). When a script needs the exact stored URL or bytes, stream IDs with `--format id` and fetch each item via `paste --raw`. `watch` is a live feed, not a durable queue — events that arrive while the CLI is not running are not delivered later:

```sh
# Download every video link copied on any of your devices (fetch raw URL by ID so custom titles are not passed)
crosspaste watch --type link --format id | while IFS= read -r id; do
  url="$(crosspaste paste "$id" --raw --no-newline)"
  [ -n "$url" ] && yt-dlp -- "$url"
done

# Full metadata as one JSON object per line
crosspaste watch --format json | jq '.preview'

# Exact bytes: take IDs from the stream and fetch each paste raw
crosspaste watch --format id | while read -r id; do
  crosspaste paste "$id" --raw > "paste-$id.txt"
done
```

### Exit codes

Scripts can rely on:

| Code | Meaning |
|---|---|
| 0 | Success |
| 1 | Error (request failed, paste not found, ...) |
| 2 | Usage error (unknown option, missing argument, ...) |
| 3 | CrossPaste is not running (or still starting) |

For example, `crosspaste status` (which never auto-starts the app) makes a convenient health check:

```sh
if ! crosspaste status > /dev/null; then
  echo "CrossPaste is not ready"
fi
```

## Pairing from the terminal

`crosspaste pair` pairs this machine with another CrossPaste device without touching the UI — the flow every other sync feature builds on:

1. The command lists nearby unpaired devices discovered on the local network (plus devices that are already known but not yet trusted). Pick one by number, skip the list with `--target <app-instance-id>`, or connect directly to an IPv4 address or hostname with `--address <host[:port]>` (shorthand: `crosspaste pair <host[:port]>`; port defaults to `13129`).
2. The target device displays a 6-digit code — in the app UI on desktop and mobile, or via `crosspaste token` when the target runs the headless daemon. Confirm on that device if it asks.
3. Type the code in the terminal (input is hidden). On success the two devices trust each other and start syncing.

Pairing is a human confirmation by design, so `pair` requires an interactive terminal — piping input into it is a usage error. You get up to 5 code attempts per session; on normal exit the CLI cancels an in-progress session, and a session orphaned by an interrupt (Ctrl-C) is reclaimed by a server-side timeout.

If the device list comes up empty, make sure CrossPaste is running on the other device, both machines are on the same network, and multicast/mDNS traffic is not blocked by a firewall — or connect directly by address as shown below.

### Pairing without mDNS (containers, VMs, routed networks, VPNs)

When multicast DNS cannot cross between devices — for example a Docker container, an OrbStack/utility VM behind NAT, a remote server on a routed subnet, or a Tailscale/WireGuard link — supply the peer's IPv4 address or hostname directly (`<host>[:port]`, port defaults to `13129`):

```sh
# Pair directly through the running daemon or desktop app:
crosspaste pair --address 10.20.0.5            # default port 13129
crosspaste pair --address ubuntu.orb.local:13200
crosspaste pair 10.20.0.5:13129                # positional shorthand

# Or add/update the device first without starting interactive pairing
# (also reconnects an already-paired device whose IP or port changed):
crosspaste devices add 10.20.0.5:13129
```

Make sure the target device has "Discoverable by new devices" (`sync.enableDiscovery`) enabled and its TCP port is reachable.

### Pairing with a headless daemon

When the device being paired *with* has no screen — it runs the headless daemon — its pairing code is shown by `crosspaste token` on that machine instead of a dialog:

```sh
# On the daemon machine (e.g. over SSH), before or during pairing:
crosspaste token --wait

# On the other machine, start pairing (by mDNS discovery, or directly by address
# when mDNS is unavailable), then type the code the daemon machine printed.
crosspaste pair
# or without mDNS:
crosspaste pair --address <daemon-host>[:port]
```

The code goes to stdout on its own line (`CODE=$(crosspaste token)` works in scripts); all explanatory text goes to stderr. Without `--wait` the command reports the code only if a pairing attempt is already in progress, and exits with code 1 otherwise.

## Managing plugins from the terminal

Local `process` and `service` plugins (such as `crosspaste-mouse`) can be inspected and managed entirely from the terminal — including on servers running the headless daemon:

```sh
# List installed plugins and see the plugins directory path
crosspaste plugins list

# Review permissions (hosts / capabilities) and approve enabling a plugin
# Accepts either the plugin's directory name or manifest id
crosspaste plugins enable crosspaste-mouse

# Non-interactive scripts must opt in explicitly after reviewing the manifest
crosspaste plugins enable com.crosspaste.mouse --yes

# Restart a running, degraded, or crashed service plugin
crosspaste plugins restart crosspaste-mouse

# Disable a plugin (stops running service plugins cleanly)
crosspaste plugins disable crosspaste-mouse
```

By default `plugins enable` prints the plugin's runtime, paste types, declared network hosts, and service capabilities to stderr and asks for explicit confirmation (`[y/N]`); if `manifest.json` changes on disk before you confirm, the daemon rejects the stale approval. Without a terminal, `plugins enable` fails with exit code 2 unless `--yes` (`-y`) is passed. All `plugins` subcommands support `--json`.

## Headless daemon (Linux servers)

CrossPaste also runs on machines without a graphical session — a Linux server over SSH, for example. Start the bundled `crosspaste` binary with `--headless`: full sync engine, paste history database, and CLI endpoint, with no GUI window and no system-clipboard dependency. `crosspaste copy` on such a machine adds the content straight to history and syncs it to your paired devices; `crosspaste paste --raw` fetches what you copied elsewhere.

### Getting started

There are two mutually exclusive ways to run the daemon: let the CLI launch it on demand (this section), or have systemd supervise it ([next section](#running-as-a-systemd-user-service)). Pick one — if you want the daemon supervised and started at boot, skip the CLI launch and set up the systemd unit directly.

For the on-demand path: install the deb/rpm (or unpack the tarball) as described in [Installation](#installation), then run any command that needs the daemon (`status` is the one exception — it never auto-starts):

```sh
crosspaste history
```

When the daemon is not running, the CLI offers to start it (or use `--start` to skip the question; scripts get exit code 3 instead of a prompt). Then pair with your other devices:

```sh
crosspaste pair
```

The GUI and the daemon are one peer: they share the same data directory and single-instance lock, so exactly one of them runs per user at a time.

### Running as a systemd user service

For a server you want the daemon supervised and started at boot. The daemon is per-user (its data and socket live in your home directory), so use a systemd **user** unit, not a system one.

If a CLI-launched (unmanaged) daemon is already running, stop it **before** enabling the unit — the two are the same single-instance daemon, so each systemd start attempt would otherwise die against the instance lock and `Restart=on-failure` would keep retrying:

```sh
kill "$(cat ~/.local/share/.crosspaste/crosspaste.pid)"   # graceful shutdown (SIGTERM)
```

Create `~/.config/systemd/user/crosspaste.service`:

```ini
[Unit]
Description=CrossPaste headless daemon

[Service]
# deb/rpm install path; for a tarball use <install-dir>/bin/crosspaste
ExecStart=/usr/lib/crosspaste/bin/crosspaste --headless
Restart=on-failure

[Install]
WantedBy=default.target
```

Enable it, and allow it to run while you are not logged in:

```sh
systemctl --user daemon-reload
systemctl --user enable --now crosspaste
sudo loginctl enable-linger "$USER"   # start at boot, keep running after logout
```

There is deliberately no `daemon start/stop` CLI subcommand: `systemctl --user stop crosspaste` (or plain SIGTERM) shuts the daemon down gracefully, and `crosspaste status` reports whether it is running.

Once systemd owns the daemon, keep it that way: if the unit is stopped and a CLI command offers to start CrossPaste, decline (or run with `--no-start`) and use `systemctl --user start crosspaste` instead, so the daemon stays supervised.

### macOS (launchd)

A headless macOS machine is rare, but the equivalent is a LaunchAgent. Only use this on a Mac where the desktop app never runs: the app and the daemon are one peer sharing a single-instance lock, so with the GUI running launchd would keep restarting the daemon into that lock. Create `~/Library/LaunchAgents/com.crosspaste.daemon.plist`:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>com.crosspaste.daemon</string>
  <key>ProgramArguments</key>
  <array>
    <string>/Applications/CrossPaste.app/Contents/Resources/bin/crosspaste-cli</string>
    <string>--headless</string>
  </array>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><true/>
</dict>
</plist>
```

Then `launchctl load ~/Library/LaunchAgents/com.crosspaste.daemon.plist`.

### Troubleshooting

- `crosspaste status` shows whether the daemon is up; exit code 3 means not running.
- `crosspaste --headless` writes diagnostic logs to `stderr` (controlled by `RUST_LOG`, default `info`) rather than to a `logs/` directory:
  - Foreground runs: run `RUST_LOG=debug crosspaste --headless` to inspect logs directly in the terminal.
  - Linux `systemd --user` service: view logs with `journalctl --user -u crosspaste`.
  - macOS `launchd` LaunchAgent: add `StandardErrorPath` in the plist if you want stderr captured to a file.
  - On-demand auto-launch from the CLI discards the child process's `stderr`; stop the background instance and run it in the foreground or under systemd/launchd when diagnosing startup or sync issues.
- A second instance refuses to start with an error on stderr and a non-zero exit — that includes trying to start the daemon while the desktop app is running (the GUI and the daemon are one peer per user).
- Automatic device discovery needs mDNS/multicast on the local network; if `crosspaste pair` finds nothing (for example in containers, VMs, or routed networks), check the firewall or connect directly with `crosspaste pair --address <host[:port]>` (or `crosspaste devices add <host[:port]>`).

## Shell completion

The CLI can generate completion scripts for `bash`, `zsh`, `fish`, `powershell`, and `elvish`:

```sh
# bash (~/.bashrc)
source <(crosspaste --generate-completion bash)

# zsh (~/.zshrc)
source <(crosspaste --generate-completion zsh)

# fish
crosspaste --generate-completion fish > ~/.config/fish/completions/crosspaste.fish
```

```powershell
# PowerShell ($PROFILE) — Microsoft Store (`crosspaste`)
crosspaste --generate-completion powershell | Out-String | Invoke-Expression

# PowerShell ($PROFILE) — Inno Setup installer / Portable ZIP (`crosspaste-cli`)
# The generated script registers completions for `crosspaste`; remap `-CommandName` for `crosspaste-cli`:
((crosspaste-cli --generate-completion powershell | Out-String) -replace "-CommandName 'crosspaste'", "-CommandName 'crosspaste-cli'") | Invoke-Expression
```

## Colors

Human-readable output uses a few colors (paste types, device states, app status). Colors are automatically disabled when output is not a terminal, and the [`NO_COLOR`](https://no-color.org) environment variable is respected.

## Development

To test the CLI against a development app or daemon instance without packaging a release build:

```sh
# Terminal 1: start the dev headless daemon (debug builds default to .dev-data/)
cargo run -p crosspaste-cli -- --headless

# Terminal 2: run the debug CLI against it
cargo run -p crosspaste-cli -- history -n 5
```

Debug builds automatically use `<repo>/.dev-data/` as their user-data directory so they never touch an installed CrossPaste instance's live database. Set `CROSSPASTE_USER_DATA_DIR` explicitly to target any custom directory — useful when running a release binary or testing multiple local instances:

```sh
CROSSPASTE_USER_DATA_DIR=.dev-data ./target/debug/crosspaste history
```

A PATH-installed CLI also finds a dev instance on its own: debug builds write a `cli-endpoint.dev.json` pointer into the installed app's default user-data directory, and the CLI falls back to it whenever the installed app is not live (a one-line note on stderr tells you a dev instance answered). A live installed app always wins; use `CROSSPASTE_USER_DATA_DIR` to force the dev instance while both are running.

When stdout is not a TTY, pass the width explicitly via `COLUMNS` (the CLI honors it whenever stdout is not interactive):

```sh
COLUMNS=$(tput cols) cargo run -p crosspaste-cli -- history
```

When `CROSSPASTE_USER_DATA_DIR` is set, the CLI never offers to auto-launch the installed app; start the target instance yourself.
