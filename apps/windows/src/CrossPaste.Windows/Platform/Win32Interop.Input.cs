using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using CrossPaste.Core;

namespace CrossPaste.Windows;

internal static unsafe partial class Win32Interop
{
    private const uint InputKeyboard = 1;
    private const uint KeyeventfExtendedKey = 0x0001;
    private const uint KeyeventfKeyup = 0x0002;
    private const int WhKeyboardLl = 13;
    private const uint LlkhfInjected = 0x10;

    private static readonly object ShortcutHookLock = new();
    private static nint _shortcutCaptureHook;
    private static nint _shortcutCaptureOwnerHwnd;
    private static Action<uint, bool, bool, bool, bool>? _shortcutCaptureCallback;
    private static uint _captureModifierMask;
    private static readonly HashSet<uint> SwallowedCaptureVks = new();

    private const uint CaptureMaskLCtrl = 1u << 0;
    private const uint CaptureMaskRCtrl = 1u << 1;
    private const uint CaptureMaskLAlt = 1u << 2;
    private const uint CaptureMaskRAlt = 1u << 3;
    private const uint CaptureMaskLShift = 1u << 4;
    private const uint CaptureMaskRShift = 1u << 5;
    private const uint CaptureMaskLWin = 1u << 6;
    private const uint CaptureMaskRWin = 1u << 7;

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
}

internal sealed class WindowsPasteKeystrokeDispatcher : IPasteKeystrokeDispatcher
{
    public bool SendCtrlV() => Win32Interop.SendCtrlV();

    public bool SendPasteShortcut(WindowsPasteKeySpec spec) =>
        Win32Interop.SendKeyChord(spec.ModifierVirtualKeys, spec.TriggerVirtualKey);
}
