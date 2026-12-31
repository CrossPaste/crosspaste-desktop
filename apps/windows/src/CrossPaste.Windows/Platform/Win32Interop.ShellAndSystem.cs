using System.Diagnostics;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using CrossPaste.FFI;

namespace CrossPaste.Windows;

internal static unsafe partial class Win32Interop
{
    private const uint CfUnicodeText = 13;
    private const uint GmemMoveable = 0x0002;
    private const uint OfnFileMustExist = 0x00001000;
    private const uint OfnPathMustExist = 0x00000800;
    private const uint OfnNoChangeDir = 0x00000008;
    private const uint SndAsync = 0x0001;
    private const uint SndNoDefault = 0x0002;
    private const uint SndAlias = 0x00010000;
    private const byte DefaultCharset = 1;

    private const uint MbOk = 0x00000000;
    private const uint MbIconError = 0x00000010;
    private const uint MbIconInformation = 0x00000040;
    private const uint MbSetForeground = 0x00010000;

    public static void ShowInfoMessageBox(nint ownerHwnd, string title, string message)
    {
        _ = MessageBox(ownerHwnd, message, title, MbOk | MbIconInformation | MbSetForeground);
    }

    public static void ShowErrorMessageBox(nint ownerHwnd, string title, string message)
    {
        _ = MessageBox(ownerHwnd, message, title, MbOk | MbIconError | MbSetForeground);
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
}
