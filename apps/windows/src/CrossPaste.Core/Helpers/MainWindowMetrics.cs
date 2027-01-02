using CrossPaste.FFI;

namespace CrossPaste.Core;

public readonly record struct LogicalSize(double Width, double Height);

/// <summary>
/// Exact 1:1 geometry constants and screen clamping logic matching Kotlin <c>DesktopAppSize.kt</c>,
/// <c>CrossPasteMainWindowContent.kt</c>, and <c>MainWindow.kt</c>.
/// </summary>
public static class MainWindowMetrics
{
    public const double DefaultWidth = 600.0;
    public const double DefaultHeight = 700.0;
    public const double SidebarWidth = 160.0;
    public const double DividerWidth = 1.0;
    public const double ContentWidth = DefaultWidth - SidebarWidth - DividerWidth;
    public const double WindowDecorationHeight = 64.0;
    public const double CloseButtonWidth = 48.0;
    public const double ClampMargin = 32.0;
    public const double MinUsableHeightForClamp = 200.0;
    public const double NotificationMinWidth = 280.0;
    public const double NotificationMaxWidth = 400.0;

    /// <summary>
    /// Clamps window height to <c>min(700, usableHeight - 32)</c> when <c>usableHeight &gt;= 200</c>.
    /// Width stays fixed at <c>600</c> (the two-column layout does not reflow).
    /// </summary>
    public static LogicalSize ClampedLogicalSize(double usableHeight)
    {
        var size = CrosspasteFfiMethods.MainWindowClampedLogicalSize(usableHeight);
        return new LogicalSize(size.Width, size.Height);
    }

    /// <summary>
    /// Computes the centered physical pixel rect for the Main Window inside <paramref name="workArea"/>.
    /// </summary>
    public static PixelRect CenteredPixelRect(PixelRect workArea, double dpiScale)
    {
        var scale = dpiScale > 0 ? dpiScale : 1.0;
        var usableLogicalHeight = workArea.Height / scale;
        var logical = ClampedLogicalSize(usableLogicalHeight);

        var pixelWidth = Math.Max(1, (int)Math.Round(logical.Width * scale));
        var pixelHeight = Math.Max(1, (int)Math.Round(logical.Height * scale));

        var x = workArea.X + (workArea.Width - pixelWidth) / 2;
        var y = workArea.Y + (workArea.Height - pixelHeight) / 2;
        return new PixelRect(x, y, pixelWidth, pixelHeight);
    }

    /// <summary>
    /// Re-clamps Main Window height on re-show while preserving the user's dragged top-left origin
    /// and keeping the window inside <paramref name="workArea"/>.
    /// </summary>
    public static PixelRect ReclampedPixelRect(PixelRect previousRect, PixelRect workArea, double dpiScale)
    {
        var scale = dpiScale > 0 ? dpiScale : 1.0;
        var usableLogicalHeight = workArea.Height / scale;
        var logical = ClampedLogicalSize(usableLogicalHeight);

        var pixelWidth = Math.Max(1, (int)Math.Round(logical.Width * scale));
        var pixelHeight = Math.Max(1, (int)Math.Round(logical.Height * scale));

        var x = previousRect.X;
        var y = previousRect.Y;
        var workRight = workArea.X + workArea.Width;
        var workBottom = workArea.Y + workArea.Height;

        if (x + pixelWidth > workRight)
        {
            x = workRight - pixelWidth;
        }
        if (x < workArea.X)
        {
            x = workArea.X;
        }
        if (y + pixelHeight > workBottom)
        {
            y = workBottom - pixelHeight;
        }
        if (y < workArea.Y)
        {
            y = workArea.Y;
        }

        return new PixelRect(x, y, pixelWidth, pixelHeight);
    }
}

/// <summary>
/// Distinguishes local user opens from remote/system wakeups (such as <c>/sync/showPairingCode</c>
/// or incoming Pairing v3 acceptor sessions) so only local user gestures arm the Pairing v3
/// acceptance window.
/// </summary>
public enum MainWindowTrigger
{
    User,
    System,
}

/// <summary>
/// Routes rendered inside the <c>440 epx</c> Main Window content pane, mirroring Kotlin <c>DesktopRoute.kt</c>.
/// </summary>
public enum MainWindowRoute
{
    // Primary sidebar group
    Devices,
    PairingCode,
    Settings,
    Extension,

    // Secondary sidebar group
    ImportData,
    ExportData,
    ShortcutKeys,
    Share,
    About,
    ChangeLog,

    // Devices sub-pages
    LocalDeviceDetail,
    DeviceDetail,
    NearbyDeviceDetail,

    // Settings sub-pages
    AppearanceSettings,
    PasteboardSettings,
    SourceControl,
    NetworkSettings,
    StorageSettings,

    // Extension sub-pages
    McpSettings,
    OcrSettings,
    CliTool,
    Plugins,

