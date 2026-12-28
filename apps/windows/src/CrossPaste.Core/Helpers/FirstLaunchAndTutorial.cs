using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Pure first-launch decision logic mirroring Kotlin <c>CrossPasteWindows.kt</c>
/// (<c>handleFirstLaunch</c>) and <c>MainMenuView.kt</c> / <c>SideSearchInputView.kt</c>
/// (<c>firstLaunchCompleted &amp;&amp; config.showTutorial</c>).
/// </summary>
public static class FirstLaunchHandler
{
    public static void HandleFirstLaunch(
        bool firstLaunch,
        bool firstLaunchCompleted,
        Action showMainWindow,
        Action markFirstLaunchCompleted)
    {
        if (firstLaunch && !firstLaunchCompleted)
        {
            showMainWindow();
            markFirstLaunchCompleted();
        }
    }

    public static bool ShouldShowTutorialButton(bool firstLaunchCompleted, bool showTutorialConfig) =>
        firstLaunchCompleted && showTutorialConfig;
}

/// <summary>
/// Pure one-time lifecycle state machine for the Windows first-launch animated tray guide bubble.
/// Ensures the bubble is scheduled only on a non-minimized first launch and never re-shown after
/// dismissal (including when cancelled before the initial presentation delay elapses).
/// </summary>
public sealed class FirstLaunchTrayGuideState
{
    public bool IsScheduled { get; private set; }
    public bool IsVisible { get; private set; }
    public bool IsDismissed { get; private set; }

    public bool TryScheduleForFirstLaunch(bool isFirstLaunch, bool startMinimized)
    {
        if (!isFirstLaunch || startMinimized || IsDismissed || IsScheduled || IsVisible)
        {
            return false;
        }

        IsScheduled = true;
        return true;
    }

    public bool TryBeginDisplay()
    {
        if (!IsScheduled || IsDismissed || IsVisible)
        {
            return false;
        }

        IsScheduled = false;
        IsVisible = true;
        return true;
    }

    public bool Dismiss()
    {
        var hadActiveOrPending = IsScheduled || IsVisible;
        IsScheduled = false;
        IsVisible = false;
        IsDismissed = true;
        return hadActiveOrPending;
    }
}

/// <summary>
/// Builds locale-aware CrossPaste website URLs matching Kotlin <c>CrossPasteWebService.kt</c>
/// and macOS <c>CrossPasteWebURLBuilder</c>.
/// </summary>
public static class CrossPasteWebUrlBuilder
{
    public const string HomeUrl = "https://crosspaste.com";
    public const string ReleasesUrl = "https://github.com/CrossPaste/crosspaste-desktop/releases";
    public const string TutorialPath = "tutorial/pasteboard";
    public const string FaqPath = "FAQ";
    public const string DownloadPath = "download";

    /// <summary>
    /// Mirrors <c>CrossPasteWebService.resolveLocalePath</c>:
    /// Simplified Chinese (<c>zh</c>) maps to <c>/</c>, Japanese (<c>ja</c>) to <c>/ja/</c>,
    /// Spanish (<c>es</c>) to <c>/es/</c>, and all other locales fall back to <c>/en/</c>.
    /// </summary>
    public static string WebUrl(string? localeCode, string path = "") =>
        CrosspasteFfiMethods.CrosspasteWebUrl(localeCode ?? string.Empty, path ?? string.Empty);

    public static string TutorialUrl(string? localeCode) =>
        CrosspasteFfiMethods.CrosspasteTutorialUrl(localeCode ?? string.Empty);

    public static string FaqUrl(string? localeCode) =>
        CrosspasteFfiMethods.CrosspasteFaqUrl(localeCode ?? string.Empty);

    public static string DownloadUrl(string? localeCode) =>
        CrosspasteFfiMethods.CrosspasteDownloadUrl(localeCode ?? string.Empty);

    public static string? CloudSubscriptionUrl(string? localeCode) =>
        CrosspasteFfiMethods.CrosspasteCloudSubscriptionUrl(localeCode ?? string.Empty);
}
