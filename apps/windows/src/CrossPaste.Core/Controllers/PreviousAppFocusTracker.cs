namespace CrossPaste.Core;

/// <summary>
/// Snapshot of a Win32 window's properties used to decide whether it is an eligible external
/// paste target, matching Kotlin <c>WindowsPreviousAppFilter</c>.
/// </summary>
public readonly record struct ForegroundWindowInfo(
    nint Hwnd,
    bool IsWindow,
    bool IsVisible,
    bool IsIconic,
    bool IsOwnedByCurrentProcess,
    string? ClassName,
    string? RootClassName = null);

/// <summary>
/// Tracks the most recent eligible external foreground window across OS focus changes so opening
/// the Search Window from the Windows taskbar or system tray restores focus and pastes back into
/// the real target application instead of <c>explorer.exe</c> (matching Kotlin
/// <c>WindowFocusRecorder</c> + <c>WindowsPreviousAppFilter</c>).
/// </summary>
public sealed class PreviousAppFocusTracker
{
    private nint _lastTargetHwnd;

    public nint LastTargetHwnd => Volatile.Read(ref _lastTargetHwnd);

    /// <summary>
    /// Returns <c>true</c> if <paramref name="className"/> belongs to the Windows taskbar or
    /// system tray overflow chrome (<c>Shell_TrayWnd</c>, <c>Shell_SecondaryTrayWnd</c>,
    /// <c>NotifyIconOverflowWindow</c>, <c>TopLevelWindowForOverflowXamlIsland</c>).
    /// File Explorer windows (<c>CabinetWClass</c>) and desktop windows (<c>Progman</c>/<c>WorkerW</c>)
    /// are intentionally NOT ignored because they are valid paste targets.
    /// </summary>
    public static bool IsIgnoredTaskbarOrTrayClassName(string? className)
    {
        if (string.IsNullOrWhiteSpace(className))
        {
            return false;
        }

        var trimmed = className.Trim();
        return string.Equals(trimmed, "Shell_TrayWnd", StringComparison.Ordinal)
            || string.Equals(trimmed, "Shell_SecondaryTrayWnd", StringComparison.Ordinal)
            || string.Equals(trimmed, "NotifyIconOverflowWindow", StringComparison.Ordinal)
            || string.Equals(trimmed, "TopLevelWindowForOverflowXamlIsland", StringComparison.Ordinal);
    }

    /// <summary>
    /// Decides whether a foreground window counts as a valid external paste target.
    /// </summary>
    public static bool IsEligiblePasteTarget(ForegroundWindowInfo info)
    {
        if (info.Hwnd == 0
            || !info.IsWindow
            || !info.IsVisible
            || info.IsIconic
            || info.IsOwnedByCurrentProcess)
        {
            return false;
        }

        if (IsIgnoredTaskbarOrTrayClassName(info.ClassName)
            || IsIgnoredTaskbarOrTrayClassName(info.RootClassName))
        {
            return false;
        }

        return true;
    }

    /// <summary>
    /// Evaluates whether the live foreground window satisfies focus restoration for
    /// <paramref name="targetHwnd"/>. Requires an exact handle match, or a verifiable same-process
    /// owner relationship (shared non-zero <c>GA_ROOTOWNER</c> for owned dialogs / owner frames)
    /// while rejecting independent sibling windows of the same process (e.g. a second File
    /// Explorer window) and taskbar/tray chrome.
    /// </summary>
    public static bool IsTargetForeground(
        nint targetHwnd,
        nint targetRootOwnerHwnd,
        uint targetProcessId,
        nint foregroundHwnd,
        nint foregroundRootOwnerHwnd,
        uint foregroundProcessId,
        uint currentProcessId,
        string? foregroundClassName,
        string? foregroundRootClassName = null)
    {
        if (targetHwnd == 0 || foregroundHwnd == 0)
        {
            return false;
        }

        if (foregroundHwnd == targetHwnd)
        {
            return true;
        }

        if (IsIgnoredTaskbarOrTrayClassName(foregroundClassName)
            || IsIgnoredTaskbarOrTrayClassName(foregroundRootClassName))
        {
            return false;
        }

        return targetRootOwnerHwnd != 0
            && foregroundRootOwnerHwnd == targetRootOwnerHwnd
            && targetProcessId != 0
            && foregroundProcessId == targetProcessId
            && foregroundProcessId != currentProcessId;
    }

    /// <summary>
    /// Records a foreground window change if it is an eligible paste target; ignored windows
    /// (taskbar, system tray overflow, CrossPaste's own windows, invisible/minimized windows)
    /// leave <see cref="LastTargetHwnd"/> untouched.
    /// </summary>
    public bool RecordForeground(ForegroundWindowInfo info)
    {
        if (!IsEligiblePasteTarget(info))
        {
            return false;
        }

        Volatile.Write(ref _lastTargetHwnd, info.Hwnd);
        return true;
    }

    /// <summary>
    /// Resolves the paste target HWND when opening the Search Window: prefers
    /// <paramref name="currentForeground"/> when eligible, otherwise falls back to the previously
    /// recorded <see cref="LastTargetHwnd"/> as long as it is still a live eligible window.
    /// </summary>
    public nint ResolveTargetForPanelOpen(
        ForegroundWindowInfo currentForeground,
        Func<nint, ForegroundWindowInfo> inspectWindow)
    {
        if (RecordForeground(currentForeground))
        {
            return currentForeground.Hwnd;
        }

        var recorded = Volatile.Read(ref _lastTargetHwnd);
        if (recorded == 0)
        {
            return 0;
        }

        var recordedInfo = inspectWindow(recorded);
        if (IsEligiblePasteTarget(recordedInfo))
        {
            return recorded;
        }

        Volatile.Write(ref _lastTargetHwnd, 0);
        return 0;
    }

    public void Reset()
    {
        Volatile.Write(ref _lastTargetHwnd, 0);
    }
}
