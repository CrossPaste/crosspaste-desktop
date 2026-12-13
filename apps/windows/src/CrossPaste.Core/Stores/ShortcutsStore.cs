using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Action grouping and i18n key metadata matching Kotlin <c>DesktopShortcutKeys.kt</c> and
/// <c>ShortcutKeysContentView.kt</c>.
/// </summary>
public static class ShortcutActionMetadata
{
    public static readonly ShortcutAction[] PasteActions =
    [
        ShortcutAction.PastePlainText,
        ShortcutAction.PastePrimaryType,
        ShortcutAction.PasteLocalLast,
        ShortcutAction.PasteRemoteLast,
    ];

    public static readonly ShortcutAction[] ToggleWindowActions =
    [
        ShortcutAction.ShowMain,
        ShortcutAction.ShowSearch,
        ShortcutAction.ShowPastePanel,
        ShortcutAction.HideWindow,
    ];

    public static readonly ShortcutAction[] QuickActions =
    [
        ShortcutAction.TogglePasteboardMonitoring,
        ShortcutAction.ToggleEncrypt,
    ];

    public static string LocalizationKey(ShortcutAction action) => action switch
    {
        ShortcutAction.Paste => "paste",
        ShortcutAction.PastePlainText => "paste_plain_text",
        ShortcutAction.PastePrimaryType => "paste_primary_type",
        ShortcutAction.PasteLocalLast => "paste_local_last",
        ShortcutAction.PasteRemoteLast => "paste_remote_last",
        ShortcutAction.ShowMain => "show_main",
        ShortcutAction.ShowSearch => "show_search",
        ShortcutAction.ShowPastePanel => "show_paste_panel",
        ShortcutAction.HideWindow => "hide_window",
        ShortcutAction.TogglePasteboardMonitoring => "toggle_pasteboard_monitoring",
        ShortcutAction.ToggleEncrypt => "toggle_encrypt",
        _ => "shortcut_keys",
    };
}

/// <summary>
/// Win32 <c>RegisterHotKey</c> specification derived from a persisted <see cref="ShortcutBindingViewModel"/>.
/// </summary>
public readonly record struct WindowsHotKeySpec(uint Modifiers, uint VirtualKey);

/// <summary>
/// Win32 <c>SendInput</c> key-chord specification derived from the reserved <see cref="ShortcutAction.Paste"/> binding.
/// </summary>
public readonly record struct WindowsPasteKeySpec(ushort[] ModifierVirtualKeys, ushort TriggerVirtualKey)
{
    public static WindowsPasteKeySpec DefaultCtrlV { get; } = new([WindowsShortcutKeyMapper.VkControl], WindowsShortcutKeyMapper.VkV);
}

/// <summary>
/// Pure, deterministic mapper between Win32 virtual key codes (<c>VK_*</c>) / modifier flags and
/// CrossPaste's shared <see cref="ShortcutKeyViewModel"/> catalog (<c>VC_*</c> codes).
/// Mirrors macOS <c>MacShortcutKeyMapper</c> and Rust <c>crosspaste_app::shortcut_keys</c>.
/// </summary>
public static class WindowsShortcutKeyMapper
{
    // Persisted VC_* codes (PC Set-1 / jnativehook)
    public const int VcEscape = 1;
    public const int VcEnter = 28;
    public const int VcControl = 29;
    public const int VcShift = 42;
    public const int VcV = 47;
    public const int VcComma = 51;
    public const int VcAlt = 56;
    public const int VcSpace = 57;
    public const int VcMeta = 3675;

    // Win32 RegisterHotKey modifier flags
    public const uint ModAlt = 0x0001;
    public const uint ModControl = 0x0002;
    public const uint ModShift = 0x0004;
    public const uint ModWin = 0x0008;

    // Common Win32 virtual key codes
    public const ushort VkShift = 0x10;
    public const ushort VkControl = 0x11;
    public const ushort VkMenu = 0x12;
    public const ushort VkReturn = 0x0D;
    public const ushort VkEscape = 0x1B;
    public const ushort VkSpace = 0x20;
    public const ushort VkV = 0x56;
    public const ushort VkLWin = 0x5B;
    public const ushort VkRWin = 0x5C;
    public const ushort VkLShift = 0xA0;
    public const ushort VkRShift = 0xA1;
    public const ushort VkLControl = 0xA2;
    public const ushort VkRControl = 0xA3;
    public const ushort VkLMenu = 0xA4;
    public const ushort VkRMenu = 0xA5;

