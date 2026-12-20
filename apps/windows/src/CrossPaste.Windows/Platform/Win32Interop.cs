using System.Collections.Concurrent;
using System.Diagnostics;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using CrossPaste.Core;
using CrossPaste.FFI;

namespace CrossPaste.Windows;

public readonly record struct TrayMenuEntry(uint CommandId, string? Label, bool IsSeparator = false, bool IsEnabled = true)
{
    public static TrayMenuEntry Separator => new(0, null, IsSeparator: true, IsEnabled: false);
}

/// <summary>
/// Source-generated, NativeAOT-compatible Win32 interop for global hotkey registration,
/// active monitor bounds/DPI, Win11 blur backdrop &amp; rounded corners, floating panel focus tracking/restoration,
/// Ctrl+V paste injection, native file/font/window queries, and the system tray icon.
/// </summary>
internal static unsafe partial class Win32Interop
{
    public const int GwlStyle = -16;
    public const int GwlExStyle = -20;
    public const nint WsCaption = 0x00C00000;
    public const nint WsThickFrame = 0x00040000;
    public const nint WsBorder = 0x00800000;
    public const nint WsDlgFrame = 0x00400000;
    public const nint WsSysMenu = 0x00080000;
    public const nint WsExDlgModalFrame = 0x00000001;
    public const nint WsExToolWindow = 0x00000080;
    public const nint WsExWindowEdge = 0x00000100;
    public const nint WsExClientEdge = 0x00000200;
    public const nint WsExStaticEdge = 0x00020000;

    public const uint ModAlt = 0x0001;
    public const uint ModControl = 0x0002;
    public const uint ModShift = 0x0004;
    public const uint ModWin = 0x0008;
    public const uint ModNoRepeat = 0x4000;
    public const uint VkV = 0x56;
    public const ushort VkShift = 0x10;
    public const ushort VkControl = 0x11;
    public const ushort VkMenu = 0x12;
    public const ushort VkLWin = 0x5B;
    public const ushort VkRWin = 0x5C;

    public const uint WmNull = 0x0000;
    public const uint WmSettingChange = 0x001A;
    public const nuint SpiSetWorkArea = 0x002F;
    public const uint WmKeyDown = 0x0100;
    public const uint WmKeyUp = 0x0101;
    public const uint WmSysKeyDown = 0x0104;
    public const uint WmSysKeyUp = 0x0105;
    public const uint WmHotkey = 0x0312;
    public const uint WmPowerBroadcast = 0x0218;
    public const uint WmUser = 0x0400;
    public const uint WmTrayIcon = WmUser + 0x101;
    public const uint WmLButtonUp = 0x0202;
    public const uint WmRButtonUp = 0x0205;
    public const uint WmContextMenu = 0x007B;

    public const int SwHide = 0;
    public const int SwShowNoActivate = 4;
    public const int SwShow = 5;

    private const uint WmNcLButtonDown = 0x00A1;
    private const int HtCaption = 2;

    private const uint MonitorDefaultToPrimary = 1;
    private const uint MonitorDefaultToNearest = 2;
    private const int MdtEffectiveDpi = 0;
    private const uint ProcessQueryLimitedInformation = 0x1000;

    private const int DwmwaUseImmersiveDarkMode = 20;
    private const int DwmwaWindowCornerPreference = 33;
    private const int DwmwcpRound = 2;
    private const int DwmwaBorderColor = 34;
    private const uint DwmwaColorNone = 0xFFFF_FFFEu;
    private const int DwmwaSystemBackdropType = 38;
    private const int DwmsbtTransientWindow = 3;

    private const uint CfUnicodeText = 13;
    private const uint GmemMoveable = 0x0002;
    private const uint OfnFileMustExist = 0x00001000;
    private const uint OfnPathMustExist = 0x00000800;
    private const uint OfnNoChangeDir = 0x00000008;
    private const uint SndAsync = 0x0001;
    private const uint SndNoDefault = 0x0002;
    private const uint SndAlias = 0x00010000;
    private const byte DefaultCharset = 1;

    private const uint InputKeyboard = 1;
    private const uint KeyeventfExtendedKey = 0x0001;
    private const uint KeyeventfKeyup = 0x0002;
    private const int WhKeyboardLl = 13;
    private const uint LlkhfInjected = 0x10;
    private const uint EventSystemForeground = 0x0003;
    private const uint WineventOutOfContext = 0x0000;
    private const uint WineventSkipOwnProcess = 0x0002;
    private const uint GaRoot = 2;
    private const uint GaRootOwner = 3;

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
    private const uint MbOk = 0x00000000;
    private const uint MbIconError = 0x00000010;
    private const uint MbIconInformation = 0x00000040;
    private const uint MbSetForeground = 0x00010000;

    private const nint IdiApplication = 32512;
    private const uint ImageIcon = 1;
    private const uint LrLoadFromFile = 0x0010;
    private const int SmCxSmIcon = 49;
    private const int SmCySmIcon = 50;

    private static readonly ConcurrentDictionary<nint, Func<uint, nuint, nint, bool>> SubclassHandlers = new();
    private const nuint SubclassId = 0x4350_0001;
    private static nint _ownedTrayIcon;

    private static readonly object ShortcutHookLock = new();
    private static nint _shortcutCaptureHook;
    private static nint _shortcutCaptureOwnerHwnd;
    private static Action<uint, bool, bool, bool, bool>? _shortcutCaptureCallback;
    private static uint _captureModifierMask;
    private static readonly HashSet<uint> SwallowedCaptureVks = new();

    private static readonly object ForegroundHookLock = new();
    private static nint _foregroundEventHook;
    private static Action<nint>? _foregroundChangedCallback;

    private const uint CaptureMaskLCtrl = 1u << 0;
    private const uint CaptureMaskRCtrl = 1u << 1;
    private const uint CaptureMaskLAlt = 1u << 2;
    private const uint CaptureMaskRAlt = 1u << 3;
    private const uint CaptureMaskLShift = 1u << 4;
    private const uint CaptureMaskRShift = 1u << 5;
    private const uint CaptureMaskLWin = 1u << 6;
    private const uint CaptureMaskRWin = 1u << 7;

    public static bool SupportsWindows11Blur =>
        OperatingSystem.IsWindowsVersionAtLeast(10, 0, 22621);

    [LibraryImport("user32.dll")]
    public static partial uint GetDpiForWindow(nint hWnd);

    [LibraryImport("user32.dll", EntryPoint = "RegisterWindowMessageW", StringMarshalling = StringMarshalling.Utf16)]
    public static partial uint RegisterWindowMessage(string lpString);

    [LibraryImport("user32.dll", EntryPoint = "MessageBoxW", StringMarshalling = StringMarshalling.Utf16)]
    private static partial int MessageBox(nint hWnd, string lpText, string lpCaption, uint uType);

    public static void ShowInfoMessageBox(nint ownerHwnd, string title, string message)
    {
        _ = MessageBox(ownerHwnd, message, title, MbOk | MbIconInformation | MbSetForeground);
    }

    public static void ShowErrorMessageBox(nint ownerHwnd, string title, string message)
    {
        _ = MessageBox(ownerHwnd, message, title, MbOk | MbIconError | MbSetForeground);
    }

    [LibraryImport("user32.dll")]
    public static partial nint GetForegroundWindow();

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static partial bool SetForegroundWindow(nint hWnd);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static partial bool IsWindow(nint hWnd);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static partial bool ShowWindow(nint hWnd, int nCmdShow);