    // Top bar utility routes
    NotificationCenter,
    Account,
}

public readonly record struct MainWindowRouteEntry(MainWindowRoute Route, string? Parameter = null);

public static class MainWindowRouteMetadata
{
    public static string TitleKey(MainWindowRoute route) => route switch
    {
        MainWindowRoute.Devices => "devices",
        MainWindowRoute.PairingCode => "pairing_code",
        MainWindowRoute.Settings => "settings",
        MainWindowRoute.Extension => "extension",
        MainWindowRoute.ImportData => "import",
        MainWindowRoute.ExportData => "export",
        MainWindowRoute.ShortcutKeys => "shortcut_keys",
        MainWindowRoute.Share => "share",
        MainWindowRoute.About => "about",
        MainWindowRoute.ChangeLog => "change_log",
        MainWindowRoute.LocalDeviceDetail => "current_device",
        MainWindowRoute.DeviceDetail => "device_detail",
        MainWindowRoute.NearbyDeviceDetail => "nearby_device_detail",
        MainWindowRoute.AppearanceSettings => "appearance_settings",
        MainWindowRoute.PasteboardSettings => "pasteboard_settings",
        MainWindowRoute.SourceControl => "source_control_settings",
        MainWindowRoute.NetworkSettings => "network_settings",
        MainWindowRoute.StorageSettings => "storage_settings",
        MainWindowRoute.McpSettings => "mcp_settings",
        MainWindowRoute.OcrSettings => "ocr_settings",
        MainWindowRoute.CliTool => "command_line",
        MainWindowRoute.Plugins => "plugins",
        MainWindowRoute.NotificationCenter => "notification_center",
        MainWindowRoute.Account => "account",
        _ => "settings",
    };

    /// <summary>
    /// Root sidebar destination highlighted for this route (mirrors Kotlin <c>getRootRouteName</c>).
    /// </summary>
    public static MainWindowRoute SidebarRoot(MainWindowRoute route) => route switch
    {
        MainWindowRoute.LocalDeviceDetail
            or MainWindowRoute.DeviceDetail
            or MainWindowRoute.NearbyDeviceDetail => MainWindowRoute.Devices,
        MainWindowRoute.AppearanceSettings
            or MainWindowRoute.PasteboardSettings
            or MainWindowRoute.SourceControl
            or MainWindowRoute.NetworkSettings
            or MainWindowRoute.StorageSettings => MainWindowRoute.Settings,
        MainWindowRoute.McpSettings
            or MainWindowRoute.OcrSettings
            or MainWindowRoute.CliTool
            or MainWindowRoute.Plugins => MainWindowRoute.Extension,
        _ => route,
    };
}

/// <summary>
/// Navigation stack state for the Main Window content pane.
/// </summary>
public sealed class MainWindowRouter
{
    private readonly List<MainWindowRouteEntry> _stack = new();

    public MainWindowRouter(MainWindowRoute initialRoute = MainWindowRoute.Settings, string? initialParameter = null)
    {
        _stack.Add(new MainWindowRouteEntry(initialRoute, initialParameter));
    }

    public event Action? RouteChanged;

    public IReadOnlyList<MainWindowRouteEntry> Entries => _stack;
    public IReadOnlyList<MainWindowRoute> Stack => _stack.Select(static e => e.Route).ToArray();
    public MainWindowRouteEntry CurrentEntry => _stack.Count > 0 ? _stack[^1] : new MainWindowRouteEntry(MainWindowRoute.Settings);
    public MainWindowRoute CurrentRoute => CurrentEntry.Route;
    public string? CurrentParameter => CurrentEntry.Parameter;
    public bool CanNavigateBack => _stack.Count > 1;
    public MainWindowRoute SidebarRoot
    {
        get
        {
            if ((CurrentRoute == MainWindowRoute.NotificationCenter
                 || CurrentRoute == MainWindowRoute.Account)
                && _stack.Count >= 2)
            {
                return MainWindowRouteMetadata.SidebarRoot(_stack[^2].Route);
            }

            return MainWindowRouteMetadata.SidebarRoot(CurrentRoute);
        }
    }

    public void Navigate(MainWindowRoute route, string? parameter = null)
    {
        var next = new MainWindowRouteEntry(route, parameter);
        if (CurrentEntry == next)
        {
            return;
        }

        _stack.Add(next);
        RouteChanged?.Invoke();
    }

    public void NavigateAndClearStack(MainWindowRoute route, string? parameter = null)
    {
        var next = new MainWindowRouteEntry(route, parameter);
        if (_stack.Count == 1 && _stack[0] == next)
        {
            return;
        }

        _stack.Clear();
        _stack.Add(next);
        RouteChanged?.Invoke();
    }

    public void NavigateBack()
    {
        if (_stack.Count <= 1)
        {
            return;
        }

        _stack.RemoveAt(_stack.Count - 1);
        RouteChanged?.Invoke();
    }
}
