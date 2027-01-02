using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Thin testable facade over the UniFFI-generated <see cref="AppHost"/>.
/// </summary>
public interface ICrossPasteHost : IDisposable
{
    string AppInstanceId();
    string AppVersion();
    bool IsFirstLaunch();
    SyncStatus SyncStatus();
    bool IsRunning();
    uint SearchWindowHeight();

    HistorySnapshot QueryHistoryPage(HistoryQuery query);
    ISubscriptionHandle SubscribeHistory(HistoryQuery initialQuery, HistoryListener listener);
    SyncProgressSnapshot CurrentSyncProgress();
    ISyncProgressSubscriptionHandle SubscribeSyncProgress(SyncProgressListener listener);
    RelativeTime[] FormatRelativeTimes(long[] timestampsMs);
    PasteDetailViewModel GetPasteDetail(long pasteId);
    PasteEditSession LoadPasteForEdit(long pasteId);
    PasteEditOutcome UpdatePasteTextContent(long pasteId, string text, string originalContentHash);
    PasteEditOutcome UpdatePasteRichTextContent(long pasteId, RichTextDocument document, string originalContentHash);
    PasteEditOutcome UpdatePasteColor(long pasteId, int newColorArgb, int originalColorArgb);
    string PrepareRtfTempFile(long pasteId);
    PasteWriteOutcome? RecordExtractedText(string text);
    void UpdatePasteTitle(long pasteId, string title);
    void DeletePaste(long pasteId);

    PasteWriteOutcome CopyPaste(long pasteId, PasteWriteMode mode, bool updateCreateTime);
    PasteWriteOutcome PasteSelected(long pasteId, PasteWriteMode mode);
    PasteWriteOutcome CutPaste(long pasteId, long undoDelayMs);
    void CancelCut(long pasteId);

    PasteTagViewModel[] ListTags();
    PasteTagViewModel CreateTag(string name, long color);
    void RenameTag(long tagId, string name);
    void UpdateTagColor(long tagId, long color);
    void DeleteTag(long tagId);
    void ReorderTags(long[] orderedIds);
    long[] GetPasteTags(long pasteId);
    long[] TogglePasteTag(long pasteId, long tagId);

    ConnectedDeviceViewModel[] ListConnectedDevices();
    void SyncPasteToDevice(long pasteId, string targetAppInstanceId);

    LocaleSnapshot CurrentLocale();
    LocaleSnapshot SetLocale(string locale);
    LocaleInfo[] SupportedLocales();
    string Translate(string key, TextArg[] args);
    ILocaleSubscriptionHandle SubscribeLocale(LocaleListener listener);

    SettingsSnapshot CurrentSettings();
    SettingsSnapshot RefreshLaunchAtLogin();
    SettingsSnapshot UpdateSettings(SettingsPatch patch);
    ISettingsSubscriptionHandle SubscribeSettings(SettingsListener listener);
    NetworkInterfacesSnapshot CurrentNetworkInterfaces();
    INetworkInterfacesSubscriptionHandle SubscribeNetworkInterfaces(NetworkInterfacesListener listener);
    void NotifyNetworkChanged();
    void NotifySystemWake();
    NetworkProfileSnapshot CurrentNetworkProfile();
    INetworkProfileSubscriptionHandle SubscribeNetworkProfile(NetworkProfileListener listener);
    void RefreshNetworkProfile();
    void SetMainWindowVisible(bool visible);
    void ShowNetworkWarning();
    void DismissNetworkWarning();
    void OpenNetworkSettings();
    string[] DistinctPasteSources();
    string? ResolveSourceIconPath(string source);

    INotificationSubscriptionHandle SubscribeNotifications(NotificationListener listener);
    void SendNotification(string title, string? message, NotificationMessageType messageType, ulong? durationMs);

