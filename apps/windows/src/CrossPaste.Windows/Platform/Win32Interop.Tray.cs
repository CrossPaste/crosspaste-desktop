namespace CrossPaste.Windows;

public readonly record struct TrayMenuEntry(uint CommandId, string? Label, bool IsSeparator = false, bool IsEnabled = true)
{
    public static TrayMenuEntry Separator => new(0, null, IsSeparator: true, IsEnabled: false);
}

internal static unsafe partial class Win32Interop
{
    private const uint NimAdd = 0x00000000;
    private const uint NimModify = 0x00000001;
    private const uint NimDelete = 0x00000002;
    private const uint NifMessage = 0x00000001;
    private const uint NifIcon = 0x00000002;
    private const uint NifTip = 0x00000004;
    private const uint NifInfo = 0x00000010;
    private const uint NiifInfo = 0x00000001;
    private const uint NiifError = 0x00000003;
    private const uint NiifNoSound = 0x00000010;

    private const uint MfString = 0x00000000;
    private const uint MfGrayed = 0x00000001;
    private const uint MfSeparator = 0x00000800;
    private const uint TpmReturnCmd = 0x0100;
    private const uint TpmRightButton = 0x0002;

    private const nint IdiApplication = 32512;
    private const uint ImageIcon = 1;
    private const uint LrLoadFromFile = 0x0010;
    private const int SmCxSmIcon = 49;
    private const int SmCySmIcon = 50;

    private static nint _ownedTrayIcon;

    public static string? ResolveTrayIconPath()
    {
        var candidate = Path.Combine(AppContext.BaseDirectory, "Assets", "Icons", "crosspaste.ico");
        return File.Exists(candidate) ? candidate : null;
    }

    public static bool AddTrayIcon(nint hWnd, uint id, string tooltip)
    {
        var data = CreateNotifyIconData(hWnd, id, tooltip, includeIcon: true);
        return ShellNotifyIcon(NimAdd, &data);
    }

    public static bool UpdateTrayIconTooltip(nint hWnd, uint id, string tooltip)
    {
        var data = CreateNotifyIconData(hWnd, id, tooltip, includeIcon: false);
        data.uFlags = NifTip;
        return ShellNotifyIcon(NimModify, &data);
    }

    /// <summary>
    /// Displays a non-activating Windows shell tray notification (balloon/toast via <c>NIF_INFO</c>)
    /// so feedback remains visible when all CrossPaste windows are hidden.
    /// </summary>
    public static bool ShowTrayBalloonNotification(
        nint hWnd,
        uint id,
        string title,
        string message,
        bool isError = false)
    {
        if (hWnd == 0)
        {
            return false;
        }

        var data = new NotifyIconDataW
        {
            cbSize = (uint)sizeof(NotifyIconDataW),
            hWnd = hWnd,
            uID = id,
            uFlags = NifInfo,
            dwInfoFlags = (isError ? NiifError : NiifInfo) | NiifNoSound,
        };

        var titleSpan = (title ?? string.Empty).AsSpan();
        var titleLen = Math.Min(titleSpan.Length, 63);
        for (var i = 0; i < titleLen; i++)
        {
            data.szInfoTitle[i] = titleSpan[i];
        }
        data.szInfoTitle[titleLen] = '\0';

        var msgSpan = (message ?? string.Empty).AsSpan();
        var msgLen = Math.Min(msgSpan.Length, 255);
        for (var i = 0; i < msgLen; i++)
        {
            data.szInfo[i] = msgSpan[i];
        }
        data.szInfo[msgLen] = '\0';

        return ShellNotifyIcon(NimModify, &data);
    }

    public static void RemoveTrayIcon(nint hWnd, uint id)
    {
        var data = new NotifyIconDataW
        {
            cbSize = (uint)sizeof(NotifyIconDataW),
            hWnd = hWnd,
            uID = id
        };
        ShellNotifyIcon(NimDelete, &data);
        DestroyOwnedTrayIcon();
    }

    public static uint ShowTrayContextMenu(nint hWnd, IReadOnlyList<TrayMenuEntry> entries)
    {
        var menu = CreatePopupMenu();
        if (menu == 0)
        {
            return 0;
        }

        try
        {
            foreach (var entry in entries)
            {
                if (entry.IsSeparator)
                {
                    AppendMenu(menu, MfSeparator, 0, null);
                }
                else
                {
                    var flags = entry.IsEnabled ? MfString : (MfString | MfGrayed);
                    AppendMenu(menu, flags, entry.CommandId, entry.Label ?? string.Empty);
                }
            }

            GetCursorPos(out var pt);
            SetForegroundWindow(hWnd);
            var cmd = TrackPopupMenu(menu, TpmReturnCmd | TpmRightButton, pt.X, pt.Y, 0, hWnd, 0);
            PostMessage(hWnd, WmNull, 0, 0);
            return cmd;
        }
        finally
        {
            DestroyMenu(menu);
        }
    }

    private static nint LoadTrayIcon()
    {
        DestroyOwnedTrayIcon();

        var iconPath = ResolveTrayIconPath();
        if (iconPath is not null)
        {
            var cx = GetSystemMetrics(SmCxSmIcon);
            var cy = GetSystemMetrics(SmCySmIcon);
            var loaded = LoadImage(0, iconPath, ImageIcon, cx > 0 ? cx : 16, cy > 0 ? cy : 16, LrLoadFromFile);
            if (loaded != 0)
            {
                _ownedTrayIcon = loaded;
                return loaded;
            }
        }

        return LoadIcon(0, IdiApplication);
    }

    private static void DestroyOwnedTrayIcon()
    {
        if (_ownedTrayIcon != 0)
        {
            DestroyIcon(_ownedTrayIcon);
            _ownedTrayIcon = 0;
        }
    }

    private static NotifyIconDataW CreateNotifyIconData(nint hWnd, uint id, string tooltip, bool includeIcon)
    {
        var data = new NotifyIconDataW
        {
            cbSize = (uint)sizeof(NotifyIconDataW),
            hWnd = hWnd,
            uID = id,
            uFlags = includeIcon ? (NifMessage | NifIcon | NifTip) : NifTip,
            uCallbackMessage = WmTrayIcon,
            hIcon = includeIcon ? LoadTrayIcon() : 0
        };

        var span = tooltip.AsSpan();
        var maxLen = Math.Min(span.Length, 127);
        for (var i = 0; i < maxLen; i++)
        {
            data.szTip[i] = span[i];
        }
        data.szTip[maxLen] = '\0';
        return data;
    }
}