    /// <summary>
    /// Canonical sort priority matching Rust/Kotlin <c>KeyboardKeys.getSortValue</c>.
    /// </summary>
    public static int SortValue(int code) => code switch
    {
        VcControl => -6,
        VcAlt => -5,
        VcShift => -4,
        VcMeta => -3,
        VcEnter => -2,
        VcEscape => -1,
        _ => code,
    };

    public static bool IsFunctionKeyCode(int code) =>
        (code >= 59 && code <= 68)
        || code == 87
        || code == 88
        || (code >= 91 && code <= 93)
        || (code >= 99 && code <= 103);

    public static bool IsModifierVirtualKey(uint vk) => vk is
        VkControl or VkLControl or VkRControl
        or VkMenu or VkLMenu or VkRMenu
        or VkShift or VkLShift or VkRShift
        or VkLWin or VkRWin;

    public static int? ModifierVcCodeForVirtualKey(uint vk) => vk switch
    {
        VkControl or VkLControl or VkRControl => VcControl,
        VkMenu or VkLMenu or VkRMenu => VcAlt,
        VkShift or VkLShift or VkRShift => VcShift,
        VkLWin or VkRWin => VcMeta,
        _ => null,
    };

    public static ShortcutKeyViewModel[] Normalize(
        IEnumerable<int> codes,
        IReadOnlyList<ShortcutKeyViewModel> catalog)
    {
        var byCode = new Dictionary<int, ShortcutKeyViewModel>(catalog.Count);
        foreach (var item in catalog)
        {
            byCode[item.Code] = item;
        }

        var seen = new HashSet<int>();
        var list = new List<ShortcutKeyViewModel>();
        foreach (var code in codes)
        {
            if (seen.Add(code) && byCode.TryGetValue(code, out var key))
            {
                list.Add(key);
            }
        }

        list.Sort((a, b) => SortValue(a.Code).CompareTo(SortValue(b.Code)));
        return list.ToArray();
    }

    public static ShortcutKeyViewModel? NonModifierKey(
        uint virtualKey,
        IReadOnlyList<ShortcutKeyViewModel> catalog)
    {
        if (IsModifierVirtualKey(virtualKey))
        {
            return null;
        }

        foreach (var key in catalog)
        {
            if (!key.IsModifier && key.RawCode == virtualKey)
            {
                return key;
            }
        }

        return null;
    }

    public static ShortcutKeyViewModel[] ModifierKeys(
        bool ctrl,
        bool alt,
        bool shift,
        bool win,
        IReadOnlyList<ShortcutKeyViewModel> catalog)
    {
        var codes = new List<int>(4);
        if (ctrl)
        {
            codes.Add(VcControl);
        }
        if (alt)
        {
            codes.Add(VcAlt);
        }
        if (shift)
        {
            codes.Add(VcShift);
        }
        if (win)
        {
            codes.Add(VcMeta);
        }
        return Normalize(codes, catalog);
    }

    /// <summary>
    /// Captures a shortcut combination on key-down inside the shortcut capture dialog.
    /// Pressing a modifier shows live modifier feedback without erasing an existing combo on key-up;
    /// pressing a supported non-modifier key records the full modifier + key combination.
    /// Returns <c>null</c> for unsupported keys so the previously captured combination is preserved.
    /// </summary>
    public static ShortcutKeyViewModel[]? CaptureOnKeyDown(
        uint virtualKey,
        bool ctrl,
        bool alt,
        bool shift,
        bool win,
        IReadOnlyList<ShortcutKeyViewModel> catalog)
    {
        if (ModifierVcCodeForVirtualKey(virtualKey) is int modVc)
        {
            var effectiveCtrl = ctrl || modVc == VcControl;
            var effectiveAlt = alt || modVc == VcAlt;
            var effectiveShift = shift || modVc == VcShift;
            var effectiveWin = win || modVc == VcMeta;
            var modifiers = ModifierKeys(effectiveCtrl, effectiveAlt, effectiveShift, effectiveWin, catalog);
            return modifiers.Length > 0 ? modifiers : null;
        }

        var mainKey = NonModifierKey(virtualKey, catalog);
        if (mainKey is null)
        {
            return null;
        }

        var codes = new List<int>(5);
        if (ctrl)
        {
            codes.Add(VcControl);
        }
        if (alt)
        {
            codes.Add(VcAlt);
        }
        if (shift)
        {
            codes.Add(VcShift);
        }
        if (win)
        {
            codes.Add(VcMeta);
        }
        codes.Add(mainKey.Code);
        return Normalize(codes, catalog);
    }