    DevicesSnapshot CurrentDevices();
    IDevicesSubscriptionHandle SubscribeDevices(DevicesListener listener);
    void RefreshAllDevices();
    void RefreshDevice(string appInstanceId);
    void RefreshNearbyDevices();
    void PairNearbyDevice(string appInstanceId);
    void BlockNearbyDevice(string appInstanceId);
    bool UnblockDevice(string appInstanceId);
    AddDeviceOutcome AddDeviceManually(string ip, ushort port);
    void UpdateDeviceNoteName(string appInstanceId, string noteName);
    void UpdateDeviceAllowSend(string appInstanceId, bool allowSend);
    void UpdateDeviceAllowReceive(string appInstanceId, bool allowReceive);
    void RemoveDevice(string appInstanceId);
    void ToVerifyDevice(string appInstanceId);
    void IgnoreVerifyDevice(string appInstanceId);

    PairingV3UiResult PairingV3Start(string peerAppInstanceId);
    PairingV3UiResult PairingV3SubmitPin(string sessionId, string pin);
    PairingV3UiResult PairingV3Recover(string sessionId);
    PairingV3UiResult PairingV3Restart(string sessionId, string peerAppInstanceId);
    bool PairingV3Cancel(string sessionId);
    bool PairingV3Reject(string sessionId);
    bool PairingV3Dismiss(string sessionId);
    void PairingV3OpenAcceptanceWindow();
    void PairingV3RenewAcceptanceWindow();
    void PairingV3CloseAcceptanceWindow();
    void PairingQrStart();
    void PairingQrStop();

    ShortcutKeyViewModel[] ShortcutKeyCatalog();
    ShortcutsSnapshot CurrentShortcuts();
    ShortcutUpdateResult UpdateShortcut(ShortcutAction action, int[] keyCodes);
    IShortcutsSubscriptionHandle SubscribeShortcuts(ShortcutsListener listener);
    PasteWriteOutcome? PrepareShortcutPaste(ShortcutPasteKind kind);

    StorageStatisticsViewModel GetStorageStatistics(bool taggedOnly);
    ulong ClearUntaggedPastes();
    string? ValidateLargeFileDestination(string path);
    string? CheckStorageMigrationPath(string path);
    void MigrateStorageAndShutdown(string targetPath);
    ExportResult ExportPastes(ExportRequest request, TransferProgressListener? listener);
    ImportResult ImportPastes(string archivePath, TransferProgressListener? listener);

    NotificationCenterSnapshot LoadSavedNotifications();
    NotificationCenterSnapshot CurrentSavedNotifications();
    bool SaveNotification(
        string titleKey,
        string? messageKey,
        NotificationMessageType messageType,
        string? onceKey,
        string[] messageArgs);
    NotificationCenterSnapshot ClearSavedNotifications();
    INotificationCenterSubscriptionHandle SubscribeSavedNotifications(NotificationCenterListener listener);

    SettingsSnapshot SeedChangelogVersionIfNeeded();
    ChangelogEntry[] LoadChangelogEntries();
    string PluginsDirectory();
    PluginListSnapshot CurrentPlugins();
    PluginListSnapshot ReloadPlugins();
    PluginListSnapshot SetPluginEnabled(string directoryPath, bool enabled, PluginEnableApproval? approval);
    IPluginsSubscriptionHandle SubscribePlugins(PluginsListener listener);
    PluginRunResult RunPluginOnPaste(string directoryPath, long pasteId, string? actionId);
    void OpenServicePluginSettings(string directoryPath);
    PluginListSnapshot RestartServicePlugin(string directoryPath);
    CrossMousePromoSnapshot CurrentCrossmousePromo();
    ICrossMousePromoSubscriptionHandle SubscribeCrossmousePromo(CrossMousePromoListener listener);
    CrossMousePromoSnapshot MarkCrossmousePluginsPageViewed();
    CrossMousePromoSnapshot DismissCrossmouseNotice();
    CrossMousePromoSnapshot CompleteCrossmouseNoticeAction();
    CrossMousePromoSnapshot DismissCrossmouseOwnedPrompt();
    OfficialPluginsSnapshot CurrentOfficialPlugins();
    IOfficialPluginsSubscriptionHandle SubscribeOfficialPlugins(OfficialPluginsListener listener);
    OfficialPluginsSnapshot RefreshOfficialPlugins(bool force);
    OfficialPluginInstallOutcome InstallOrUpdateOfficialPlugin(string pluginId);
    void CancelOfficialPluginInstall(string pluginId);
    PluginListSnapshot UninstallOfficialPlugin(string pluginId, string? expectedDirectory);
    long? ConsumeDroppedContent(DroppedPastePayload payload);

