using System.Diagnostics;
using System.Runtime.InteropServices;
using CrossPaste.Core;

namespace CrossPaste.Windows;

/// <summary>
/// Gently reclaims native SQLite page-cache memory, managed heap generations, and idle
/// working-set pages back to Windows after hidden windows tear down their visual trees and
/// transient media caches (Windows counterpart of macOS <c>MemoryPressureReleaser</c> /
/// <c>malloc_zone_pressure_relief</c>).
/// </summary>
internal static class MemoryPressureReleaser
{
    private static readonly IdleMemoryReclaimCoordinator Coordinator = new(
        reclaimManagedAndOsMemory: ReclaimManagedAndOsMemory);

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetProcessWorkingSetSize(
        nint hProcess,
        nint dwMinimumWorkingSetSize,
        nint dwMaximumWorkingSetSize);

    /// <summary>
    /// Cooldown-gated reclamation intended for window-hide boundaries (never called mid-scroll).
    /// Search panel and secondary windows track independent cooldowns so hiding a secondary window
    /// never suppresses reclamation right after Search Window teardown.
    /// </summary>
    public static void TryReclaimOnHide(
        ICrossPasteHost? host = null,
        MemoryReclaimScope scope = MemoryReclaimScope.SearchPanel)
    {
        _ = Coordinator.TryReclaimOnHide(host, scope);
    }

    private static void ReclaimManagedAndOsMemory()
    {
        GC.Collect(GC.MaxGeneration, GCCollectionMode.Optimized, blocking: false);
        using var process = Process.GetCurrentProcess();
        _ = SetProcessWorkingSetSize(process.Handle, (nint)(-1), (nint)(-1));
    }
}