    /// <summary>
    /// Converts a persisted binding into a Win32 <c>RegisterHotKey</c> spec.
    /// Returns <c>null</c> for <see cref="ShortcutAction.Paste"/>, <see cref="ShortcutAction.HideWindow"/>,
    /// reserved-paste conflicts, empty/modifier-only/multi-key bindings, or bare non-function typing keys.
    /// </summary>
    public static WindowsHotKeySpec? Win32HotKeySpec(ShortcutBindingViewModel binding)
    {
        if (binding.Action is ShortcutAction.Paste or ShortcutAction.HideWindow
            || binding.HasReservedPasteConflict
            || binding.Keys.Length == 0)
        {
            return null;
        }

        ShortcutKeyViewModel? triggerKey = null;
        uint modifiers = 0;

        foreach (var key in binding.Keys)
        {
            if (key.IsModifier)
            {
                modifiers |= key.Code switch
                {
                    VcControl => ModControl,
                    VcAlt => ModAlt,
                    VcShift => ModShift,
                    VcMeta => ModWin,
                    _ => 0u,
                };
            }
            else
            {
                if (triggerKey is not null)
                {
                    return null;
                }
                triggerKey = key;
            }
        }

        if (triggerKey is null)
        {
            return null;
        }

        if (modifiers == 0 && !IsFunctionKeyCode(triggerKey.Code))
        {
            return null;
        }

        return new WindowsHotKeySpec(modifiers, triggerKey.RawCode);
    }

    /// <summary>
    /// Whether <paramref name="keys"/> can be dispatched at runtime on Windows for <paramref name="action"/>.
    /// - Empty is always supported (clears the action).
    /// - <see cref="ShortcutAction.HideWindow"/> is observed on active CrossPaste windows and requires
    ///   exactly one non-modifier key (bare <c>Esc</c> or a modified combination).
    /// - All other editable actions use Win32 <c>RegisterHotKey</c>, requiring a valid <see cref="WindowsHotKeySpec"/>.
    /// </summary>
    public static bool IsSupportedBinding(
        ShortcutAction action,
        IReadOnlyList<ShortcutKeyViewModel> keys)
    {
        if (keys.Count == 0)
        {
            return true;
        }

        if (action == ShortcutAction.HideWindow)
        {
            var nonModifiers = 0;
            foreach (var k in keys)
            {
                if (!k.IsModifier)
                {
                    nonModifiers++;
                }
            }
            return nonModifiers == 1;
        }

        var probe = new ShortcutBindingViewModel(
            Action: action,
            Keys: keys as ShortcutKeyViewModel[] ?? keys.ToArray(),
            HasReservedPasteConflict: false);
        return Win32HotKeySpec(probe) is not null;
    }

    /// <summary>
    /// Checks whether a local key-down event matches <paramref name="binding"/> exactly.
    /// Used for customizable <see cref="ShortcutAction.HideWindow"/> matching inside CrossPaste windows.
    /// </summary>
    public static bool MatchesKeyDown(
        ShortcutBindingViewModel binding,
        uint virtualKey,
        bool ctrl,
        bool alt,
        bool shift,
        bool win,
        IReadOnlyList<ShortcutKeyViewModel> catalog)
    {
        if (binding.Keys.Length == 0 || binding.HasReservedPasteConflict || IsModifierVirtualKey(virtualKey))
        {
            return false;
        }

        var pressed = CaptureOnKeyDown(virtualKey, ctrl, alt, shift, win, catalog);
        if (pressed is null || pressed.Length != binding.Keys.Length)
        {
            return false;
        }

        var pressedCodes = pressed.Select(k => k.Code).OrderBy(c => c).ToArray();
        var bindingCodes = binding.Keys.Select(k => k.Code).OrderBy(c => c).ToArray();
        return pressedCodes.SequenceEqual(bindingCodes);
    }