    AccountSnapshot CurrentAccount();
    IAccountSubscriptionHandle SubscribeAccount(AccountListener listener);
    EmailCodeStartOutcome AccountStartEmailCode(string email);
    ulong AccountBeginSignInAttempt();
    AccountActionOutcome AccountVerifyEmailCode(string email, string challengeId, string code, ulong attempt);
    void AccountCancelPendingSignIn();
    void AccountRefreshPage();
    void AccountResetPageState();
    AccountActionOutcome AccountRemoveDevice(string deviceId);
    void AccountSignOut();
    AccountActionOutcome AccountDelete();
    void AccountDismissRemovedNotice();
    void AccountCheckSessionIfDue();

    void ReleaseIdleMemory();
    void Shutdown();
}

/// <summary>
/// Production <see cref="ICrossPasteHost"/> backed by <c>crosspaste_ffi.dll</c>.
/// </summary>
public sealed class FfiCrossPasteHost : ICrossPasteHost
{
    private readonly AppHost _inner;

    public FfiCrossPasteHost(AppHost inner)
    {
        _inner = inner;
    }

    public static ICrossPasteHost Start() => new FfiCrossPasteHost(AppHost.Start());

    public string AppInstanceId() => _inner.AppInstanceId();
    public string AppVersion() => _inner.AppVersion();
    public bool IsFirstLaunch() => _inner.IsFirstLaunch();
    public SyncStatus SyncStatus() => _inner.SyncStatus();
    public bool IsRunning() => _inner.IsRunning();
    public uint SearchWindowHeight() => _inner.SearchWindowHeight();

    public HistorySnapshot QueryHistoryPage(HistoryQuery query) => _inner.QueryHistoryPage(query);

    public ISubscriptionHandle SubscribeHistory(HistoryQuery initialQuery, HistoryListener listener)
        => _inner.SubscribeHistory(initialQuery, listener);

    public SyncProgressSnapshot CurrentSyncProgress() => _inner.CurrentSyncProgress();

    public ISyncProgressSubscriptionHandle SubscribeSyncProgress(SyncProgressListener listener)
        => _inner.SubscribeSyncProgress(listener);

    public RelativeTime[] FormatRelativeTimes(long[] timestampsMs) => _inner.FormatRelativeTimes(timestampsMs);
    public PasteDetailViewModel GetPasteDetail(long pasteId) => _inner.GetPasteDetail(pasteId);
    public PasteEditSession LoadPasteForEdit(long pasteId) => _inner.LoadPasteForEdit(pasteId);
    public PasteEditOutcome UpdatePasteTextContent(long pasteId, string text, string originalContentHash)
        => _inner.UpdatePasteTextContent(pasteId, text, originalContentHash);
    public PasteEditOutcome UpdatePasteRichTextContent(long pasteId, RichTextDocument document, string originalContentHash)
        => _inner.UpdatePasteRichTextContent(pasteId, document, originalContentHash);
    public PasteEditOutcome UpdatePasteColor(long pasteId, int newColorArgb, int originalColorArgb)
        => _inner.UpdatePasteColor(pasteId, newColorArgb, originalColorArgb);
    public string PrepareRtfTempFile(long pasteId)
        => _inner.PrepareRtfTempFile(pasteId);
    public PasteWriteOutcome? RecordExtractedText(string text)
        => _inner.RecordExtractedText(text);
    public void UpdatePasteTitle(long pasteId, string title) => _inner.UpdatePasteTitle(pasteId, title);
    public void DeletePaste(long pasteId) => _inner.DeletePaste(pasteId);

