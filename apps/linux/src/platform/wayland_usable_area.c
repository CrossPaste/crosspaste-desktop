#include <gdk/gdk.h>
#include <gdk/wayland/gdkwayland.h>
#include <stdbool.h>
#include <stdint.h>
#include <string.h>
#include <wayland-client.h>

#include "wlr-layer-shell-unstable-v1-client.h"

struct usable_area_probe {
    struct wl_compositor *compositor;
    struct zwlr_layer_shell_v1 *layer_shell;
    uint32_t layer_shell_version;
    uint32_t width;
    uint32_t height;
    bool configured;
};

static void probe_registry_global(
    void *data,
    struct wl_registry *registry,
    uint32_t id,
    const char *interface,
    uint32_t version
) {
    struct usable_area_probe *probe = (struct usable_area_probe *)data;
    if (!probe->compositor && strcmp(interface, wl_compositor_interface.name) == 0) {
        probe->compositor = (struct wl_compositor *)wl_registry_bind(
            registry, id, &wl_compositor_interface, 1
        );
    } else if (!probe->layer_shell && strcmp(interface, zwlr_layer_shell_v1_interface.name) == 0) {
        uint32_t bind_version = version < 3 ? version : 3;
        probe->layer_shell = (struct zwlr_layer_shell_v1 *)wl_registry_bind(
            registry, id, &zwlr_layer_shell_v1_interface, bind_version
        );
        probe->layer_shell_version = bind_version;
    }
}

static void probe_registry_global_remove(
    void *data,
    struct wl_registry *registry,
    uint32_t id
) {
    (void)data;
    (void)registry;
    (void)id;
}

static const struct wl_registry_listener probe_registry_listener = {
    .global = probe_registry_global,
    .global_remove = probe_registry_global_remove,
};

static void probe_layer_surface_configure(
    void *data,
    struct zwlr_layer_surface_v1 *surface,
    uint32_t serial,
    uint32_t width,
    uint32_t height
) {
    struct usable_area_probe *probe = (struct usable_area_probe *)data;
    probe->width = width;
    probe->height = height;
    probe->configured = true;
    zwlr_layer_surface_v1_ack_configure(surface, serial);
}

static void probe_layer_surface_closed(
    void *data,
    struct zwlr_layer_surface_v1 *surface
) {
    (void)data;
    (void)surface;
}

static const struct zwlr_layer_surface_v1_listener probe_layer_surface_listener = {
    .configure = probe_layer_surface_configure,
    .closed = probe_layer_surface_closed,
};

/*
 * Queries the compositor's usable logical size (output size minus positive exclusive zones such
 * as panels/status bars) on `monitor` via a bufferless, never-mapped `zwlr_layer_surface_v1`
 * anchored to all four edges with `exclusive_zone = 0` on a private `wl_event_queue`.
 *
 * Returns 1 and writes `out_width` / `out_height` on success, or 0 if unavailable.
 */
int cp_layer_query_usable_size(GdkMonitor *monitor, int *out_width, int *out_height) {
    if (!out_width || !out_height) {
        return 0;
    }

    GdkDisplay *gdk_display = monitor ? gdk_monitor_get_display(monitor) : gdk_display_get_default();
    if (!gdk_display || !GDK_IS_WAYLAND_DISPLAY(gdk_display)) {
        return 0;
    }

    struct wl_display *display = gdk_wayland_display_get_wl_display(gdk_display);
    if (!display) {
        return 0;
    }

    struct wl_output *output = NULL;
    if (monitor) {
        if (!GDK_IS_WAYLAND_MONITOR(monitor)) {
            return 0;
        }
        output = gdk_wayland_monitor_get_wl_output(monitor);
    }

    struct wl_event_queue *queue = wl_display_create_queue(display);
    if (!queue) {
        return 0;
    }

    struct wl_display *display_wrapper = (struct wl_display *)wl_proxy_create_wrapper(display);
    if (!display_wrapper) {
        wl_event_queue_destroy(queue);
        return 0;
    }
    wl_proxy_set_queue((struct wl_proxy *)display_wrapper, queue);

    struct usable_area_probe probe;
    memset(&probe, 0, sizeof(probe));

    int ok = 0;
    struct wl_registry *registry = wl_display_get_registry(display_wrapper);
    struct wl_surface *surface = NULL;
    struct zwlr_layer_surface_v1 *layer_surface = NULL;

    if (!registry) {
        goto cleanup;
    }
    wl_registry_add_listener(registry, &probe_registry_listener, &probe);
    if (wl_display_roundtrip_queue(display, queue) < 0) {
        goto cleanup;
    }
    if (!probe.compositor || !probe.layer_shell) {
        goto cleanup;
    }

    surface = wl_compositor_create_surface(probe.compositor);
    if (!surface) {
        goto cleanup;
    }
    layer_surface = zwlr_layer_shell_v1_get_layer_surface(
        probe.layer_shell,
        surface,
        output,
        ZWLR_LAYER_SHELL_V1_LAYER_OVERLAY,
        "crosspaste-usable-area-probe"
    );
    if (!layer_surface) {
        goto cleanup;
    }

    zwlr_layer_surface_v1_set_anchor(
        layer_surface,
        ZWLR_LAYER_SURFACE_V1_ANCHOR_TOP |
            ZWLR_LAYER_SURFACE_V1_ANCHOR_BOTTOM |
            ZWLR_LAYER_SURFACE_V1_ANCHOR_LEFT |
            ZWLR_LAYER_SURFACE_V1_ANCHOR_RIGHT
    );
    zwlr_layer_surface_v1_set_size(layer_surface, 0, 0);
    zwlr_layer_surface_v1_set_exclusive_zone(layer_surface, 0);
    zwlr_layer_surface_v1_add_listener(layer_surface, &probe_layer_surface_listener, &probe);
    wl_surface_commit(surface);

    if (wl_display_roundtrip_queue(display, queue) >= 0 &&
        probe.configured &&
        probe.width > 0 &&
        probe.height > 0) {
        *out_width = (int)probe.width;
        *out_height = (int)probe.height;
        ok = 1;
    }

cleanup:
    if (layer_surface) {
        zwlr_layer_surface_v1_destroy(layer_surface);
    }
    if (surface) {
        wl_surface_destroy(surface);
    }
    if (probe.layer_shell) {
        if (probe.layer_shell_version >= 3) {
            zwlr_layer_shell_v1_destroy(probe.layer_shell);
        } else {
            wl_proxy_destroy((struct wl_proxy *)probe.layer_shell);
        }
    }
    if (probe.compositor) {
        wl_compositor_destroy(probe.compositor);
    }
    if (registry) {
        wl_registry_destroy(registry);
    }
    wl_display_flush(display);
    wl_proxy_wrapper_destroy(display_wrapper);
    wl_event_queue_destroy(queue);
    return ok;
}