    [LibraryImport("user32.dll", EntryPoint = "GetWindowLongPtrW")]
    public static partial nint GetWindowLongPtr(nint hWnd, int nIndex);

    [LibraryImport("user32.dll", EntryPoint = "SetWindowLongPtrW")]
    public static partial nint SetWindowLongPtr(nint hWnd, int nIndex, nint dwNewLong);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static partial bool RegisterHotKey(nint hWnd, int id, uint fsModifiers, uint vk);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static partial bool UnregisterHotKey(nint hWnd, int id);

    [LibraryImport("user32.dll")]
    private static partial uint SendInput(uint cInputs, Input* pInputs, int cbSize);

    [LibraryImport("user32.dll")]
    public static partial short GetAsyncKeyState(int vKey);

    [LibraryImport("user32.dll", EntryPoint = "SetWindowsHookExW")]
    private static partial nint SetWindowsHookEx(
        int idHook,
        delegate* unmanaged[Stdcall]<int, nuint, nint, nint> lpfn,
        nint hMod,
        uint dwThreadId);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool UnhookWindowsHookEx(nint hhk);

    [LibraryImport("user32.dll")]
    private static partial nint CallNextHookEx(nint hhk, int nCode, nuint wParam, nint lParam);

    [LibraryImport("user32.dll")]
    private static partial nint SetWinEventHook(
        uint eventMin,
        uint eventMax,
        nint hmodWinEventProc,
        delegate* unmanaged[Stdcall]<nint, uint, nint, int, int, uint, uint, void> pfnWinEventProc,
        uint idProcess,
        uint idThread,
        uint dwFlags);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool UnhookWinEvent(nint hWinEventHook);

    [LibraryImport("user32.dll")]
    private static partial nint GetAncestor(nint hWnd, uint gaFlags);