    public static bool IsBareEscapeBinding(ShortcutBindingViewModel? binding) =>
        binding is not null
        && !binding.HasReservedPasteConflict
        && binding.Keys.Length == 1
        && binding.Keys[0].Code == VcEscape;

    public static WindowsPasteKeySpec PasteKeySpec(IReadOnlyList<ShortcutKeyViewModel> keys)
    {
        ShortcutKeyViewModel? trigger = null;
        var modifiers = new List<ushort>(4);
        foreach (var key in keys)
        {
            if (key.IsModifier)
            {
                var vk = key.Code switch
                {
                    VcControl => VkControl,
                    VcAlt => VkMenu,
                    VcShift => VkShift,
                    VcMeta => VkLWin,
                    _ => (ushort)0,
                };
                if (vk != 0 && !modifiers.Contains(vk))
                {
                    modifiers.Add(vk);
                }
            }
            else if (trigger is null)
            {
                trigger = key;
            }
        }

        if (trigger is null)
        {
            return WindowsPasteKeySpec.DefaultCtrlV;
        }

        return new WindowsPasteKeySpec(modifiers.ToArray(), (ushort)trigger.RawCode);
    }

    public static string FormatPasteShortcutDisplay(IReadOnlyList<ShortcutKeyViewModel> keys)
    {
        if (keys.Count == 0)
        {
            return "Ctrl+V";
        }
        return string.Join("+", keys.Select(k => k.Label));
    }

    /// <summary>
    /// Complete 81-key Windows catalog matching <c>crates/crosspaste-app/src/shortcut_keys.rs</c>
    /// (<c>windows_key_catalog</c>) for offline defaults and unit tests before host attachment.
    /// </summary>
    public static ShortcutKeyViewModel[] DefaultWindowsCatalog() =>
    [
        new(28, 0x0D, "Enter", false),
        new(1, 0x1B, "Esc", false),
        new(3667, 0x2E, "Delete", false),
        new(14, 0x08, "\u232B", false),
        new(15, 0x09, "Tab", false),
        new(57, 0x20, "Space", false),
        new(41, 0xC0, "`", false),
        new(57416, 0x26, "\u2191", false),
        new(57424, 0x28, "\u2193", false),
        new(57419, 0x25, "\u2190", false),
        new(57421, 0x27, "\u2192", false),
        new(29, 0x11, "Ctrl", true),
        new(56, 0x12, "Alt", true),
        new(42, 0x10, "Shift", true),
        new(3675, 0x5B, "Win", true),
        new(51, 0xBC, ",", false),
        new(52, 0xBE, ".", false),
        new(53, 0xBF, "/", false),
        new(39, 0xBA, ";", false),
        new(40, 0xDE, "'", false),
        new(26, 0xDB, "[", false),
        new(27, 0xDD, "]", false),
        new(43, 0xDC, "\\", false),
        new(13, 0xBB, "=", false),
        new(12, 0xBD, "-", false),
        new(59, 0x70, "F1", false),
        new(60, 0x71, "F2", false),
        new(61, 0x72, "F3", false),
        new(62, 0x73, "F4", false),
        new(63, 0x74, "F5", false),
        new(64, 0x75, "F6", false),
        new(65, 0x76, "F7", false),
        new(66, 0x77, "F8", false),
        new(67, 0x78, "F9", false),
        new(68, 0x79, "F10", false),
        new(87, 0x7A, "F11", false),
        new(88, 0x7B, "F12", false),
        new(91, 0x7C, "F13", false),
        new(92, 0x7D, "F14", false),
        new(93, 0x7E, "F15", false),
        new(99, 0x7F, "F16", false),
        new(100, 0x80, "F17", false),
        new(101, 0x81, "F18", false),
        new(102, 0x82, "F19", false),
        new(103, 0x83, "F20", false),
        new(2, 0x31, "1", false),
        new(3, 0x32, "2", false),
        new(4, 0x33, "3", false),
        new(5, 0x34, "4", false),
        new(6, 0x35, "5", false),
        new(7, 0x36, "6", false),
        new(8, 0x37, "7", false),
        new(9, 0x38, "8", false),
        new(10, 0x39, "9", false),
        new(11, 0x30, "0", false),
        new(30, 0x41, "A", false),
        new(48, 0x42, "B", false),
        new(46, 0x43, "C", false),
        new(32, 0x44, "D", false),
        new(18, 0x45, "E", false),
        new(33, 0x46, "F", false),
        new(34, 0x47, "G", false),
        new(35, 0x48, "H", false),
        new(23, 0x49, "I", false),
        new(36, 0x4A, "J", false),
        new(37, 0x4B, "K", false),
        new(38, 0x4C, "L", false),
        new(50, 0x4D, "M", false),
        new(49, 0x4E, "N", false),
        new(24, 0x4F, "O", false),
        new(25, 0x50, "P", false),
        new(16, 0x51, "Q", false),
        new(19, 0x52, "R", false),
        new(31, 0x53, "S", false),
        new(20, 0x54, "T", false),
        new(22, 0x55, "U", false),
        new(47, 0x56, "V", false),
        new(17, 0x57, "W", false),
        new(45, 0x58, "X", false),
        new(21, 0x59, "Y", false),
        new(44, 0x5A, "Z", false),
    ];

