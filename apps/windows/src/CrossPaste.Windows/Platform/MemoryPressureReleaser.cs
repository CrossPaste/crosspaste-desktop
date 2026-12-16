using System.Diagnostics;
using System.Runtime.InteropServices;

namespace CrossPaste.Windows;

internal enum MemoryReclaimScope
{
    SearchPanel,
    SecondaryWindow,
}

/// <summary>
/// Gently reclaims managed heap generations and trims idle working-set pages back to Windows
/// after hidden windows tear down their visual trees and transient media caches (Windows
/// counterpart of macOS <c>MemoryPressureReleaser</c> / <c>malloc_zone_pressure_relief</c>).
/// </summary>
internal static class MemoryPressureReleaser
{
    private static readonly long MinCooldownTicks = TimeSpan.FromSeconds(3).Ticks;
    private static long _lastSearchReclaimUtcTicks;
    private static long _lastSecondaryReclaimUtcTicks;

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
    public static void TryReclaimOnHide(MemoryReclaimScope scope = MemoryReclaimScope.SearchPanel)
    {
        ref var lastTicks = ref scope == MemoryReclaimScope.SearchPanel
            ? ref _lastSearchReclaimUtcTicks
            : ref _lastSecondaryReclaimUtcTicks;

        var nowTicks = DateTime.UtcNow.Ticks;
        var prevTicks = Volatile.Read(ref lastTicks);
        if (nowTicks - prevTicks < MinCooldownTicks)
        {
            return;
        }
        if (Interlocked.CompareExchange(ref lastTicks, nowTicks, prevTicks) != prevTicks)
        {
            return;
        }

        _ = Task.Run(() =>
        {
            try
            {
                GC.Collect(GC.MaxGeneration, GCCollectionMode.Optimized, blocking: false);
                using var process = Process.GetCurrentProcess();
                _ = SetProcessWorkingSetSize(process.Handle, (nint)(-1), (nint)(-1));
            }
            catch
            {
                // Best-effort OS hint; ignore restricted environments.
            }
        });
    }
}
