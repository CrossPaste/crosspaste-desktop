//! Shared idle-memory reclamation helper for Linux UI teardown paths.

use crosspaste_ui_core::AppHost;

fn trim_allocator_memory() {
    #[cfg(target_env = "gnu")]
    // SAFETY: `malloc_trim(0)` is a thread-safe glibc hint with no pointer arguments.
    unsafe {
        let _ = libc::malloc_trim(0);
    }
}

/// Triggers non-blocking SQLite page-cache reclamation on the active host (when present) and
/// asks glibc to return freed heap arenas back to the Linux kernel.
///
/// When a background SQLite `PRAGMA shrink_memory` task is dispatched, `malloc_trim(0)` runs on
/// the blocking worker immediately after SQLite finishes releasing its cached pages so pages
/// freed after waiting on the SQLite connection lock are also returned to the OS. When no host
/// is active or the SQLite shrink is debounced/skipped, trims freed UI/cache pages directly.
pub fn reclaim_idle_memory(host: Option<&AppHost>) {
    let dispatched = host
        .map(|h| h.release_idle_memory_with_callback(trim_allocator_memory))
        .unwrap_or(false);
    if !dispatched {
        trim_allocator_memory();
    }
}
