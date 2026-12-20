# Vendored `gtk4-layer-shell` (v1.3.0)

- Upstream: https://github.com/wmww/gtk4-layer-shell (tag `v1.3.0`)
- License: MIT (see [`LICENSE`](./LICENSE)); combined copyright and permission notices for `gtk4-layer-shell` and the statically compiled Wayland protocol stubs (`wlr-layer-shell-unstable-v1`, `xdg-shell`, `ext-session-lock-v1`) are consolidated in [`THIRD_PARTY_NOTICES.txt`](./THIRD_PARTY_NOTICES.txt) and packaged as `LICENSE-gtk4-layer-shell.txt`.
- Pre-generated Wayland client protocol stubs under `generated/` were created with `wayland-scanner -c` so Linux builds do not require `wayland-scanner` or `wayland-protocols` at build time.
- Compiled statically by `apps/linux/build.rs`; `shim.dynamic-list` exports the 9 `wl_proxy_*` shim symbols from the `crosspaste-linux` binary so GTK4 resolves them before `libwayland-client.so.0` without `LD_PRELOAD` or external `libgtk4-layer-shell` distro packages.