    /// <summary>
    /// Revision-0 Windows default snapshot matching Kotlin <c>Windows.properties</c>.
    /// </summary>
    public static ShortcutsSnapshot DefaultWindowsSnapshot(IReadOnlyList<ShortcutKeyViewModel>? catalog = null)
    {
        var keys = catalog ?? DefaultWindowsCatalog();
        return new ShortcutsSnapshot(
            Revision: 0,
            Bindings:
            [
                new(ShortcutAction.Paste, Normalize([VcControl, VcV], keys), false),
                new(ShortcutAction.PastePlainText, Array.Empty<ShortcutKeyViewModel>(), false),
                new(ShortcutAction.PastePrimaryType, Array.Empty<ShortcutKeyViewModel>(), false),
                new(ShortcutAction.PasteLocalLast, Array.Empty<ShortcutKeyViewModel>(), false),
                new(ShortcutAction.PasteRemoteLast, Array.Empty<ShortcutKeyViewModel>(), false),
                new(ShortcutAction.ShowMain, Normalize([VcShift, VcMeta, VcComma], keys), false),
                new(ShortcutAction.ShowSearch, Normalize([VcShift, VcMeta, VcSpace], keys), false),
                new(ShortcutAction.ShowPastePanel, Array.Empty<ShortcutKeyViewModel>(), false),
                new(ShortcutAction.HideWindow, Normalize([VcEscape], keys), false),
                new(ShortcutAction.TogglePasteboardMonitoring, Array.Empty<ShortcutKeyViewModel>(), false),
                new(ShortcutAction.ToggleEncrypt, Array.Empty<ShortcutKeyViewModel>(), false),
            ]);
    }
}

/// <summary>
/// Shared observable global shortcuts store backed by Rust's <c>ShortcutKeysManager</c>
/// (<c>shortcut-keys.properties</c>), mirroring macOS <c>ShortcutsStore.swift</c>.
/// </summary>
public sealed class ShortcutsStore : IDisposable
{
    private readonly IUiDispatcher _dispatcher;
    private readonly bool _allowOfflineMutations;
    private readonly LocaleStore? _localeStore;

    private ICrossPasteHost? _host;
    private IShortcutsSubscriptionHandle? _subscription;
    private ShortcutsListenerBridge? _listenerBridge;
    private ShortcutsSnapshot _snapshot;
    private ShortcutKeyViewModel[] _keyCatalog;
    private ulong _appliedHostRevision;
    private string? _lastErrorMessage;
    private ShortcutAction? _activeEditingAction;
    private readonly HashSet<ShortcutAction> _registrationFailedActions = new();

    public ShortcutsStore(
        IUiDispatcher dispatcher,
        ShortcutsSnapshot? initialSnapshot = null,
        ShortcutKeyViewModel[]? keyCatalog = null,
        bool allowOfflineMutations = false,
        LocaleStore? localeStore = null)
    {
        _dispatcher = dispatcher;
        _keyCatalog = keyCatalog ?? WindowsShortcutKeyMapper.DefaultWindowsCatalog();
        _snapshot = initialSnapshot ?? WindowsShortcutKeyMapper.DefaultWindowsSnapshot(_keyCatalog);
        _allowOfflineMutations = allowOfflineMutations;
        _localeStore = localeStore;
    }