    public PasteWriteOutcome CopyPaste(long pasteId, PasteWriteMode mode, bool updateCreateTime)
        => _inner.CopyPaste(pasteId, mode, updateCreateTime);

    public PasteWriteOutcome PasteSelected(long pasteId, PasteWriteMode mode)
        => _inner.PasteSelected(pasteId, mode);

    public PasteWriteOutcome CutPaste(long pasteId, long undoDelayMs)
        => _inner.CutPaste(pasteId, undoDelayMs);

    public void CancelCut(long pasteId) => _inner.CancelCut(pasteId);

    public PasteTagViewModel[] ListTags() => _inner.ListTags();
    public PasteTagViewModel CreateTag(string name, long color) => _inner.CreateTag(name, color);
    public void RenameTag(long tagId, string name) => _inner.RenameTag(tagId, name);
    public void UpdateTagColor(long tagId, long color) => _inner.UpdateTagColor(tagId, color);
    public void DeleteTag(long tagId) => _inner.DeleteTag(tagId);
    public void ReorderTags(long[] orderedIds) => _inner.ReorderTags(orderedIds);
    public long[] GetPasteTags(long pasteId) => _inner.GetPasteTags(pasteId);
    public long[] TogglePasteTag(long pasteId, long tagId) => _inner.TogglePasteTag(pasteId, tagId);

    public ConnectedDeviceViewModel[] ListConnectedDevices() => _inner.ListConnectedDevices();
    public void SyncPasteToDevice(long pasteId, string targetAppInstanceId)
        => _inner.SyncPasteToDevice(pasteId, targetAppInstanceId);

    public LocaleSnapshot CurrentLocale() => _inner.CurrentLocale();
    public LocaleSnapshot SetLocale(string locale) => _inner.SetLocale(locale);
    public LocaleInfo[] SupportedLocales() => _inner.SupportedLocales();
    public string Translate(string key, TextArg[] args) => _inner.Translate(key, args);

    public ILocaleSubscriptionHandle SubscribeLocale(LocaleListener listener)
        => _inner.SubscribeLocale(listener);

    public SettingsSnapshot CurrentSettings() => _inner.CurrentSettings();

    public SettingsSnapshot RefreshLaunchAtLogin() => _inner.RefreshLaunchAtLogin();

    public SettingsSnapshot UpdateSettings(SettingsPatch patch) => _inner.UpdateSettings(patch);

    public ISettingsSubscriptionHandle SubscribeSettings(SettingsListener listener)
        => _inner.SubscribeSettings(listener);

    public NetworkInterfacesSnapshot CurrentNetworkInterfaces() => _inner.CurrentNetworkInterfaces();

    public INetworkInterfacesSubscriptionHandle SubscribeNetworkInterfaces(NetworkInterfacesListener listener)
        => _inner.SubscribeNetworkInterfaces(listener);

    public void NotifyNetworkChanged() => _inner.NotifyNetworkChanged();

    public void NotifySystemWake() => _inner.NotifySystemWake();

    public NetworkProfileSnapshot CurrentNetworkProfile() => _inner.CurrentNetworkProfile();

    public INetworkProfileSubscriptionHandle SubscribeNetworkProfile(NetworkProfileListener listener)
        => _inner.SubscribeNetworkProfile(listener);

    public void RefreshNetworkProfile() => _inner.RefreshNetworkProfile();

    public void SetMainWindowVisible(bool visible) => _inner.SetMainWindowVisible(visible);

    public void ShowNetworkWarning() => _inner.ShowNetworkWarning();

    public void DismissNetworkWarning() => _inner.DismissNetworkWarning();

    public void OpenNetworkSettings() => _inner.OpenNetworkSettings();

    public string[] DistinctPasteSources() => _inner.DistinctPasteSources();

