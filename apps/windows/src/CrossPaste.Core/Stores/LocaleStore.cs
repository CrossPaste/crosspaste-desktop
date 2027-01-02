using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Shared observable localization store backed by the Rust Fluent catalog (<c>crosspaste-ui-core</c>).
/// Publishes active locale and layout direction (<see cref="LayoutDirection.RightToLeft"/> for Persian)
/// so WinUI views and tray menus refresh together whenever the UI language changes.
/// </summary>
public sealed class LocaleStore : IDisposable
{
    private static readonly LocaleInfo DefaultEnglish = new(
        Code: "en",
        LegacyCode: "en",
        DisplayName: "English",
        LayoutDirection: LayoutDirection.LeftToRight);

    private readonly IUiDispatcher _dispatcher;
    private readonly Func<string, string, TextArg[], string>? _fallbackTranslator;

    private ICrossPasteHost? _host;
    private readonly ManagedSubscription<ILocaleSubscriptionHandle> _subscription =
        new(static handle => handle.Cancel());

    private LocaleSnapshot _snapshot;
    private LocaleInfo[] _supportedLocales;

    public LocaleStore(
        IUiDispatcher dispatcher,
        Func<string, string, TextArg[], string>? fallbackTranslator = null,
        LocaleInfo[]? initialSupportedLocales = null)
    {
        _dispatcher = dispatcher;
        _fallbackTranslator = fallbackTranslator;
        _supportedLocales = initialSupportedLocales ?? [DefaultEnglish];
        var initial = _supportedLocales.FirstOrDefault(l => l.Code == "en") ?? _supportedLocales[0];
        _snapshot = new LocaleSnapshot(
            Locale: initial.Code,
            LegacyCode: initial.LegacyCode,
            DisplayName: initial.DisplayName,
            LayoutDirection: initial.LayoutDirection,
            Revision: 0);
    }

    public event Action<LocaleSnapshot>? LocaleChanged;

    public LocaleSnapshot Snapshot => _snapshot;
    public IReadOnlyList<LocaleInfo> SupportedLocales => _supportedLocales;
    public bool IsRightToLeft => _snapshot.LayoutDirection == LayoutDirection.RightToLeft;

    public void Attach(ICrossPasteHost host)
    {
        Detach();
        _host = host;

        try
        {
            _supportedLocales = host.SupportedLocales();
            ApplySnapshot(host.CurrentLocale());

            var bridge = new LocaleListenerBridge(_dispatcher, ApplySnapshot);
            _subscription.Attach(bridge, () => host.SubscribeLocale(bridge));
        }
        catch
        {
            // Retain last known snapshot if host is shutting down.
        }
    }

    public void Detach()
    {
        _subscription.Detach();
        _host = null;
    }

    public LocaleSnapshot SetLocale(string code)
    {
        if (_host is not null)
        {
            var next = _host.SetLocale(code);
            ApplySnapshot(next);
            return next;
        }

        var matched = _supportedLocales.FirstOrDefault(l =>
            string.Equals(l.Code, code, StringComparison.OrdinalIgnoreCase)
            || string.Equals(l.LegacyCode, code, StringComparison.OrdinalIgnoreCase));
        if (matched is null)
        {
            throw new CrossPasteException.InvalidInput($"unsupported locale: {code}");
        }

        var localNext = new LocaleSnapshot(
            Locale: matched.Code,
            LegacyCode: matched.LegacyCode,
            DisplayName: matched.DisplayName,
            LayoutDirection: matched.LayoutDirection,
            Revision: _snapshot.Revision + 1);
        ApplySnapshot(localNext);
        return localNext;
    }

    public string T(string key, params (string Name, string Value)[] args)
    {
        var ffiArgs = args.Length == 0
            ? Array.Empty<TextArg>()
            : args.Select(pair => new TextArg(pair.Name, pair.Value)).ToArray();

        if (_host is not null)
        {
            try
            {
                return _host.Translate(key, ffiArgs);
            }
            catch
            {
                // Fall through to offline fallback.
            }
        }

        if (_fallbackTranslator is not null)
        {
            return _fallbackTranslator(_snapshot.Locale, key, ffiArgs);
        }

        return FallbackEnglish(key, args);
    }

    public string PasteKindTitle(PasteKind kind) => kind switch
    {
        PasteKind.Text => T("text"),
        PasteKind.Html => T("html"),
        PasteKind.Url => T("link"),
        PasteKind.Rtf => T("rtf"),
        PasteKind.Image => T("image"),
        PasteKind.File => T("file"),
        PasteKind.Color => T("color"),
        _ => T("unknown"),
    };