    public event Action<ShortcutsSnapshot>? ShortcutsChanged;
    public event Action<string?>? ErrorChanged;
    public event Action<ShortcutAction?>? ActiveEditingActionChanged;
    public event Action<bool>? EditingModeChanged;
    public event Action? RegistrationStateChanged;

    /// <summary>
    /// Optional OS-level availability probe invoked before persisting a new global hotkey binding
    /// (e.g., Win32 <c>RegisterHotKey</c> check so bindings already taken by Windows or another app
    /// are rejected instead of saved as non-functional).
    /// </summary>
    public Func<ShortcutAction, IReadOnlyList<ShortcutKeyViewModel>, bool>? CanRegisterGlobalShortcut { get; set; }

    public ShortcutsSnapshot Snapshot => _snapshot;
    public IReadOnlyList<ShortcutKeyViewModel> KeyCatalog => _keyCatalog;
    public IReadOnlySet<ShortcutAction> RegistrationFailedActions => _registrationFailedActions;
    public bool IsAttached => _host is not null;
    public bool AllowOfflineMutations => _allowOfflineMutations;

    public bool IsRegistrationFailed(ShortcutAction action) => _registrationFailedActions.Contains(action);

    public void SetRegistrationFailedActions(IEnumerable<ShortcutAction> failedActions)
    {
        var next = new HashSet<ShortcutAction>(failedActions);
        if (_registrationFailedActions.SetEquals(next))
        {
            return;
        }

        _registrationFailedActions.Clear();
        foreach (var action in next)
        {
            _registrationFailedActions.Add(action);
        }

        RegistrationStateChanged?.Invoke();
    }

    public string? LastErrorMessage
    {
        get => _lastErrorMessage;
        set
        {
            if (!string.Equals(_lastErrorMessage, value, StringComparison.Ordinal))
            {
                _lastErrorMessage = value;
                ErrorChanged?.Invoke(value);
            }
        }
    }

    public ShortcutAction? ActiveEditingAction
    {
        get => _activeEditingAction;
        private set
        {
            if (_activeEditingAction == value)
            {
                return;
            }

            var wasEditing = _activeEditingAction is not null;
            var isEditing = value is not null;
            _activeEditingAction = value;
            ActiveEditingActionChanged?.Invoke(value);
            if (wasEditing != isEditing)
            {
                EditingModeChanged?.Invoke(isEditing);
            }
        }
    }

    public ShortcutBindingViewModel? Binding(ShortcutAction action)
    {
        foreach (var binding in _snapshot.Bindings)
        {
            if (binding.Action == action)
            {
                return binding;
            }
        }
        return null;
    }

    public ShortcutKeyViewModel[] Keys(ShortcutAction action) =>
        Binding(action)?.Keys ?? Array.Empty<ShortcutKeyViewModel>();

    public string PasteShortcutDisplayString =>
        WindowsShortcutKeyMapper.FormatPasteShortcutDisplay(Keys(ShortcutAction.Paste));

    public WindowsPasteKeySpec PasteKeySpec =>
        WindowsShortcutKeyMapper.PasteKeySpec(Keys(ShortcutAction.Paste));

    public void Attach(ICrossPasteHost host)
    {
        Detach();
        _host = host;
        _appliedHostRevision = 0;
        LastErrorMessage = null;

        try
        {
            var catalog = host.ShortcutKeyCatalog();
            if (catalog.Length > 0)
            {
                _keyCatalog = catalog;
            }
            ApplySnapshot(host.CurrentShortcuts(), enforceMonotonicRevision: true);
        }
        catch
        {
            // Keep default snapshot if host is still initializing or shutting down.
        }

        var bridge = new ShortcutsListenerBridge(
            _dispatcher,
            next => ApplySnapshot(next, enforceMonotonicRevision: true));
        _listenerBridge = bridge;
        try
        {
            _subscription = host.SubscribeShortcuts(bridge);
        }
        catch
        {
            // Host may already be shutting down; retain last known snapshot.
        }
    }

    public void Detach()
    {
        _listenerBridge?.Invalidate();
        _listenerBridge = null;

        if (_subscription is not null)
        {
            try
            {
                _subscription.Cancel();
            }
            catch
            {
                // Best-effort cancellation during teardown.
            }

            if (_subscription is IDisposable disposable)
            {
                disposable.Dispose();
            }
            _subscription = null;
        }

        _host = null;
        _appliedHostRevision = 0;
    }

