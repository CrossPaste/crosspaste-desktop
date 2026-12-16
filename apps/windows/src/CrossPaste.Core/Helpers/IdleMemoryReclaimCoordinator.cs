namespace CrossPaste.Core;

public enum MemoryReclaimScope
{
    SearchPanel,
    SecondaryWindow,
}

/// <summary>
/// Coordinates cooldown-gated idle memory reclamation across window-hide boundaries:
/// first triggers <see cref="ICrossPasteHost.ReleaseIdleMemory"/> (SQLite page-cache shrink),
/// then runs the platform-specific managed/OS reclaim pass (GC + working-set trim on Windows).
/// </summary>
public sealed class IdleMemoryReclaimCoordinator
{
    public static readonly TimeSpan DefaultCooldown = TimeSpan.FromSeconds(3);

    private readonly long _minCooldownTicks;
    private readonly Func<long> _utcNowTicks;
    private readonly Action<Action> _scheduleBackground;
    private readonly Action _reclaimManagedAndOsMemory;
    private long _lastSearchReclaimUtcTicks = long.MinValue;
    private long _lastSecondaryReclaimUtcTicks = long.MinValue;

    public IdleMemoryReclaimCoordinator(
        Action reclaimManagedAndOsMemory,
        TimeSpan? cooldown = null,
        Func<long>? utcNowTicks = null,
        Action<Action>? scheduleBackground = null)
    {
        _reclaimManagedAndOsMemory = reclaimManagedAndOsMemory;
        _minCooldownTicks = Math.Max(0L, (cooldown ?? DefaultCooldown).Ticks);
        _utcNowTicks = utcNowTicks ?? (() => DateTime.UtcNow.Ticks);
        _scheduleBackground = scheduleBackground ?? (work => _ = Task.Run(work));
    }

    /// <summary>
    /// Cooldown-gated reclamation intended for window-hide boundaries (never called mid-scroll).
    /// Search panel and secondary windows track independent cooldowns so hiding a secondary window
    /// never suppresses reclamation right after Search Window teardown.
    /// </summary>
    public bool TryReclaimOnHide(
        ICrossPasteHost? host = null,
        MemoryReclaimScope scope = MemoryReclaimScope.SearchPanel)
    {
        ref var lastTicks = ref scope == MemoryReclaimScope.SearchPanel
            ? ref _lastSearchReclaimUtcTicks
            : ref _lastSecondaryReclaimUtcTicks;

        var nowTicks = _utcNowTicks();
        var prevTicks = Volatile.Read(ref lastTicks);
        if (prevTicks != long.MinValue && nowTicks >= prevTicks && nowTicks - prevTicks < _minCooldownTicks)
        {
            return false;
        }
        if (Interlocked.CompareExchange(ref lastTicks, nowTicks, prevTicks) != prevTicks)
        {
            return false;
        }

        _scheduleBackground(() =>
        {
            try
            {
                host?.ReleaseIdleMemory();
            }
            catch
            {
                // Best-effort native shrink; never prevent managed/OS reclaim or throw on background worker.
            }

            try
            {
                _reclaimManagedAndOsMemory();
            }
            catch
            {
                // Best-effort OS hint; ignore restricted environments.
            }
        });
        return true;
    }
}
