use std::env;
use std::path::PathBuf;

const SHIM_EXPORT_SYMBOLS: &[&str] = &[
    "wl_proxy_destroy",
    "wl_proxy_marshal_array_flags",
    "wl_proxy_marshal_flags",
    "wl_proxy_marshal",
    "wl_proxy_marshal_array",
    "wl_proxy_marshal_constructor",
    "wl_proxy_marshal_constructor_versioned",
    "wl_proxy_marshal_array_constructor",
    "wl_proxy_marshal_array_constructor_versioned",
];

fn main() {
    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let vendor_dir = manifest_dir.join("vendor/gtk4-layer-shell");
    let include_dir = vendor_dir.join("include");
    let src_dir = vendor_dir.join("src");
    let gen_dir = vendor_dir.join("generated");
    let dynamic_list = vendor_dir.join("shim.dynamic-list");

    println!("cargo:rerun-if-changed={}", dynamic_list.display());

    let gtk4 = pkg_config::Config::new()
        .cargo_metadata(false)
        .probe("gtk4")
        .expect("failed to locate gtk4 via pkg-config");
    let wayland_client = pkg_config::Config::new()
        .cargo_metadata(false)
        .probe("wayland-client")
        .expect("failed to locate wayland-client via pkg-config");

    let c_sources = [
        src_dir.join("stolen-from-libwayland.c"),
        src_dir.join("libwayland-shim.c"),
        src_dir.join("xdg-surface-server.c"),
        src_dir.join("layer-surface.c"),
        src_dir.join("session-lock.c"),
        src_dir.join("lock-surface.c"),
        src_dir.join("stubbed-surface.c"),
        src_dir.join("registry.c"),
        src_dir.join("gtk4-layer-shell.c"),
        src_dir.join("gtk4-session-lock.c"),
        gen_dir.join("wlr-layer-shell-unstable-v1.c"),
        gen_dir.join("xdg-shell.c"),
        gen_dir.join("ext-session-lock-v1.c"),
        manifest_dir.join("src/platform/wayland_usable_area.c"),
    ];

    for path in &c_sources {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    for header in [
        include_dir.join("gtk4-layer-shell.h"),
        include_dir.join("gtk4-session-lock.h"),
        src_dir.join("layer-surface.h"),
        src_dir.join("libwayland-shim.h"),
        src_dir.join("lock-surface.h"),
        src_dir.join("registry.h"),
        src_dir.join("session-lock.h"),
        src_dir.join("stolen-from-libwayland.h"),
        src_dir.join("stubbed-surface.h"),
        src_dir.join("xdg-surface-server.h"),
        gen_dir.join("wlr-layer-shell-unstable-v1-client.h"),
        gen_dir.join("xdg-shell-client.h"),
        gen_dir.join("ext-session-lock-v1-client.h"),
    ] {
        println!("cargo:rerun-if-changed={}", header.display());
    }

    let mut build = cc::Build::new();
    build
        .std("gnu11")
        .flag("-fvisibility=hidden")
        .flag("-Wno-pedantic")
        .flag("-Wno-unused-parameter")
        .flag("-Wno-sign-compare")
        .define("GTK_LAYER_SHELL_MAJOR", Some("1"))
        .define("GTK_LAYER_SHELL_MINOR", Some("3"))
        .define("GTK_LAYER_SHELL_MICRO", Some("0"))
        .include(&include_dir)
        .include(&src_dir)
        .include(&gen_dir);

    for path in &gtk4.include_paths {
        build.include(path);
    }
    for path in &wayland_client.include_paths {
        build.include(path);
    }
    for src in &c_sources {
        build.file(src);
    }

    build.compile("gtk4_layer_shell");

    // Link real libwayland-client AFTER our static shim library so symbol lookup from GTK4
    // hits the executable's exported `wl_proxy_*` shims first, and `dlsym(RTLD_NEXT, ...)`
    // resolves cleanly to `libwayland-client.so.0`.
    println!("cargo:rustc-link-lib=wayland-client");
    println!("cargo:rustc-link-lib=dl");

    // Keep and export the 9 Wayland shim symbols in binary targets (`crosspaste-linux`).
    println!(
        "cargo:rustc-link-arg-bins=-Wl,--dynamic-list={}",
        dynamic_list.display()
    );
    for sym in SHIM_EXPORT_SYMBOLS {
        println!("cargo:rustc-link-arg-bins=-Wl,-u,{sym}");
    }
}
