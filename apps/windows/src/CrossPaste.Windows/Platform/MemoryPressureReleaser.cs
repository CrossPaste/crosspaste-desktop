using System.Diagnostics;
using System.Runtime.InteropServices;

namespace CrossPaste.Windows;

/// <summary>
/// Gently reclaims managed heap generations and trims idle working-set pages back to Windows
/// after hidden windows tear down their visual trees and transient media caches (Windows
/// counterpart of macOS <c>MemoryPressureReleaser</c> / <c>malloc_zone_pressure_relief</c>).
/// </summary>
internal static class MemoryPressureReleaser
{
    private static readonly long MinCooldownTicks = TimeSpan.FromSeconds(3).Ticks;
    private static long _lastReclaimUtcTicks;

    [DllImport("kernel32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static extern bool SetProcessWorkingSetSize(
        nint hProcess,
        nint dwMinimumWorkingSetSize,
        nint dwMaximumWorkingSetSize);

    /// <summary>
    /// Cooldown-gated reclamation intended for window-hide boundaries (never called mid-scroll).
    /// </summary>
    public static void TryReclaimOnHide()
    {
        var nowTicks = DateTime.UtcNow.Ticks;
        var prevTicks = Volatile.Read(ref _lastReclaimUtcTicks);
        if (nowTicks - prevTicks < MinCooldownTicks)
        {
            return;
        }
        if (Interlocked.CompareExchange(ref _lastReclaimUtcTicks, nowTicks, prevTicks) != prevTicks)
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