    public void BeginEditing(ShortcutAction action)
    {
        ActiveEditingAction = action;
    }

    public void EndEditing()
    {
        ActiveEditingAction = null;
    }

    /// <summary>
    /// Persists an updated key combination for <paramref name="action"/>, returning the Rust
    /// conflict/update outcome.
    /// </summary>
    public ShortcutUpdateResult? UpdateShortcut(ShortcutAction action, int[] keyCodes)
    {
        if (_host is null)
        {
            if (_allowOfflineMutations)
            {
                return ApplyOfflineUpdate(action, keyCodes);
            }

            LastErrorMessage = _localeStore?.T("crosspaste_still_starting") ?? "CrossPaste is still starting…";
            return null;
        }

        try
        {
            var result = _host.UpdateShortcut(action, keyCodes);
            LastErrorMessage = null;
            if (result is ShortcutUpdateResult.Updated updated)
            {
                ApplySnapshot(updated.Snapshot, enforceMonotonicRevision: true);
            }
            return result;
        }
        catch (CrossPasteException ex)
        {
            LastErrorMessage = FfiErrorFormatter.Describe(ex);
            return null;
        }
        catch (Exception ex)
        {
            LastErrorMessage = ex.Message;
            return null;
        }
    }

    /// <summary>
    /// Validates <paramref name="capturedKeys"/> against Windows runtime dispatch rules and
    /// persists via <see cref="UpdateShortcut"/>, pushing localized error toasts on rejection
    /// and returning <c>true</c> only when the capture dialog should dismiss.
    /// </summary>
    public bool SubmitCapturedKeys(
        ShortcutAction action,
        IReadOnlyList<ShortcutKeyViewModel> capturedKeys,
        LocaleStore localeStore,
        NotificationStore notificationStore)
    {
        if (!WindowsShortcutKeyMapper.IsSupportedBinding(action, capturedKeys))
        {
            notificationStore.PushLocal(
                title: localeStore.T("shortcut_invalid_combination"),
                messageType: NotificationMessageType.Error);
            return false;
        }

        var codes = new int[capturedKeys.Count];
        for (var i = 0; i < capturedKeys.Count; i++)
        {
            codes[i] = capturedKeys[i].Code;
        }

        // Probe OS-level global hotkey availability before persisting when the chord is non-empty
        // and does not already collide with an internal CrossPaste binding (which should report the
        // more specific reserved/already-assigned message from Rust).
        if (capturedKeys.Count > 0 && !HasInternalConflict(action, codes))
        {
            var probe = new ShortcutBindingViewModel(
                Action: action,
                Keys: capturedKeys as ShortcutKeyViewModel[] ?? capturedKeys.ToArray(),
                HasReservedPasteConflict: false);
            if (WindowsShortcutKeyMapper.Win32HotKeySpec(probe) is not null
                && CanRegisterGlobalShortcut is not null
                && !CanRegisterGlobalShortcut(action, capturedKeys))
            {
                notificationStore.PushLocal(
                    title: FormatOsRegistrationConflictMessage(capturedKeys, localeStore),
                    messageType: NotificationMessageType.Error);
                return false;
            }
        }

        var result = UpdateShortcut(action, codes);
        if (result is null)
        {
            if (!string.IsNullOrWhiteSpace(LastErrorMessage))
            {
                notificationStore.PushLocal(
                    title: LastErrorMessage,
                    messageType: NotificationMessageType.Error);
            }
            return false;
        }

        switch (result)
        {
            case ShortcutUpdateResult.Updated:
                return true;

            case ShortcutUpdateResult.ReservedForPaste:
                notificationStore.PushLocal(
                    title: localeStore.T("shortcut_reserved_for_paste"),
                    messageType: NotificationMessageType.Error);
                return false;

            case ShortcutUpdateResult.AlreadyAssigned assigned:
                var conflictingTitle = localeStore.T(ShortcutActionMetadata.LocalizationKey(assigned.ConflictingAction));
                notificationStore.PushLocal(
                    title: localeStore.T("shortcut_already_assigned", ("action", conflictingTitle)),
                    messageType: NotificationMessageType.Error);
                return false;

            default:
                return false;
        }
    }