    public string? ResolveSourceIconPath(string source) => _inner.ResolveSourceIconPath(source);

    public INotificationSubscriptionHandle SubscribeNotifications(NotificationListener listener)
        => _inner.SubscribeNotifications(listener);

    public void SendNotification(
        string title,
        string? message,
        NotificationMessageType messageType,
        ulong? durationMs)
        => _inner.SendNotification(title, message, messageType, durationMs);

    public DevicesSnapshot CurrentDevices() => _inner.CurrentDevices();

    public IDevicesSubscriptionHandle SubscribeDevices(DevicesListener listener)
        => _inner.SubscribeDevices(listener);

    public void RefreshAllDevices() => _inner.RefreshAllDevices();
    public void RefreshDevice(string appInstanceId) => _inner.RefreshDevice(appInstanceId);
    public void RefreshNearbyDevices() => _inner.RefreshNearbyDevices();
    public void PairNearbyDevice(string appInstanceId) => _inner.PairNearbyDevice(appInstanceId);
    public void BlockNearbyDevice(string appInstanceId) => _inner.BlockNearbyDevice(appInstanceId);
    public bool UnblockDevice(string appInstanceId) => _inner.UnblockDevice(appInstanceId);
    public AddDeviceOutcome AddDeviceManually(string ip, ushort port) => _inner.AddDeviceManually(ip, port);
    public void UpdateDeviceNoteName(string appInstanceId, string noteName)
        => _inner.UpdateDeviceNoteName(appInstanceId, noteName);
    public void UpdateDeviceAllowSend(string appInstanceId, bool allowSend)
        => _inner.UpdateDeviceAllowSend(appInstanceId, allowSend);
    public void UpdateDeviceAllowReceive(string appInstanceId, bool allowReceive)
        => _inner.UpdateDeviceAllowReceive(appInstanceId, allowReceive);
    public void RemoveDevice(string appInstanceId) => _inner.RemoveDevice(appInstanceId);
    public void ToVerifyDevice(string appInstanceId) => _inner.ToVerifyDevice(appInstanceId);
    public void IgnoreVerifyDevice(string appInstanceId) => _inner.IgnoreVerifyDevice(appInstanceId);

    public PairingV3UiResult PairingV3Start(string peerAppInstanceId)
        => _inner.PairingV3Start(peerAppInstanceId);
    public PairingV3UiResult PairingV3SubmitPin(string sessionId, string pin)
        => _inner.PairingV3SubmitPin(sessionId, pin);
    public PairingV3UiResult PairingV3Recover(string sessionId)
        => _inner.PairingV3Recover(sessionId);
    public PairingV3UiResult PairingV3Restart(string sessionId, string peerAppInstanceId)
        => _inner.PairingV3Restart(sessionId, peerAppInstanceId);
    public bool PairingV3Cancel(string sessionId) => _inner.PairingV3Cancel(sessionId);
    public bool PairingV3Reject(string sessionId) => _inner.PairingV3Reject(sessionId);
    public bool PairingV3Dismiss(string sessionId) => _inner.PairingV3Dismiss(sessionId);
    public void PairingV3OpenAcceptanceWindow() => _inner.PairingV3OpenAcceptanceWindow();
    public void PairingV3RenewAcceptanceWindow() => _inner.PairingV3RenewAcceptanceWindow();
    public void PairingV3CloseAcceptanceWindow() => _inner.PairingV3CloseAcceptanceWindow();
    public void PairingQrStart() => _inner.PairingQrStart();
    public void PairingQrStop() => _inner.PairingQrStop();

    public ShortcutKeyViewModel[] ShortcutKeyCatalog() => _inner.ShortcutKeyCatalog();
    public ShortcutsSnapshot CurrentShortcuts() => _inner.CurrentShortcuts();
    public ShortcutUpdateResult UpdateShortcut(ShortcutAction action, int[] keyCodes)
        => _inner.UpdateShortcut(action, keyCodes);
    public IShortcutsSubscriptionHandle SubscribeShortcuts(ShortcutsListener listener)
        => _inner.SubscribeShortcuts(listener);
    public PasteWriteOutcome? PrepareShortcutPaste(ShortcutPasteKind kind)
        => _inner.PrepareShortcutPaste(kind);