    [LibraryImport("comctl32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool SetWindowSubclass(
        nint hWnd,
        delegate* unmanaged[Stdcall]<nint, uint, nuint, nint, nuint, nuint, nint> pfnSubclass,
        nuint uIdSubclass,
        nuint dwRefData);

    [LibraryImport("comctl32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool RemoveWindowSubclass(
        nint hWnd,
        delegate* unmanaged[Stdcall]<nint, uint, nuint, nint, nuint, nuint, nint> pfnSubclass,
        nuint uIdSubclass);

    [LibraryImport("comctl32.dll")]
    private static partial nint DefSubclassProc(nint hWnd, uint uMsg, nuint wParam, nint lParam);

    [LibraryImport("shell32.dll", EntryPoint = "Shell_NotifyIconW")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool ShellNotifyIcon(uint dwMessage, NotifyIconDataW* lpData);

    [LibraryImport("user32.dll", EntryPoint = "LoadIconW")]
    private static partial nint LoadIcon(nint hInstance, nint lpIconName);

    [LibraryImport("user32.dll", EntryPoint = "LoadImageW", StringMarshalling = StringMarshalling.Utf16)]
    private static partial nint LoadImage(nint hInst, string name, uint type, int cx, int cy, uint fuLoad);

    [LibraryImport("user32.dll")]
    private static partial int GetSystemMetrics(int nIndex);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool DestroyIcon(nint hIcon);

    [LibraryImport("user32.dll", EntryPoint = "PostMessageW")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool PostMessage(nint hWnd, uint msg, nuint wParam, nint lParam);

    [LibraryImport("user32.dll")]
    private static partial nint CreatePopupMenu();

    [LibraryImport("user32.dll", EntryPoint = "AppendMenuW", StringMarshalling = StringMarshalling.Utf16)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool AppendMenu(nint hMenu, uint uFlags, nuint uIDNewItem, string? lpNewItem);

    [LibraryImport("user32.dll")]
    private static partial uint TrackPopupMenu(
        nint hMenu,
        uint uFlags,
        int x,
        int y,
        int nReserved,
        nint hWnd,
        nint prcRect);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool DestroyMenu(nint hMenu);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool GetCursorPos(out Point lpPoint);

    [LibraryImport("user32.dll")]
    private static partial nint MonitorFromPoint(Point pt, uint dwFlags);

    [LibraryImport("user32.dll", EntryPoint = "GetMonitorInfoW")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool GetMonitorInfo(nint hMonitor, ref MonitorInfo lpmi);

    [LibraryImport("shcore.dll")]
    private static partial int GetDpiForMonitor(nint hMonitor, int dpiType, out uint dpiX, out uint dpiY);

    [LibraryImport("dwmapi.dll")]
    private static partial int DwmSetWindowAttribute(nint hWnd, int dwAttribute, void* pvAttribute, int cbAttribute);

    [LibraryImport("user32.dll")]
    private static partial uint GetWindowThreadProcessId(nint hWnd, out uint lpdwProcessId);

    [LibraryImport("kernel32.dll")]
    private static partial nint OpenProcess(uint dwDesiredAccess, [MarshalAs(UnmanagedType.Bool)] bool bInheritHandle, uint dwProcessId);

    [LibraryImport("kernel32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool CloseHandle(nint hObject);

    [LibraryImport("kernel32.dll", EntryPoint = "QueryFullProcessImageNameW")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool QueryFullProcessImageName(nint hProcess, uint dwFlags, char* lpExeName, ref uint lpdwSize);

    [LibraryImport("user32.dll", EntryPoint = "GetWindowTextW")]
    private static partial int GetWindowText(nint hWnd, char* lpString, int nMaxCount);

    [LibraryImport("shell32.dll", StringMarshalling = StringMarshalling.Utf16)]
    private static partial int SHParseDisplayName(string pszName, nint pbc, out nint ppidl, uint sfgaoIn, out uint psfgaoOut);

    [LibraryImport("shell32.dll")]
    private static partial int SHOpenFolderAndSelectItems(nint pidlFolder, uint cidl, nint apidl, uint dwFlags);

    [LibraryImport("ole32.dll")]
    private static partial void CoTaskMemFree(nint pv);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool ReleaseCapture();

    [LibraryImport("user32.dll", EntryPoint = "SendMessageW")]
    private static partial nint SendMessage(nint hWnd, uint msg, nuint wParam, nint lParam);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool GetWindowRect(nint hWnd, out Rect lpRect);

    [LibraryImport("user32.dll")]
    private static partial nint MonitorFromWindow(nint hwnd, uint dwFlags);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool IsWindowVisible(nint hWnd);

    [LibraryImport("user32.dll", EntryPoint = "GetWindowTextLengthW")]
    private static partial int GetWindowTextLength(nint hWnd);

    [LibraryImport("user32.dll", EntryPoint = "GetClassNameW")]
    private static partial int GetClassName(nint hWnd, char* lpClassName, int nMaxCount);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool EnumWindows(
        delegate* unmanaged[Stdcall]<nint, nint, int> lpEnumFunc,
        nint lParam);

    [LibraryImport("user32.dll")]
    private static partial nint GetDC(nint hWnd);

    [LibraryImport("user32.dll")]
    private static partial int ReleaseDC(nint hWnd, nint hDC);

    [LibraryImport("gdi32.dll", EntryPoint = "EnumFontFamiliesExW")]
    private static partial int EnumFontFamiliesEx(
        nint hdc,
        LogFontW* lpLogfont,
        delegate* unmanaged[Stdcall]<LogFontW*, nint, uint, nint, int> lpProc,
        nint lParam,
        uint dwFlags);

    [LibraryImport("comdlg32.dll", EntryPoint = "GetOpenFileNameW")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool GetOpenFileName(OpenFileNameW* lpofn);

    [LibraryImport("ole32.dll")]
    private static partial int CoInitializeEx(nint pvReserved, uint dwCoInit);

    [LibraryImport("ole32.dll")]
    private static partial void CoUninitialize();

    [LibraryImport("ole32.dll")]
    private static partial int CoCreateInstance(
        ref Guid rclsid,
        nint pUnkOuter,
        uint dwClsContext,
        ref Guid riid,
        out nint ppv);

    [LibraryImport("shell32.dll", StringMarshalling = StringMarshalling.Utf16)]
    private static partial int SHCreateItemFromParsingName(
        string pszPath,
        nint pbc,
        ref Guid riid,
        out nint ppv);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool OpenClipboard(nint hWndNewOwner);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool EmptyClipboard();

    [LibraryImport("user32.dll")]
    private static partial nint SetClipboardData(uint uFormat, nint hMem);

    [LibraryImport("user32.dll", EntryPoint = "RegisterClipboardFormatW", StringMarshalling = StringMarshalling.Utf16)]
    private static partial uint RegisterClipboardFormat(string lpszFormat);

    [LibraryImport("user32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool CloseClipboard();

    [LibraryImport("kernel32.dll")]
    private static partial nint GlobalAlloc(uint uFlags, nuint dwBytes);

    [LibraryImport("kernel32.dll")]
    private static partial nint GlobalLock(nint hMem);

    [LibraryImport("kernel32.dll")]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool GlobalUnlock(nint hMem);

    [LibraryImport("kernel32.dll")]
    private static partial nint GlobalFree(nint hMem);

    [LibraryImport("winmm.dll", EntryPoint = "PlaySoundW", StringMarshalling = StringMarshalling.Utf16)]
    [return: MarshalAs(UnmanagedType.Bool)]
    private static partial bool PlaySound(string pszSound, nint hmod, uint fdwSound);

    public static (PixelRect MonitorBounds, double DpiScale) GetActiveDisplayMetrics(nint fallbackHwnd)
    {
        var (monitorBounds, _, dpiScale) = GetActiveMonitorMetrics(fallbackHwnd);
        return (monitorBounds, dpiScale);
    }

    public static (PixelRect MonitorBounds, PixelRect WorkArea, double DpiScale) GetActiveMonitorMetrics(nint fallbackHwnd)
    {
        if (!GetCursorPos(out var pt))
        {
            pt = default;
        }

        var monitor = MonitorFromPoint(pt, MonitorDefaultToNearest);
        return ResolveMonitorMetrics(monitor, fallbackHwnd);
    }

    public static (PixelRect MonitorBounds, PixelRect WorkArea, double DpiScale) GetMonitorMetricsForWindow(nint hWnd)
    {
        var monitor = hWnd != 0
            ? MonitorFromWindow(hWnd, MonitorDefaultToNearest)
            : MonitorFromPoint(default, MonitorDefaultToPrimary);
        return ResolveMonitorMetrics(monitor, hWnd);
    }

    private static (PixelRect MonitorBounds, PixelRect WorkArea, double DpiScale) ResolveMonitorMetrics(
        nint monitor,
        nint fallbackHwnd)
    {
        if (monitor != 0)
        {
            var info = new MonitorInfo { cbSize = (uint)sizeof(MonitorInfo) };
            if (GetMonitorInfo(monitor, ref info))
            {
                var bounds = new PixelRect(
                    X: info.rcMonitor.Left,
                    Y: info.rcMonitor.Top,
                    Width: info.rcMonitor.Right - info.rcMonitor.Left,
                    Height: info.rcMonitor.Bottom - info.rcMonitor.Top);

                var work = new PixelRect(
                    X: info.rcWork.Left,
                    Y: info.rcWork.Top,
                    Width: info.rcWork.Right - info.rcWork.Left,
                    Height: info.rcWork.Bottom - info.rcWork.Top);

                double scale = 1.0;
                if (GetDpiForMonitor(monitor, MdtEffectiveDpi, out var dpiX, out _) == 0 && dpiX > 0)
                {
                    scale = dpiX / 96.0;
                }
                else if (fallbackHwnd != 0)
                {
                    var winDpi = GetDpiForWindow(fallbackHwnd);
                    if (winDpi > 0)
                    {
                        scale = winDpi / 96.0;
                    }
                }

                return (bounds, work, scale);
            }
        }

        var fallbackDpi = fallbackHwnd != 0 ? GetDpiForWindow(fallbackHwnd) : 96u;
        var fallbackScale = fallbackDpi > 0 ? fallbackDpi / 96.0 : 1.0;
        var fallbackMonitor = new PixelRect(0, 0, 1920, 1080);
        return (fallbackMonitor, new PixelRect(0, 0, 1920, 1040), fallbackScale);
    }

    /// <summary>
    /// Re-asserts <c>HWND_TOPMOST</c> z-order without activating or moving the window so a
    /// bottom-docked Search Window stays above the Windows taskbar when covering it is enabled.
    /// </summary>
    public static void PromoteTopMost(nint hWnd)
    {
        if (hWnd == 0)
        {
            return;
        }

        _ = SetWindowPos(
            hWnd,
            HwndTopMost,
            0,
            0,
            0,
            0,
            SwpNoMove | SwpNoSize | SwpNoActivate);
    }

    public static string? GetWindowClassName(nint hWnd)
    {
        if (hWnd == 0)
        {
            return null;
        }

        var classBuf = stackalloc char[128];
        var classLen = GetClassName(hWnd, classBuf, 128);
        return classLen > 0 ? new string(classBuf, 0, classLen).Trim() : null;
    }

    public static bool IsTaskbarOrTrayWindow(nint hWnd)
    {
        if (hWnd == 0)
        {
            return false;
        }

        if (PreviousAppFocusTracker.IsIgnoredTaskbarOrTrayClassName(GetWindowClassName(hWnd)))
        {
            return true;
        }

        var root = GetAncestor(hWnd, GaRoot);
        return root != 0
            && root != hWnd
            && PreviousAppFocusTracker.IsIgnoredTaskbarOrTrayClassName(GetWindowClassName(root));
    }

    public static ForegroundWindowInfo InspectForegroundWindow(nint hWnd)
    {
        if (hWnd == 0 || !IsWindow(hWnd))
        {
            return new ForegroundWindowInfo(
                Hwnd: hWnd,
                IsWindow: false,
                IsVisible: false,
                IsIconic: false,
                IsOwnedByCurrentProcess: false,
                ClassName: null,
                RootClassName: null);
        }

        var isVisible = IsWindowVisible(hWnd);
        var isIconic = IsIconic(hWnd);
        var isOwned = IsWindowOwnedByCurrentProcess(hWnd);
        var className = GetWindowClassName(hWnd);
        var root = GetAncestor(hWnd, GaRoot);
        var rootClassName = root != 0 && root != hWnd ? GetWindowClassName(root) : null;

        return new ForegroundWindowInfo(
            Hwnd: hWnd,
            IsWindow: true,
            IsVisible: isVisible,
            IsIconic: isIconic,
            IsOwnedByCurrentProcess: isOwned,
            ClassName: className,
            RootClassName: rootClassName);
    }

    public static bool IsTargetWindowForeground(nint targetHwnd)
    {
        if (targetHwnd == 0)
        {
            return false;
        }

        var foreground = GetForegroundWindow();
        if (foreground == 0)
        {
            return false;
        }

        if (foreground == targetHwnd)
        {
            return true;
        }

        _ = GetWindowThreadProcessId(targetHwnd, out var targetPid);
        _ = GetWindowThreadProcessId(foreground, out var foregroundPid);
        var targetRootOwner = GetAncestor(targetHwnd, GaRootOwner);
        var foregroundRootOwner = GetAncestor(foreground, GaRootOwner);
        var fgClassName = GetWindowClassName(foreground);
        var fgRoot = GetAncestor(foreground, GaRoot);
        var fgRootClassName = fgRoot != 0 && fgRoot != foreground ? GetWindowClassName(fgRoot) : null;

        return PreviousAppFocusTracker.IsTargetForeground(
            targetHwnd: targetHwnd,
            targetRootOwnerHwnd: targetRootOwner,
            targetProcessId: targetPid,
            foregroundHwnd: foreground,
            foregroundRootOwnerHwnd: foregroundRootOwner,
            foregroundProcessId: foregroundPid,
            currentProcessId: (uint)Environment.ProcessId,
            foregroundClassName: fgClassName,
            foregroundRootClassName: fgRootClassName);
    }

    public static bool InstallForegroundFocusHook(Action<nint> onForegroundChanged)
    {
        RemoveForegroundFocusHook();
        if (onForegroundChanged is null)
        {
            return false;
        }

        lock (ForegroundHookLock)
        {
            _foregroundChangedCallback = onForegroundChanged;
            var hook = SetWinEventHook(
                EventSystemForeground,
                EventSystemForeground,
                0,
                &ForegroundEventHookProc,
                0,
                0,
                WineventOutOfContext | WineventSkipOwnProcess);
            if (hook == 0)
            {
                _foregroundChangedCallback = null;
                return false;
            }

            _foregroundEventHook = hook;
            return true;
        }
    }

    public static void RemoveForegroundFocusHook()
    {
        nint hookToRemove;
        lock (ForegroundHookLock)
        {
            hookToRemove = _foregroundEventHook;
            _foregroundEventHook = 0;
            _foregroundChangedCallback = null;
        }

        if (hookToRemove != 0)
        {
            _ = UnhookWinEvent(hookToRemove);
        }
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static void ForegroundEventHookProc(
        nint hWinEventHook,
        uint eventType,
        nint hWnd,
        int idObject,
        int idChild,
        uint dwEventThread,
        uint dwmsEventTime)
    {
        if (eventType != EventSystemForeground || hWnd == 0)
        {
            return;
        }

        Action<nint>? callback;
        lock (ForegroundHookLock)
        {
            callback = _foregroundChangedCallback;
        }

        if (callback is null)
        {
            return;
        }

        try
        {
            callback(hWnd);
        }
        catch
        {
            // Never throw out of a Win32 WinEvent hook callback.
        }
    }

    public static void ApplyWindowsBlurBackdrop(nint hWnd, bool isDark)
    {
        var darkValue = isDark ? 1 : 0;
        _ = DwmSetWindowAttribute(hWnd, DwmwaUseImmersiveDarkMode, &darkValue, sizeof(int));
        ApplySearchWindowDwmBorderless(hWnd);
    }

    /// <summary>
    /// Strips any residual Win32 non-client frame styles (<c>WS_DLGFRAME</c>, <c>WS_BORDER</c>,
    /// <c>WS_THICKFRAME</c>, <c>WS_CAPTION</c>, <c>WS_EX_WINDOWEDGE</c>, etc.) that WinUI 3's
    /// <c>OverlappedPresenter.SetBorderAndTitleBar(false, false)</c> leaves behind, and disables
    /// Windows 11 automatic corner rounding and system border painting so the bottom-docked Search
    /// Window sits edge-to-edge with zero white border inset.
    /// </summary>
    public static void ApplyBorderlessSearchWindowStyle(nint hWnd)
    {
        if (hWnd == 0)
        {
            return;
        }

        var style = GetWindowLongPtr(hWnd, GwlStyle);
        var cleanStyle = style & ~(WsCaption | WsThickFrame | WsBorder | WsDlgFrame | WsSysMenu);
        if (cleanStyle != style)
        {
            _ = SetWindowLongPtr(hWnd, GwlStyle, cleanStyle);
        }

        var exStyle = GetWindowLongPtr(hWnd, GwlExStyle);
        var cleanExStyle = (exStyle & ~(WsExWindowEdge | WsExDlgModalFrame | WsExClientEdge | WsExStaticEdge))
            | WsExToolWindow;
        if (cleanExStyle != exStyle)
        {
            _ = SetWindowLongPtr(hWnd, GwlExStyle, cleanExStyle);
        }

        ApplySearchWindowDwmBorderless(hWnd);

        _ = SetWindowPos(
            hWnd,
            0,
            0,
            0,
            0,
            0,
            SwpNoMove | SwpNoSize | SwpNoZOrder | SwpNoActivate | SwpFrameChanged);
    }

    private static void ApplySearchWindowDwmBorderless(nint hWnd)
    {
        if (hWnd == 0)
        {
            return;
        }

        var cornerPreference = DwmwcpDoNotRound;
        _ = DwmSetWindowAttribute(hWnd, DwmwaWindowCornerPreference, &cornerPreference, sizeof(int));

        var borderColor = DwmwaColorNone;
        _ = DwmSetWindowAttribute(hWnd, DwmwaBorderColor, &borderColor, sizeof(uint));
    }

    public static void ApplyWindowsRoundedCorners(nint hWnd, bool isDark)
    {
        var darkValue = isDark ? 1 : 0;
        _ = DwmSetWindowAttribute(hWnd, DwmwaUseImmersiveDarkMode, &darkValue, sizeof(int));

        var cornerPreference = DwmwcpRound;
        _ = DwmSetWindowAttribute(hWnd, DwmwaWindowCornerPreference, &cornerPreference, sizeof(int));
    }

    public static void BeginWindowDrag(nint hWnd)
    {
        if (hWnd == 0)
        {
            return;
        }

        _ = ReleaseCapture();
        _ = SendMessage(hWnd, WmNcLButtonDown, (nuint)HtCaption, 0);
    }

    public static PixelRect? GetWindowPixelRect(nint hWnd)
    {
        if (hWnd == 0 || !GetWindowRect(hWnd, out var r))
        {
            return null;
        }

        return new PixelRect(r.Left, r.Top, r.Right - r.Left, r.Bottom - r.Top);
    }

    public static (PixelRect WorkArea, double DpiScale) GetPrimaryWorkAreaMetrics(nint fallbackHwnd)
    {
        var monitor = MonitorFromPoint(default, MonitorDefaultToPrimary);
        return ResolveMonitorWorkArea(monitor, fallbackHwnd);
    }

    public static (PixelRect WorkArea, double DpiScale) GetWorkAreaMetricsForWindow(nint hWnd)
    {
        var monitor = hWnd != 0
            ? MonitorFromWindow(hWnd, MonitorDefaultToNearest)
            : MonitorFromPoint(default, MonitorDefaultToPrimary);
        return ResolveMonitorWorkArea(monitor, hWnd);
    }

    private static (PixelRect WorkArea, double DpiScale) ResolveMonitorWorkArea(nint monitor, nint fallbackHwnd)
    {
        if (monitor != 0)
        {
            var info = new MonitorInfo { cbSize = (uint)sizeof(MonitorInfo) };
            if (GetMonitorInfo(monitor, ref info))
            {
                var work = new PixelRect(
                    X: info.rcWork.Left,
                    Y: info.rcWork.Top,
                    Width: info.rcWork.Right - info.rcWork.Left,
                    Height: info.rcWork.Bottom - info.rcWork.Top);

                double scale = 1.0;
                if (GetDpiForMonitor(monitor, MdtEffectiveDpi, out var dpiX, out _) == 0 && dpiX > 0)
                {
                    scale = dpiX / 96.0;
                }
                else if (fallbackHwnd != 0)
                {
                    var winDpi = GetDpiForWindow(fallbackHwnd);
                    if (winDpi > 0)
                    {
                        scale = winDpi / 96.0;
                    }
                }

                return (work, scale);
            }
        }

        var fallbackDpi = fallbackHwnd != 0 ? GetDpiForWindow(fallbackHwnd) : 96u;
        var fallbackScale = fallbackDpi > 0 ? fallbackDpi / 96.0 : 1.0;
        return (new PixelRect(0, 0, 1920, 1040), fallbackScale);
    }

    public static List<string> EnumerateRunningAppNames()
    {
        var names = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var handle = GCHandle.Alloc(names);
        try
        {
            _ = EnumWindows(&EnumRunningWindowsCallback, GCHandle.ToIntPtr(handle));
        }
        finally
        {
            handle.Free();
        }

        var list = names.ToList();
        list.Sort(StringComparer.CurrentCultureIgnoreCase);
        return list;
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static int EnumRunningWindowsCallback(nint hWnd, nint lParam)
    {
        try
        {
            if (!IsWindowVisible(hWnd) || GetWindowTextLength(hWnd) <= 0)
            {
                return 1;
            }

            var classBuf = stackalloc char[128];
            var classLen = GetClassName(hWnd, classBuf, 128);
            if (classLen > 0)
            {
                var className = new string(classBuf, 0, classLen).Trim();
                if (string.Equals(className, "Shell_TrayWnd", StringComparison.Ordinal)
                    || string.Equals(className, "Shell_SecondaryTrayWnd", StringComparison.Ordinal))
                {
                    return 1;
                }
            }

            if (GetWindowAppName(hWnd) is { Length: > 0 } appName
                && GCHandle.FromIntPtr(lParam).Target is HashSet<string> set)
            {
                set.Add(appName);
            }
        }
        catch
        {
            // Ignore individual window inspection failures.
        }

        return 1;
    }

    public static List<string> EnumerateSystemFontFamilies()
    {
        var families = new HashSet<string>(StringComparer.OrdinalIgnoreCase);
        var hdc = GetDC(0);
        if (hdc == 0)
        {
            return new List<string>();
        }

        var handle = GCHandle.Alloc(families);
        try
        {
            var lf = new LogFontW { lfCharSet = DefaultCharset };
            _ = EnumFontFamiliesEx(hdc, &lf, &EnumFontFamiliesCallback, GCHandle.ToIntPtr(handle), 0);
        }
        finally
        {
            handle.Free();
            _ = ReleaseDC(0, hdc);
        }

        var list = families.ToList();
        list.Sort(StringComparer.CurrentCultureIgnoreCase);
        return list;
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static int EnumFontFamiliesCallback(LogFontW* lpelfe, nint lpntme, uint fontType, nint lParam)
    {
        try
        {
            if (lpelfe is not null && GCHandle.FromIntPtr(lParam).Target is HashSet<string> set)
            {
                var name = new string(lpelfe->lfFaceName).Trim();
                if (!string.IsNullOrEmpty(name) && !name.StartsWith('@'))
                {
                    set.Add(name);
                }
            }
        }
        catch
        {
            // Ignore malformed font entries.
        }

        return 1;
    }

    public static string? PickExecutableFile(nint ownerHwnd)
    {
        return PickFile(
            ownerHwnd,
            filter: "Applications (*.exe)\0*.exe\0\0",
            initialDir: Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles));
    }

    public static string? PickImportArchiveFile(nint ownerHwnd)
    {
        return PickFile(
            ownerHwnd,
            filter: "CrossPaste Archive (*.data)\0*.data\0All Files (*.*)\0*.*\0\0",
            initialDir: null);
    }

    private static string? PickFile(nint ownerHwnd, string filter, string? initialDir)
    {
        var fileBuffer = new char[4096];

        fixed (char* pFile = fileBuffer)
        fixed (char* pFilter = filter)
        fixed (char* pInitDir = initialDir ?? string.Empty)
        {
            var ofn = new OpenFileNameW
            {
                lStructSize = (uint)sizeof(OpenFileNameW),
                hwndOwner = ownerHwnd,
                lpstrFilter = pFilter,
                nFilterIndex = 1,
                lpstrFile = pFile,
                nMaxFile = (uint)fileBuffer.Length,
                lpstrInitialDir = string.IsNullOrEmpty(initialDir) ? null : pInitDir,
                Flags = OfnFileMustExist | OfnPathMustExist | OfnNoChangeDir,
            };

            if (!GetOpenFileName(&ofn))
            {
                return null;
            }

            var nullIndex = Array.IndexOf(fileBuffer, '\0');
            return nullIndex > 0 ? new string(fileBuffer, 0, nullIndex) : null;
        }
    }

    /// <summary>
    /// Opens the modern native Windows folder picker (<c>IFileOpenDialog</c> with
    /// <c>FOS_PICKFOLDERS</c>) via direct COM vtable calls for full NativeAOT and elevated-process
    /// compatibility.
    /// </summary>
    public static string? PickFolder(nint ownerHwnd, string? initialDirectory = null)
    {
        var clsidFileOpenDialog = new Guid("DC1C5A9C-E88A-4dde-A5A1-60F82A20AEF7");
        var iidFileOpenDialog = new Guid("d57c7288-d4ad-4768-be02-9d969532d960");
        var iidShellItem = new Guid("43826d1e-e718-42ee-bc55-a1e261c37bfe");
        const uint clsctxInprocServer = 0x1;
        const uint fosPickFolders = 0x00000020;
        const uint fosForceFileSystem = 0x00000040;
        const uint fosPathMustExist = 0x00000800;
        const uint fosNoChangeDir = 0x00000008;
        const uint sigdnFileSysPath = 0x80058000;
        const int coENotInitialized = unchecked((int)0x800401F0);
        const uint coinitApartmentThreaded = 0x2;

        var uninitCom = false;
        nint dialogPtr = 0;
        var hr = CoCreateInstance(ref clsidFileOpenDialog, 0, clsctxInprocServer, ref iidFileOpenDialog, out dialogPtr);
        if (hr == coENotInitialized)
        {
            if (CoInitializeEx(0, coinitApartmentThreaded) >= 0)
            {
                uninitCom = true;
                hr = CoCreateInstance(ref clsidFileOpenDialog, 0, clsctxInprocServer, ref iidFileOpenDialog, out dialogPtr);
            }
        }

        if (hr < 0 || dialogPtr == 0)
        {
            if (uninitCom)
            {
                CoUninitialize();
            }
            return null;
        }

        try
        {
            var vtbl = *(nint**)dialogPtr;

            // IFileDialog::GetOptions (slot 10) / SetOptions (slot 9)
            var getOptions = (delegate* unmanaged[Stdcall]<nint, uint*, int>)vtbl[10];
            var setOptions = (delegate* unmanaged[Stdcall]<nint, uint, int>)vtbl[9];
            uint options = 0;
            if (getOptions(dialogPtr, &options) >= 0)
            {
                options |= fosPickFolders | fosForceFileSystem | fosPathMustExist | fosNoChangeDir;
                _ = setOptions(dialogPtr, options);
            }

            // Optional initial folder via IFileDialog::SetFolder (slot 12)
            if (!string.IsNullOrWhiteSpace(initialDirectory) && Directory.Exists(initialDirectory))
            {
                if (SHCreateItemFromParsingName(initialDirectory, 0, ref iidShellItem, out var folderItem) >= 0
                    && folderItem != 0)
                {
                    try
                    {
                        var setFolder = (delegate* unmanaged[Stdcall]<nint, nint, int>)vtbl[12];
                        _ = setFolder(dialogPtr, folderItem);
                    }
                    finally
                    {
                        ComRelease(folderItem);
                    }
                }
            }

            // IModalWindow::Show (slot 3)
            var show = (delegate* unmanaged[Stdcall]<nint, nint, int>)vtbl[3];
            if (show(dialogPtr, ownerHwnd) != 0)
            {
                return null;
            }

            // IFileDialog::GetResult (slot 20)
            var getResult = (delegate* unmanaged[Stdcall]<nint, nint*, int>)vtbl[20];
            nint resultItem = 0;
            if (getResult(dialogPtr, &resultItem) < 0 || resultItem == 0)
            {
                return null;
            }

            try
            {
                var itemVtbl = *(nint**)resultItem;
                // IShellItem::GetDisplayName (slot 5)
                var getDisplayName = (delegate* unmanaged[Stdcall]<nint, uint, char**, int>)itemVtbl[5];
                char* pszPath = null;
                if (getDisplayName(resultItem, sigdnFileSysPath, &pszPath) < 0 || pszPath == null)
                {
                    return null;
                }

                try
                {
                    return new string(pszPath);
                }
                finally
                {
                    CoTaskMemFree((nint)pszPath);
                }
            }
            finally
            {
                ComRelease(resultItem);
            }
        }
        finally
        {
            ComRelease(dialogPtr);
            if (uninitCom)
            {
                CoUninitialize();
            }
        }
    }

    private static void ComRelease(nint comPtr)
    {
        if (comPtr == 0)
        {
            return;
        }
        var vtbl = *(nint**)comPtr;
        var release = (delegate* unmanaged[Stdcall]<nint, uint>)vtbl[2];
        _ = release(comPtr);
    }

    /// <summary>
    /// Launches a fresh instance of the currently running CrossPaste executable (used immediately
    /// after storage migration has released <c>app.lock</c>).
    /// </summary>
    public static bool RelaunchCurrentProcess()
    {
        try
        {
            var exePath = Environment.ProcessPath;
            if (string.IsNullOrWhiteSpace(exePath) || !File.Exists(exePath))
            {
                return false;
            }

            Process.Start(new ProcessStartInfo(exePath)
            {
                UseShellExecute = false,
                WorkingDirectory = Environment.CurrentDirectory,
            });
            return true;
        }
        catch
        {
            return false;
        }
    }

    public static bool CopyPlainTextToClipboard(nint ownerHwnd, string text, bool localOnly = false)
    {
        if (text is null)
        {
            return false;
        }

        if (!OpenClipboard(ownerHwnd))
        {
            return false;
        }

        try
        {
            _ = EmptyClipboard();
            var bytes = (nuint)((text.Length + 1) * sizeof(char));
            var hGlobal = GlobalAlloc(GmemMoveable, bytes);
            if (hGlobal == 0)
            {
                return false;
            }

            var locked = GlobalLock(hGlobal);
            if (locked == 0)
            {
                _ = GlobalFree(hGlobal);
                return false;
            }

            try
            {
                fixed (char* src = text)
                {
                    Buffer.MemoryCopy(src, (void*)locked, bytes, (nuint)(text.Length * sizeof(char)));
                }
                ((char*)locked)[text.Length] = '\0';
            }
            finally
            {
                _ = GlobalUnlock(hGlobal);
            }

            if (SetClipboardData(CfUnicodeText, hGlobal) == 0)
            {
                _ = GlobalFree(hGlobal);
                return false;
            }

            if (localOnly)
            {
                // Attach the registered "CrossPaste" clipboard format so Rust's WindowsPasteboard
                // recognizes this self-write (`from_crosspaste = true`) and ignores it instead of
                // re-capturing or syncing share text.
                var markerFormat = RegisterClipboardFormat("CrossPaste");
                if (markerFormat != 0)
                {
                    var markerMem = GlobalAlloc(GmemMoveable, 1);
                    if (markerMem != 0)
                    {
                        var markerPtr = GlobalLock(markerMem);
                        if (markerPtr != 0)
                        {
                            *(byte*)markerPtr = 1;
                            _ = GlobalUnlock(markerMem);
                            if (SetClipboardData(markerFormat, markerMem) == 0)
                            {
                                _ = GlobalFree(markerMem);
                            }
                        }
                        else
                        {
                            _ = GlobalFree(markerMem);
                        }
                    }
                }
            }

            return true;
        }
        finally
        {
            _ = CloseClipboard();
        }
    }

    public static void PlayToggleSound(bool enabled)
    {
        try
        {
            var alias = enabled ? "SystemAsterisk" : "SystemDefault";
            _ = PlaySound(alias, 0, SndAlias | SndAsync | SndNoDefault);
        }
        catch
        {
            // Ignore sound playback errors on headless/muted systems.
        }
    }

    /// <summary>
    /// Plays native Windows system notification sounds matching Kotlin <c>DesktopSoundService.kt</c>
    /// and macOS <c>CrossPasteSoundPlayer</c>: error sound on <see cref="NotificationMessageType.Error"/>,
    /// success sound on <see cref="NotificationMessageType.Success"/>, silent on info/warning.
    /// </summary>
    public static void PlayNotificationSound(NotificationMessageType messageType)
    {
        var alias = messageType switch
        {
            NotificationMessageType.Error => "SystemHand",
            NotificationMessageType.Success => "SystemAsterisk",
            _ => null,
        };
        if (alias is null)
        {
            return;
        }

        try
        {
            _ = PlaySound(alias, 0, SndAlias | SndAsync | SndNoDefault);
        }
        catch
        {
            // Ignore sound playback errors on headless/muted systems.
        }
    }

    public static string? GetWindowAppName(nint hWnd)
    {
        if (hWnd == 0 || !IsWindow(hWnd))
        {
            return null;
        }

        _ = GetWindowThreadProcessId(hWnd, out var pid);
        if (pid != 0)
        {
            var process = OpenProcess(ProcessQueryLimitedInformation, false, pid);
            if (process != 0)
            {
                try
                {
                    var buffer = stackalloc char[512];
                    uint size = 512;
                    if (QueryFullProcessImageName(process, 0, buffer, ref size) && size > 0)
                    {
                        var path = new string(buffer, 0, (int)size);
                        var name = Path.GetFileNameWithoutExtension(path);
                        if (!string.IsNullOrWhiteSpace(name))
                        {
                            return name;
                        }
                    }
                }
                finally
                {
                    CloseHandle(process);
                }
            }
        }

        var titleBuf = stackalloc char[256];
        var len = GetWindowText(hWnd, titleBuf, 256);
        if (len > 0)
        {
            var title = new string(titleBuf, 0, len).Trim();
            if (!string.IsNullOrWhiteSpace(title))
            {
                return title;
            }
        }

        return null;
    }

    public static void OpenShellTarget(string target) => _ = TryOpenShellTarget(target);

    public static bool TryOpenShellTarget(string target)
    {
        if (string.IsNullOrWhiteSpace(target))
        {
            return false;
        }

        try
        {
            Process.Start(new ProcessStartInfo(target) { UseShellExecute = true });
            return true;
        }
        catch
        {
            return false;
        }
    }

    /// <summary>
    /// Opens Windows Explorer with <paramref name="fullPath"/> selected without executing it.
    /// </summary>
    public static void RevealFileInExplorer(string fullPath) => _ = TryRevealFileInExplorer(fullPath);

    public static bool TryRevealFileInExplorer(string fullPath)
    {
        if (string.IsNullOrWhiteSpace(fullPath))
        {
            return false;
        }

        nint pidl = 0;
        try
        {
            var normalized = Path.GetFullPath(fullPath);
            if (SHParseDisplayName(normalized, 0, out pidl, 0, out _) == 0 && pidl != 0)
            {
                return SHOpenFolderAndSelectItems(pidl, 0, 0, 0) == 0;
            }
            return false;
        }
        catch
        {
            return false;
        }
        finally
        {
            if (pidl != 0)
            {
                CoTaskMemFree(pidl);
            }
        }
    }

    public static void ApplyToolWindowStyle(nint hWnd)
    {
        var exStyle = GetWindowLongPtr(hWnd, GwlExStyle);
        SetWindowLongPtr(hWnd, GwlExStyle, exStyle | WsExToolWindow);
    }

    public static bool InstallWindowMessageHook(nint hWnd, Func<uint, nuint, nint, bool> handler)
    {
        SubclassHandlers[hWnd] = handler;
        return SetWindowSubclass(hWnd, &WindowSubclassProc, SubclassId, 0);
    }

    public static void RemoveWindowMessageHook(nint hWnd)
    {
        SubclassHandlers.TryRemove(hWnd, out _);
        RemoveWindowSubclass(hWnd, &WindowSubclassProc, SubclassId);
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static nint WindowSubclassProc(
        nint hWnd,
        uint uMsg,
        nuint wParam,
        nint lParam,
        nuint uIdSubclass,
        nuint dwRefData)
    {
        if (SubclassHandlers.TryGetValue(hWnd, out var handler) && handler(uMsg, wParam, lParam))
        {
            return 0;
        }
        return DefSubclassProc(hWnd, uMsg, wParam, lParam);
    }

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

    public static bool IsVirtualKeyDown(int vKey) => (GetAsyncKeyState(vKey) & 0x8000) != 0;

    public static bool AreAnyShortcutModifiersDown() =>
        IsVirtualKeyDown(VkControl)
        || IsVirtualKeyDown(VkMenu)
        || IsVirtualKeyDown(VkShift)
        || IsVirtualKeyDown(VkLWin)
        || IsVirtualKeyDown(VkRWin);

    public static bool InstallShortcutCaptureHook(
        nint ownerHwnd,
        Action<uint, bool, bool, bool, bool> onKeyDown)
    {
        RemoveShortcutCaptureHook();
        if (ownerHwnd == 0)
        {
            return false;
        }

        lock (ShortcutHookLock)
        {
            _shortcutCaptureOwnerHwnd = ownerHwnd;
            _shortcutCaptureCallback = onKeyDown;
            SwallowedCaptureVks.Clear();
            _captureModifierMask = ReadCurrentCaptureModifierMask();

            var hook = SetWindowsHookEx(WhKeyboardLl, &ShortcutCaptureHookProc, 0, 0);
            if (hook == 0)
            {
                _shortcutCaptureOwnerHwnd = 0;
                _shortcutCaptureCallback = null;
                _captureModifierMask = 0;
                return false;
            }

            _shortcutCaptureHook = hook;
            return true;
        }
    }

    public static void RemoveShortcutCaptureHook()
    {
        nint hookToRemove;
        lock (ShortcutHookLock)
        {
            hookToRemove = _shortcutCaptureHook;
            _shortcutCaptureHook = 0;
            _shortcutCaptureOwnerHwnd = 0;
            _shortcutCaptureCallback = null;
            _captureModifierMask = 0;
            SwallowedCaptureVks.Clear();
        }

        if (hookToRemove != 0)
        {
            _ = UnhookWindowsHookEx(hookToRemove);
        }
    }

    private static uint ReadCurrentCaptureModifierMask()
    {
        uint mask = 0;
        if (IsVirtualKeyDown(WindowsShortcutKeyMapper.VkLControl)) mask |= CaptureMaskLCtrl;
        if (IsVirtualKeyDown(WindowsShortcutKeyMapper.VkRControl)) mask |= CaptureMaskRCtrl;
        if (IsVirtualKeyDown(WindowsShortcutKeyMapper.VkLMenu)) mask |= CaptureMaskLAlt;
        if (IsVirtualKeyDown(WindowsShortcutKeyMapper.VkRMenu)) mask |= CaptureMaskRAlt;
        if (IsVirtualKeyDown(WindowsShortcutKeyMapper.VkLShift)) mask |= CaptureMaskLShift;
        if (IsVirtualKeyDown(WindowsShortcutKeyMapper.VkRShift)) mask |= CaptureMaskRShift;
        if (IsVirtualKeyDown(WindowsShortcutKeyMapper.VkLWin)) mask |= CaptureMaskLWin;
        if (IsVirtualKeyDown(WindowsShortcutKeyMapper.VkRWin)) mask |= CaptureMaskRWin;
        return mask;
    }

    private static uint CaptureMaskBitForVk(uint vk) => vk switch
    {
        WindowsShortcutKeyMapper.VkLControl or WindowsShortcutKeyMapper.VkControl => CaptureMaskLCtrl,
        WindowsShortcutKeyMapper.VkRControl => CaptureMaskRCtrl,
        WindowsShortcutKeyMapper.VkLMenu or WindowsShortcutKeyMapper.VkMenu => CaptureMaskLAlt,
        WindowsShortcutKeyMapper.VkRMenu => CaptureMaskRAlt,
        WindowsShortcutKeyMapper.VkLShift or WindowsShortcutKeyMapper.VkShift => CaptureMaskLShift,
        WindowsShortcutKeyMapper.VkRShift => CaptureMaskRShift,
        WindowsShortcutKeyMapper.VkLWin => CaptureMaskLWin,
        WindowsShortcutKeyMapper.VkRWin => CaptureMaskRWin,
        _ => 0u,
    };

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static nint ShortcutCaptureHookProc(int nCode, nuint wParam, nint lParam)
    {
        if (nCode >= 0 && lParam != 0)
        {
            var info = *(KbdLlHookStruct*)lParam;
            if ((info.flags & LlkhfInjected) == 0)
            {
                var msg = (uint)wParam;
                var isDown = msg is WmKeyDown or WmSysKeyDown;
                var isUp = msg is WmKeyUp or WmSysKeyUp;

                if (isDown || isUp)
                {
                    Action<uint, bool, bool, bool, bool>? callback = null;
                    var ctrl = false;
                    var alt = false;
                    var shift = false;
                    var win = false;
                    var swallow = false;

                    lock (ShortcutHookLock)
                    {
                        var ownerHwnd = _shortcutCaptureOwnerHwnd;
                        if (ownerHwnd != 0 && _shortcutCaptureCallback is not null)
                        {
                            var isForeground = GetForegroundWindow() == ownerHwnd;
                            var modBit = CaptureMaskBitForVk(info.vkCode);

                            if (isUp)
                            {
                                if (modBit != 0)
                                {
                                    _captureModifierMask &= ~modBit;
                                }
                                if (SwallowedCaptureVks.Remove(info.vkCode))
                                {
                                    swallow = true;
                                }
                            }
                            else if (isForeground)
                            {
                                if (modBit != 0)
                                {
                                    _captureModifierMask |= modBit;
                                }
                                SwallowedCaptureVks.Add(info.vkCode);
                                swallow = true;
                                callback = _shortcutCaptureCallback;
                                ctrl = (_captureModifierMask & (CaptureMaskLCtrl | CaptureMaskRCtrl)) != 0;
                                alt = (_captureModifierMask & (CaptureMaskLAlt | CaptureMaskRAlt)) != 0;
                                shift = (_captureModifierMask & (CaptureMaskLShift | CaptureMaskRShift)) != 0;
                                win = (_captureModifierMask & (CaptureMaskLWin | CaptureMaskRWin)) != 0;
                            }
                            else
                            {
                                _captureModifierMask = 0;
                            }
                        }
                    }

                    if (callback is not null)
                    {
                        try
                        {
                            callback(info.vkCode, ctrl, alt, shift, win);
                        }
                        catch
                        {
                            // Never throw out of a low-level Win32 keyboard hook.
                        }
                    }

                    if (swallow)
                    {
                        return 1;
                    }
                }
            }
        }

        return CallNextHookEx(0, nCode, wParam, lParam);
    }

    public static bool SendCtrlV() =>
        SendKeyChord([VkControl], (ushort)VkV);

    public static bool SendKeyChord(IReadOnlyList<ushort> modifierVks, ushort triggerVk)
    {
        var modCount = Math.Min(modifierVks.Count, 4);
        var total = (modCount * 2) + 2;
        var inputs = stackalloc Input[10];
        var idx = 0;

        for (var i = 0; i < modCount; i++)
        {
            inputs[idx++] = CreateKeyInput(modifierVks[i], keyUp: false);
        }

        inputs[idx++] = CreateKeyInput(triggerVk, keyUp: false);
        inputs[idx++] = CreateKeyInput(triggerVk, keyUp: true);

        for (var i = modCount - 1; i >= 0; i--)
        {
            inputs[idx++] = CreateKeyInput(modifierVks[i], keyUp: true);
        }

        return SendInput((uint)total, inputs, sizeof(Input)) == (uint)total;
    }

    private static bool IsExtendedVirtualKey(ushort vk) => vk is
        VkLWin or VkRWin
        or WindowsShortcutKeyMapper.VkRControl or WindowsShortcutKeyMapper.VkRMenu
        or 0x21 or 0x22 or 0x23 or 0x24 // PageUp, PageDown, End, Home
        or 0x25 or 0x26 or 0x27 or 0x28 // Arrow keys
        or 0x2D or 0x2E; // Insert, Delete

    private static Input CreateKeyInput(ushort vk, bool keyUp)
    {
        uint flags = keyUp ? KeyeventfKeyup : 0u;
        if (IsExtendedVirtualKey(vk))
        {
            flags |= KeyeventfExtendedKey;
        }

        var input = new Input { type = InputKeyboard };
        input.u.ki = new KeybdInput
        {
            wVk = vk,
            wScan = 0,
            dwFlags = flags,
            time = 0,
            dwExtraInfo = 0
        };
        return input;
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

    [StructLayout(LayoutKind.Sequential)]
    private struct Point
    {
        public int X;
        public int Y;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Rect
    {
        public int Left;
        public int Top;
        public int Right;
        public int Bottom;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct MonitorInfo
    {
        public uint cbSize;
        public Rect rcMonitor;
        public Rect rcWork;
        public uint dwFlags;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Input
    {
        public uint type;
        public InputUnion u;
    }

    [StructLayout(LayoutKind.Explicit)]
    private struct InputUnion
    {
        [FieldOffset(0)] public MouseInput mi;
        [FieldOffset(0)] public KeybdInput ki;
        [FieldOffset(0)] public HardwareInput hi;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct MouseInput
    {
        public int dx;
        public int dy;
        public uint mouseData;
        public uint dwFlags;
        public uint time;
        public nuint dwExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct KeybdInput
    {
        public ushort wVk;
        public ushort wScan;
        public uint dwFlags;
        public uint time;
        public nuint dwExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct KbdLlHookStruct
    {
        public uint vkCode;
        public uint scanCode;
        public uint flags;
        public uint time;
        public nuint dwExtraInfo;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct HardwareInput
    {
        public uint uMsg;
        public ushort wParamL;
        public ushort wParamH;
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct NotifyIconDataW
    {
        public uint cbSize;
        public nint hWnd;
        public uint uID;
        public uint uFlags;
        public uint uCallbackMessage;
        public nint hIcon;
        public fixed char szTip[128];
        public uint dwState;
        public uint dwStateMask;
        public fixed char szInfo[256];
        public uint uTimeoutOrVersion;
        public fixed char szInfoTitle[64];
        public uint dwInfoFlags;
        public Guid guidItem;
        public nint hBalloonIcon;
    }

    [StructLayout(LayoutKind.Sequential, CharSet = CharSet.Unicode)]
    private struct LogFontW
    {
        public int lfHeight;
        public int lfWidth;
        public int lfEscapement;
        public int lfOrientation;
        public int lfWeight;
        public byte lfItalic;
        public byte lfUnderline;
        public byte lfStrikeOut;
        public byte lfCharSet;
        public byte lfOutPrecision;
        public byte lfClipPrecision;
        public byte lfQuality;
        public byte lfPitchAndFamily;
        public fixed char lfFaceName[32];
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct OpenFileNameW
    {
        public uint lStructSize;
        public nint hwndOwner;
        public nint hInstance;
        public char* lpstrFilter;
        public char* lpstrCustomFilter;
        public uint nMaxCustFilter;
        public uint nFilterIndex;
        public char* lpstrFile;
        public uint nMaxFile;
        public char* lpstrFileTitle;
        public uint nMaxFileTitle;
        public char* lpstrInitialDir;
        public char* lpstrTitle;
        public uint Flags;
        public ushort nFileOffset;
        public ushort nFileExtension;
        public char* lpstrDefExt;
        public nint lCustData;
        public nint lpfnHook;
        public char* lpTemplateName;
        public nint pvReserved;
        public uint dwReserved;
        public uint FlagsEx;
    }
}

internal sealed class WindowsPasteKeystrokeDispatcher : IPasteKeystrokeDispatcher
{
    public bool SendCtrlV() => Win32Interop.SendCtrlV();

    public bool SendPasteShortcut(WindowsPasteKeySpec spec) =>
        Win32Interop.SendKeyChord(spec.ModifierVirtualKeys, spec.TriggerVirtualKey);
}