    private void ApplySnapshot(LocaleSnapshot next)
    {
        var changed = !string.Equals(next.Locale, _snapshot.Locale, StringComparison.Ordinal)
            || next.Revision != _snapshot.Revision;
        _snapshot = next;
        if (changed)
        {
            LocaleChanged?.Invoke(next);
        }
    }

    private static string FallbackEnglish(string key, (string Name, string Value)[] args) => key switch
    {
        "all" => "All",
        "text" => "Text",
        "html" => "HTML",
        "rtf" => "RTF",
        "link" => "URL",
        "image" => "Image",
        "file" => "File",
        "color" => "Color",
        "unknown" => "Unknown",
        "search_clipboard" => "Search clipboard...",
        "paste_to" => "Paste to",
        "double_click" => "Double Click",
        "cancel_cut" => "Cancel Cut",
        "copy" => "Copy",
        "cut" => "Cut",
        "paste" => "Paste",
        "open" => "Open",
        "quick_preview" => "Quick preview",
        "cancel" => "Cancel",
        "edit" => "Edit",
        "delete" => "Delete",
        "rename" => "Rename",
        "tags" => "Tags",
        "no_tags" => "No tags",
        "sync_to" => "Sync to",
        "no_connected_devices" => "No connected devices",
        "unnamed" => "Unnamed",
        "settings" => "Settings",
        "devices" => "Devices",
        "pairing_code" => "Pairing code",
        "extension" => "Extension",
        "import" => "Import",
        "export" => "Export",
        "shortcut_keys" => "Shortcuts",
        "shortcut_clear" => "Clear",
        "shortcut_setting_title" => "Set shortcut",
        "shortcut_setting_desc" => "Press the key combination you want to use.",
        "press_shortcut_keys" => "Waiting for key press...",
        "shortcut_invalid_combination" => "Include a modifier key with a regular key, or use a function key (F1-F20).",
        "shortcut_reserved_for_paste" => "This shortcut is reserved for the system paste action and can't be assigned to another action.",
        "shortcut_already_assigned" when args.Length > 0 => $"This shortcut is already assigned to \"{args[0].Value}\"",
        "paste_action" => "Paste actions",
        "paste_plain_text" => "Paste as plain text",
        "paste_primary_type" => "Paste primary type only",
        "paste_local_last" => "Paste latest local item",
        "paste_remote_last" => "Paste latest remote item",
        "toggle_window" => "Window",
        "show_main" => "Show main window",
        "show_search" => "Show or hide search window",
        "show_paste_panel" => "Show or hide the paste panel button",
        "quick_action" => "Quick actions",
        "toggle_pasteboard_monitoring" => "Toggle clipboard monitoring",
        "toggle_encrypt" => "Toggle encryption",
        "unassigned" => "Not set",
        "confirm" => "Confirm",
        "copy_failed" => "Copy failed",
        "paste_manually_required" when args.Length > 0 => $"Press {args[0].Value} to paste",
        "share" => "Share",
        "about" => "About",
        "change_log" => "Change log",
        "check_for_updates" => "Check for updates",
        "quit" => "Quit",
        "faq" => "FAQ",
        "general" => "General",
        "pasteboard" => "Clipboard",
        "language" => "Language",
        "appearance_settings" => "Appearance",
        "launch_at_startup" => "Launch at startup",
        "auto_download_update" => "Download updates automatically",
        "update_available" => "A new version is available",
        "update_available_dialog_desc" => "A newer version of CrossPaste is ready. Update now to download and restart, or do it later.",
        "update_download" => "Download update",
        "update_downloading" => "Downloading update…",
        "update_verifying" => "Verifying download…",
        "update_ready" => "Update downloaded. Restart to apply.",
        "update_ready_dialog_desc" => "The new version has been downloaded and verified. Restart now to finish updating, or do it later.",
        "update_restart_now" => "Restart and update",
        "update_restarting" => "Restarting…",
        "update_now" => "Update now",
        "update_to" => "Update to",
        "update_download_failed" => "Download failed. Try again.",
        "update_checksum_mismatch" => "Download verification failed",
        "update_apply_failed" => "Could not apply the update",
        "update_check_failed" => "Could not check for updates",
        "pasteboard_settings" => "Recording",
        "pasteboard_settings_desc" => "Monitoring, content types, pasting",
        "source_control_settings" => "Source control",
        "network_settings" => "Sync",
        "storage_settings" => "Storage",
        "notification_center" => "Notifications",
        "always_on_top" => "Always on top",
        "hide_window" => "Hide window",
        "theme" => "Theme",
        "font" => "Font",
        "search_window" => "Search window",
        "search_window_height" => "Search window height",
        "paste_panel" => "Paste panel",
        "show_paste_panel_button" => "Show floating button",
        "paste_panel_button_size" => "Button size",
        "paste_panel_button_size_normal" => "Normal",
        "paste_panel_button_size_small" => "Small",
        "record_content_types" => "Content types to record",
        "record_content_types_desc" => "Controls which content types are saved from the local clipboard, independent of sync settings. When a copy contains multiple formats, turning off a type only omits that format.",
        "recording" => "Recording options",
        "clipboard_monitoring" => "Clipboard monitoring",
        "url_preview" => "Link preview",
        "sound_effect" => "Sounds",
        "pasting" => "Pasting",
        "paste_primary_type_only" => "Paste only the primary content type",
        "legacy_app_compatibility" => "Legacy app compatibility",
        "legacy_network_interface_reselect_title" => "Re-select network interface",
        "legacy_network_interface_reselect_message" when args.Length > 0 =>
            $"Your previous network interface selection ({args[0].Value}) could not be matched automatically. Please re-select your network interface in Settings → Sync.",
        "legacy_network_interface_reselect_message" =>
            "Your previous network interface selection could not be matched automatically. Please re-select your network interface in Settings → Sync.",
        "add" => "Add",
        "copy_successful" => "Copied",
        "remove_blacklist" => "Unblock",
        "storage_directory" => "Storage directory",
        "storage_statistics" => "Storage statistics",
        "tagged" => "Tagged",
        "type" => "Type",
        "count" => "Count",
        "size" => "Size",
        "clear_untagged_pasteboards" => "Clear untagged pasteboards",
        "clear_untagged_pasteboards_confirm_desc" => "All untagged clipboard items and their files will be permanently deleted.",
        "clear_now" => "Clear now",
        "cleaning_in_progress" => "Cleaning in progress",
        "cleaning_untagged_in_progress_desc" => "Deleting untagged clipboard items. Please wait...",
        "storage_path_default" => "Default location",
        "storage_path_custom" => "Custom location",
        "change" => "Change",
        "size_limits" => "Size limits",
        "max_non_file_paste_size" => "Max non-file paste size",
        "max_non_file_paste_size_desc" => "Maximum size for text, HTML, RTF, and image items",
        "file_storage_limit" => "File storage limit",
        "file_storage_limit_desc" => "Files larger than this limit are saved outside managed storage",
        "large_file_destination" => "Large file destination",
        "use_default_folder" => "Use default",
        "auto_cleanup_settings" => "Automatic cleanup",
        "expiration_cleanup" => "Clean up by age",
        "text_retention_period" => "Keep text for",
        "text_retention_period_desc" => "Untagged text, links, HTML, rich text, and colors. Tagged items are kept.",
        "clear_clipboard_on_text_expire" => "Also clear system clipboard",
        "clear_clipboard_on_text_expire_desc" => "Only clears when the clipboard still holds the expired item",
        "image_retention_period" => "Image retention period",
        "file_retention_period" => "File retention period",
        "threshold_cleanup" => "Threshold cleanup",
        "maximum_storage" => "Maximum storage",
        "cleanup_percentage" => "Cleanup percentage",
        "forever" => "Forever",
        "minute" => "Minute",
        "hour" => "Hour",
        "day" => "day",
        "days" => "days",
        "week" => "week",
        "weeks" => "weeks",
        "month" => "month",
        "months" => "months",
        "year" => "year",
        "storage_migration_title" => "Migrate storage",
        "storage_migration_desc" => "CrossPaste will move your data to the new folder and restart automatically.",
        "storage_migration_path" => "Target directory",
        "directory_not_exist" => "Directory does not exist",
        "not_a_directory" => "Selected path is not a directory",
        "cant_select_child_directory" => "Cannot select a child directory",
        "cant_select_parent_directory" => "Cannot select a parent or current directory",
        "directory_not_empty" => "Directory must be empty",
        "no_write_permission" => "No write permission for the selected directory",
        "select_export_type" => "Select export type",
        "advanced_filtering" => "Advanced filtering",
        "export_tagged_only" => "Export tagged only",
        "max_back_up_file_size" => "Max file size",
        "select_import_file" => "Select a CrossPaste archive to import",
        "import_file_hint" => "Choose or drag a .data archive exported from CrossPaste",
        "browse_files" => "Browse files",
        "remove" => "Remove",
        "import_data_merge_notice" => "Imported items will be merged into your existing clipboard history.",
        "importing_progress" when args.Length > 0 => $"Importing ({args[0].Value}%)",
        "import_fail" => "Import failed",
        "nothing_to_import" => "Nothing to import",
        "import_result_partial" when args.Length >= 2 => $"Imported {args[0].Value} of {args[1].Value} items",
        "import_result_all" when args.Length > 0 => $"Imported {args[0].Value} items",
        "notification_center_empty" => "No saved notifications",
        "allow_discovery_by_new_devices" => "Discoverable by new devices",
        "encrypted_sync" => "Encrypted sync",
        "auto_pull_missed_pastes" => "Fetch missed items on reconnect",
        "auto_pull_write_clipboard" => "Write latest fetched item to clipboard",
        "allow_remote_show_pairing_code" => "Let new devices open the pairing screen",
        "sync_file_size_limit" => "Don't sync files larger than",
        "character_count" when args.Length > 0 => $"{args[0].Value} characters",
        "in_folder" when args.Length > 0 => $"In {args[0].Value}",
        "no_pasteboard_activity_detected_yet" => "No clipboard activity detected yet",
        "no_matching_items" => "No matching items",
        "clear_filters" => "Clear filters",
        "loading" => "Loading…",
        "no_text_preview_available" => "No text preview available.",
        "file_count" when args.Length > 0 => $"{args[0].Value} files",
        "crosspaste_still_starting" => "CrossPaste is still starting…",
        "starting_crosspaste" => "Starting CrossPaste…",
        "format_bold" => "Bold",
        "format_italic" => "Italic",
        "format_underline" => "Underline",
        "format_strikethrough" => "Strikethrough",
        "undo" => "Undo",
        "redo" => "Redo",
        "select_all" => "Select all",
        "search_window_animation" => "Window animation",
        "search_window_animation_description" => "Slide the search window into view when opening",
        "search_window_cover_taskbar" => "Cover taskbar",
        "search_window_cover_taskbar_desc" => "Extend the search window to the screen edge over the taskbar. Turn off to avoid overlapping the taskbar.",
        "local_devices" => "Local devices",
        "no_network_interface_available" => "No network interface available",
        "virtual" => "Virtual",
        "port" => "Port",
        "sync_settings" => "Sync options",
        "sync_content_types" => "Content types to sync",
        "sync_content_types_desc" => "Controls which content types are synced with other devices, independent of local clipboard recording.",
        "sync_text" => "Text",
        "sync_url" => "Links",
        "sync_html" => "HTML",
        "sync_rtf" => "Rich text",
        "sync_image" => "Images",
        "sync_file" => "Files",
        "sync_color" => "Colors",
        "max_sync_file_size" => "Max sync file size",
        "enable_clipboard_relay" => "Relay clipboard between devices",
        "blacklist" => "Blocked devices",
        "no_blocked_devices" => "No blocked devices",
        "share_title" => "Try CrossPaste 🚀 Seamless Clipboard Across Devices",
        "share_content" => "CrossPaste lets you copy and paste text, images, and files instantly across Android, Windows, macOS, and Linux. It's fast, private, and incredibly convenient. Give it a try:",
        "failed_to_open_link" => "Couldn't open link",
        "failed_to_open_email_client" => "Couldn't open email client",
        "failed_to_open_browser" => "Couldn't open browser",
        "network_warning" => "Network warning",
        "network_warning_dismiss" => "Hide",
        "open_network_settings" => "Open network settings",
        "windows_network_discovery_blocked_warning" => "Windows is blocking CrossPaste device discovery on this network. This usually happens when the network is set to Public or Network Discovery is turned off. Switch to a Private network or turn on Network Discovery in Windows Settings.",
        "drop_to_import" => "Drop to use this file for import",
        "drop_import_hint" => "One CrossPaste export file (.data) at a time",
        "drop_to_clipboard_and_sync" => "Drop to add to the clipboard and sync to your devices",
        "drop_hint" => "Files will sync to the Downloads folder on paired devices",
        "windows_tray_guide_title" => "CrossPaste is in the system tray",
        "windows_tray_guide_desc" => "Click \"^\" to find CrossPaste in hidden icons, or drag it onto the taskbar to keep it visible.",
        "windows_tray_guide_got_it" => "Got it",
        "windows_tray_guide_dismiss" => "Dismiss tray guide",
        _ => key,
    };

    public void Dispose()
    {
        Detach();
    }
}