    public StorageStatisticsViewModel GetStorageStatistics(bool taggedOnly)
        => _inner.GetStorageStatistics(taggedOnly);
    public ulong ClearUntaggedPastes() => _inner.ClearUntaggedPastes();
    public string? ValidateLargeFileDestination(string path)
        => _inner.ValidateLargeFileDestination(path);
    public string? CheckStorageMigrationPath(string path)
        => _inner.CheckStorageMigrationPath(path);
    public void MigrateStorageAndShutdown(string targetPath)
        => _inner.MigrateStorageAndShutdown(targetPath);
    public ExportResult ExportPastes(ExportRequest request, TransferProgressListener? listener)
        => _inner.ExportPastes(request, listener);
    public ImportResult ImportPastes(string archivePath, TransferProgressListener? listener)
        => _inner.ImportPastes(archivePath, listener);

    public NotificationCenterSnapshot LoadSavedNotifications() => _inner.LoadSavedNotifications();
    public NotificationCenterSnapshot CurrentSavedNotifications() => _inner.CurrentSavedNotifications();
    public bool SaveNotification(
        string titleKey,
        string? messageKey,
        NotificationMessageType messageType,
        string? onceKey,
        string[] messageArgs)
        => _inner.SaveNotification(titleKey, messageKey, messageType, onceKey, messageArgs);
    public NotificationCenterSnapshot ClearSavedNotifications() => _inner.ClearSavedNotifications();
    public INotificationCenterSubscriptionHandle SubscribeSavedNotifications(NotificationCenterListener listener)
        => _inner.SubscribeSavedNotifications(listener);

    public SettingsSnapshot SeedChangelogVersionIfNeeded() => _inner.SeedChangelogVersionIfNeeded();
    public ChangelogEntry[] LoadChangelogEntries() => _inner.LoadChangelogEntries();
    public string PluginsDirectory() => _inner.PluginsDirectory();
    public PluginListSnapshot CurrentPlugins() => _inner.CurrentPlugins();
    public PluginListSnapshot ReloadPlugins() => _inner.ReloadPlugins();
    public PluginListSnapshot SetPluginEnabled(string directoryPath, bool enabled, PluginEnableApproval? approval)
        => _inner.SetPluginEnabled(directoryPath, enabled, approval);
    public IPluginsSubscriptionHandle SubscribePlugins(PluginsListener listener)
        => _inner.SubscribePlugins(listener);
    public PluginRunResult RunPluginOnPaste(string directoryPath, long pasteId, string? actionId)
        => _inner.RunPluginOnPaste(directoryPath, pasteId, actionId);
    public void OpenServicePluginSettings(string directoryPath)
        => _inner.OpenServicePluginSettings(directoryPath);
    public PluginListSnapshot RestartServicePlugin(string directoryPath)
        => _inner.RestartServicePlugin(directoryPath);
    public CrossMousePromoSnapshot CurrentCrossmousePromo()
        => _inner.CurrentCrossmousePromo();
    public ICrossMousePromoSubscriptionHandle SubscribeCrossmousePromo(CrossMousePromoListener listener)
        => _inner.SubscribeCrossmousePromo(listener);
    public CrossMousePromoSnapshot MarkCrossmousePluginsPageViewed()
        => _inner.MarkCrossmousePluginsPageViewed();
    public CrossMousePromoSnapshot DismissCrossmouseNotice()
        => _inner.DismissCrossmouseNotice();
    public CrossMousePromoSnapshot CompleteCrossmouseNoticeAction()
        => _inner.CompleteCrossmouseNoticeAction();
    public CrossMousePromoSnapshot DismissCrossmouseOwnedPrompt()
        => _inner.DismissCrossmouseOwnedPrompt();
    public OfficialPluginsSnapshot CurrentOfficialPlugins()
        => _inner.CurrentOfficialPlugins();
    public IOfficialPluginsSubscriptionHandle SubscribeOfficialPlugins(OfficialPluginsListener listener)
        => _inner.SubscribeOfficialPlugins(listener);
    public OfficialPluginsSnapshot RefreshOfficialPlugins(bool force)
        => _inner.RefreshOfficialPlugins(force);
    public OfficialPluginInstallOutcome InstallOrUpdateOfficialPlugin(string pluginId)
        => _inner.InstallOrUpdateOfficialPlugin(pluginId);
    public void CancelOfficialPluginInstall(string pluginId)
        => _inner.CancelOfficialPluginInstall(pluginId);
    public PluginListSnapshot UninstallOfficialPlugin(string pluginId, string? expectedDirectory)
        => _inner.UninstallOfficialPlugin(pluginId, expectedDirectory);