    public static string FormatOsRegistrationConflictMessage(
        IReadOnlyList<ShortcutKeyViewModel> keys,
        LocaleStore localeStore)
    {
        var combo = WindowsShortcutKeyMapper.FormatPasteShortcutDisplay(keys);
        var locale = localeStore.Snapshot.Locale;
        if (locale.StartsWith("zh", StringComparison.OrdinalIgnoreCase))
        {
            return $"快捷键 {combo} 已被系统或其他应用占用，请更换其他组合。";
        }
        return $"Shortcut {combo} is already in use by Windows or another app. Please choose a different combination.";
    }

    private bool HasInternalConflict(ShortcutAction action, int[] codes)
    {
        if (codes.Length == 0)
        {
            return false;
        }

        var sortedNew = codes.OrderBy(c => c).ToArray();
        foreach (var binding in _snapshot.Bindings)
        {
            if (binding.Action == action || binding.Keys.Length != sortedNew.Length)
            {
                continue;
            }

            var other = binding.Keys.Select(k => k.Code).OrderBy(c => c).ToArray();
            if (other.SequenceEqual(sortedNew))
            {
                return true;
            }
        }

        return false;
    }

    private void ApplySnapshot(ShortcutsSnapshot next, bool enforceMonotonicRevision)
    {
        if (enforceMonotonicRevision)
        {
            if (next.Revision < _appliedHostRevision)
            {
                return;
            }
            _appliedHostRevision = next.Revision;
        }

        var changed = !SnapshotsEqual(_snapshot, next);
        _snapshot = next;
        if (changed)
        {
            ShortcutsChanged?.Invoke(next);
        }
    }

    private ShortcutUpdateResult ApplyOfflineUpdate(ShortcutAction action, int[] keyCodes)
    {
        var normalized = WindowsShortcutKeyMapper.Normalize(keyCodes, _keyCatalog);
        var normalizedCodes = normalized.Select(k => k.Code).OrderBy(c => c).ToArray();

        var pasteCodes = Keys(ShortcutAction.Paste).Select(k => k.Code).OrderBy(c => c).ToArray();
        if (action != ShortcutAction.Paste
            && normalizedCodes.Length > 0
            && pasteCodes.Length > 0
            && normalizedCodes.SequenceEqual(pasteCodes))
        {
            return new ShortcutUpdateResult.ReservedForPaste();
        }

        if (normalizedCodes.Length > 0)
        {
            foreach (var binding in _snapshot.Bindings)
            {
                if (binding.Action == action)
                {
                    continue;
                }
                var otherCodes = binding.Keys.Select(k => k.Code).OrderBy(c => c).ToArray();
                if (otherCodes.Length > 0 && otherCodes.SequenceEqual(normalizedCodes))
                {
                    return new ShortcutUpdateResult.AlreadyAssigned(binding.Action);
                }
            }
        }

        if (action == ShortcutAction.Paste && normalized.Length == 0)
        {
            return new ShortcutUpdateResult.Updated(_snapshot);
        }

        var updatedBindings = new ShortcutBindingViewModel[_snapshot.Bindings.Length];
        for (var i = 0; i < _snapshot.Bindings.Length; i++)
        {
            var existing = _snapshot.Bindings[i];
            updatedBindings[i] = existing.Action == action
                ? new ShortcutBindingViewModel(action, normalized, HasReservedPasteConflict: false)
                : existing;
        }

        var next = new ShortcutsSnapshot(_snapshot.Revision + 1, updatedBindings);
        ApplySnapshot(next, enforceMonotonicRevision: false);
        return new ShortcutUpdateResult.Updated(next);
    }

    private static bool SnapshotsEqual(ShortcutsSnapshot a, ShortcutsSnapshot b)
    {
        if (ReferenceEquals(a, b))
        {
            return true;
        }

        if (a.Revision != b.Revision || a.Bindings.Length != b.Bindings.Length)
        {
            return false;
        }

        for (var i = 0; i < a.Bindings.Length; i++)
        {
            var ba = a.Bindings[i];
            var bb = b.Bindings[i];
            if (ba.Action != bb.Action
                || ba.HasReservedPasteConflict != bb.HasReservedPasteConflict
                || !ba.Keys.SequenceEqual(bb.Keys))
            {
                return false;
            }
        }

        return true;
    }

    public void Dispose()
    {
        EndEditing();
        Detach();
    }
}