    public long? ConsumeDroppedContent(DroppedPastePayload payload)
        => _inner.ConsumeDroppedContent(payload);

    public AccountSnapshot CurrentAccount() => _inner.CurrentAccount();
    public IAccountSubscriptionHandle SubscribeAccount(AccountListener listener)
        => _inner.SubscribeAccount(listener);
    public EmailCodeStartOutcome AccountStartEmailCode(string email)
        => _inner.AccountStartEmailCode(email);
    public ulong AccountBeginSignInAttempt()
        => _inner.AccountBeginSignInAttempt();
    public AccountActionOutcome AccountVerifyEmailCode(string email, string challengeId, string code, ulong attempt)
        => _inner.AccountVerifyEmailCode(email, challengeId, code, attempt);
    public void AccountCancelPendingSignIn() => _inner.AccountCancelPendingSignIn();
    public void AccountRefreshPage() => _inner.AccountRefreshPage();
    public void AccountResetPageState() => _inner.AccountResetPageState();
    public AccountActionOutcome AccountRemoveDevice(string deviceId)
        => _inner.AccountRemoveDevice(deviceId);
    public void AccountSignOut() => _inner.AccountSignOut();
    public AccountActionOutcome AccountDelete() => _inner.AccountDelete();
    public void AccountDismissRemovedNotice() => _inner.AccountDismissRemovedNotice();
    public void AccountCheckSessionIfDue() => _inner.AccountCheckSessionIfDue();

    public void ReleaseIdleMemory() => _inner.ReleaseIdleMemory();
    public void Shutdown() => _inner.Shutdown();
    public void Dispose() => _inner.Dispose();
}

public static class FfiErrorFormatter
{
    public static string Describe(CrossPasteException error) => error switch
    {
        CrossPasteException.AlreadyRunning ar when !string.IsNullOrEmpty(ar.runningPid)
            => $"Another CrossPaste instance is already running (PID {ar.runningPid}).",
        CrossPasteException.AlreadyRunning
            => "Another CrossPaste instance is already running.",
        CrossPasteException.StartupFailed sf
            => $"CrossPaste failed to start: {sf.message}",
        CrossPasteException.HostStopped
            => "CrossPaste host is stopped.",
        CrossPasteException.Database db
            => $"Database error: {db.message}",
        CrossPasteException.PasteNotFound nf
            => $"Paste item {nf.pasteId} was not found.",
        CrossPasteException.TagNotFound tnf
            => $"Tag {tnf.tagId} was not found.",
        CrossPasteException.InvalidInput inv
            => inv.message,
        CrossPasteException.PasteboardUnavailable
            => "System clipboard backend is not yet available on this platform.",
        CrossPasteException.ClipboardWriteFailed wf
            => $"Failed to write to clipboard: {wf.message}",
        CrossPasteException.SyncFailed sync
            => $"Sync failed: {sync.message}",
        _ => error.Message
    };
}
