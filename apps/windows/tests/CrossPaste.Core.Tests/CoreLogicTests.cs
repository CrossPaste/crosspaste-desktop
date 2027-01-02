using System.Collections.Concurrent;
using CrossPaste.FFI;
using Xunit;

namespace CrossPaste.Core.Tests;

internal sealed class ManualUiDispatcher : IUiDispatcher
{
    private readonly ConcurrentQueue<Action> _queue = new();

    public int PendingCount => _queue.Count;

    public bool TryEnqueue(Action action)
    {
        _queue.Enqueue(action);
        return true;
    }

    public int DrainAll()
    {
        var count = 0;
        while (_queue.TryDequeue(out var action))
        {
            action();
            count++;
        }
        return count;
    }
}

internal sealed class FakeSubscriptionHandle : ISubscriptionHandle
{
    public List<HistoryQuery> Queries { get; } = new();
    public bool Cancelled { get; private set; }

    public void Cancel() => Cancelled = true;
    public bool IsCancelled() => Cancelled;
    public void SetQuery(HistoryQuery query) => Queries.Add(query);
}

internal sealed class FakeLocaleSubscriptionHandle : ILocaleSubscriptionHandle
{
    public bool Cancelled { get; private set; }
    public void Cancel() => Cancelled = true;
    public bool IsCancelled() => Cancelled;
}

internal sealed class FakeSettingsSubscriptionHandle : ISettingsSubscriptionHandle
{
    public bool Cancelled { get; private set; }
    public void Cancel() => Cancelled = true;
}

internal sealed class FakeNotificationSubscriptionHandle : INotificationSubscriptionHandle
{
    public bool Cancelled { get; private set; }
    public void Cancel() => Cancelled = true;
}

internal sealed class FakeNotificationCenterSubscriptionHandle : INotificationCenterSubscriptionHandle
{
    public bool Cancelled { get; private set; }
    public void Cancel() => Cancelled = true;
}

internal sealed class FakePluginsSubscriptionHandle : IPluginsSubscriptionHandle
{
    public bool Cancelled { get; private set; }
    public void Cancel() => Cancelled = true;
}

internal sealed class FakeCrossMousePromoSubscriptionHandle : ICrossMousePromoSubscriptionHandle
{
    public bool Cancelled { get; private set; }
    public void Cancel() => Cancelled = true;
    public bool IsCancelled() => Cancelled;
}

internal sealed class FakeOfficialPluginsSubscriptionHandle : IOfficialPluginsSubscriptionHandle
{
    public bool Cancelled { get; private set; }
    public void Cancel() => Cancelled = true;
    public bool IsCancelled() => Cancelled;
}

internal sealed class FakeAccountSubscriptionHandle : IAccountSubscriptionHandle
{
    public bool Cancelled { get; private set; }
    public void Cancel() => Cancelled = true;
    public bool IsCancelled() => Cancelled;
}

internal sealed class FakeDevicesSubscriptionHandle : IDevicesSubscriptionHandle
{
    public bool Cancelled { get; private set; }
    public void Cancel() => Cancelled = true;
}

internal sealed class FakeSyncProgressSubscriptionHandle : ISyncProgressSubscriptionHandle
{
    public bool Cancelled { get; private set; }
    public void Cancel() => Cancelled = true;
    public bool IsCancelled() => Cancelled;
}

internal sealed class FakeNetworkInterfacesSubscriptionHandle : INetworkInterfacesSubscriptionHandle, IDisposable
{
    public bool Cancelled { get; private set; }
    public bool Disposed { get; private set; }
    public void Cancel() => Cancelled = true;
    public void Dispose() => Disposed = true;
}

internal sealed class FakeNetworkProfileSubscriptionHandle : INetworkProfileSubscriptionHandle, IDisposable
{
    public bool Cancelled { get; private set; }
    public bool Disposed { get; private set; }
    public void Cancel() => Cancelled = true;
    public void Dispose() => Disposed = true;
}

internal sealed class FakeHost : ICrossPasteHost
{
    public string InstanceId { get; set; } = "win-proto-instance-001";
    public string Version { get; set; } = "3.0.0";
    public bool FirstLaunch { get; set; } = false;
    public uint WindowHeight { get; set; } = 332;
    public SyncStatus CurrentSyncStatus { get; set; } = new SyncStatus.Running(Port: 14567);
    public bool Running { get; set; } = true;
    private int _releaseIdleMemoryCount;
    public int ReleaseIdleMemoryCount => Volatile.Read(ref _releaseIdleMemoryCount);
    public Action? OnReleaseIdleMemory { get; set; }
    public int ShutdownCount { get; private set; }
    public int DisposeCount { get; private set; }
    public Action? OnShutdown { get; set; }
    public Action? OnDispose { get; set; }
    public Func<long, PasteDetailViewModel>? OnGetPasteDetail { get; set; }

    public List<PasteTagViewModel> StoredTags { get; } = new();
    public Dictionary<long, HashSet<long>> PasteTags { get; } = new();
    public List<ConnectedDeviceViewModel> ConnectedDevices { get; } = new();
    public List<long> DeletedPasteIds { get; } = new();
    public List<long> CancelledCutIds { get; } = new();

    public LocaleSnapshot ActiveLocale { get; set; } = new("en", "en", "English", LayoutDirection.LeftToRight, 1);
    public LocaleInfo[] Locales { get; set; } =
    [
        new LocaleInfo("en", "en", "English", LayoutDirection.LeftToRight),
        new LocaleInfo("zh", "zh", "中文", LayoutDirection.LeftToRight),
        new LocaleInfo("fa", "fa", "فارسی", LayoutDirection.RightToLeft),
    ];

    public HistoryListener? LastListener { get; private set; }
    public LocaleListener? LastLocaleListener { get; private set; }
    public SettingsListener? LastSettingsListener { get; private set; }
    public NetworkInterfacesListener? LastNetworkInterfacesListener { get; private set; }
    public NetworkProfileListener? LastNetworkProfileListener { get; private set; }
    public NotificationListener? LastNotificationListener { get; private set; }
    public DevicesListener? LastDevicesListener { get; private set; }
    public SyncProgressListener? LastSyncProgressListener { get; private set; }
    public FakeSubscriptionHandle? LastSubscription { get; private set; }
    public FakeSettingsSubscriptionHandle? LastSettingsSubscription { get; private set; }
    public FakeNetworkInterfacesSubscriptionHandle? LastNetworkInterfacesSubscription { get; private set; }
    public FakeNetworkProfileSubscriptionHandle? LastNetworkProfileSubscription { get; private set; }
    public NetworkInterfacesSnapshot StoredNetworkInterfaces { get; set; } = new(0, Array.Empty<NetworkInterfaceViewModel>());
    public NetworkProfileSnapshot StoredNetworkProfile { get; set; } = NetworkProfileStore.DefaultSnapshot();
    public int NotifyNetworkChangedCount { get; private set; }
    public int NotifySystemWakeCount { get; private set; }
    public List<string> RecordedNetworkProfileCommands { get; } = new();
    public List<bool> RecordedMainWindowVisibility { get; } = new();
    public List<DroppedPastePayload> ConsumedDroppedPayloads { get; } = new();
    public Func<DroppedPastePayload, long?>? OnConsumeDroppedContent { get; set; }
    public FakeNotificationSubscriptionHandle? LastNotificationSubscription { get; private set; }
    public FakeDevicesSubscriptionHandle? LastDevicesSubscription { get; private set; }
    public FakeSyncProgressSubscriptionHandle? LastSyncProgressSubscription { get; private set; }
    public SyncProgressSnapshot StoredSyncProgress { get; set; } = new(0, Array.Empty<PasteSyncProgressItem>());
    public DevicesSnapshot? StoredDevicesSnapshot { get; set; }
    public ConcurrentQueue<string> RecordedDeviceCommands { get; } = new();
    public ConcurrentQueue<string> DismissedPairingSessionIds { get; } = new();
    public Func<string, ushort, AddDeviceOutcome>? OnAddDeviceManually { get; set; }
    public Func<string, PairingV3UiResult>? OnPairingV3Start { get; set; }
    public Func<string, string, PairingV3UiResult>? OnPairingV3SubmitPin { get; set; }
    public Func<string, PairingV3UiResult>? OnPairingV3Recover { get; set; }
    public Func<string, string, PairingV3UiResult>? OnPairingV3Restart { get; set; }
    public SettingsSnapshot? StoredSettings { get; set; }
    public List<SettingsPatch> AppliedPatches { get; } = new();
    public List<string> DistinctSources { get; } = new();
    public Dictionary<string, string> SourceIconPaths { get; } = new();
    public List<NearbyDeviceViewModel> BlockedDevicesList { get; } = new();
    public List<string> UnblockedDeviceIds { get; } = new();
    public List<UiNotification> SentNotifications { get; } = new();
    public List<(long PasteId, string Title)> UpdatedPasteTitles { get; } = new();
    public Func<HistoryQuery, HistorySnapshot>? OnQueryPage { get; set; }
    public Func<HistoryQuery, HistoryListener, ISubscriptionHandle>? OnSubscribeHistory { get; set; }
    public Func<long, PasteWriteMode, PasteWriteOutcome>? OnPasteSelected { get; set; }
    public Func<long, PasteEditSession>? OnLoadPasteForEdit { get; set; }
    public Func<long, string, string, PasteEditOutcome>? OnUpdatePasteTextContent { get; set; }
    public Func<long, RichTextDocument, string, PasteEditOutcome>? OnUpdatePasteRichTextContent { get; set; }
    public Func<long, int, int, PasteEditOutcome>? OnUpdatePasteColor { get; set; }
    public Func<long, string>? OnPrepareRtfTempFile { get; set; }
    public Func<PasteTagViewModel[]>? OnListTags { get; set; }
    public Action<long[]>? OnReorderTags { get; set; }

    public string AppInstanceId() => InstanceId;
    public string AppVersion() => Version;
    public bool IsFirstLaunch() => FirstLaunch;
    public SyncStatus SyncStatus() => CurrentSyncStatus;
    public bool IsRunning() => Running;
    public uint SearchWindowHeight() => WindowHeight;

    public HistorySnapshot QueryHistoryPage(HistoryQuery query)
    {
        if (OnQueryPage is not null)
        {
            return OnQueryPage(query);
        }
        return new HistorySnapshot(1, query.Generation, Array.Empty<PasteCardViewModel>(), null, false);
    }

    public ISubscriptionHandle SubscribeHistory(HistoryQuery initialQuery, HistoryListener listener)
    {
        LastListener = listener;
        if (OnSubscribeHistory is not null)
        {
            return OnSubscribeHistory(initialQuery, listener);
        }
        var handle = new FakeSubscriptionHandle();
        handle.Queries.Add(initialQuery);
        LastSubscription = handle;
        return handle;
    }

    public SyncProgressSnapshot CurrentSyncProgress() => StoredSyncProgress;

    public ISyncProgressSubscriptionHandle SubscribeSyncProgress(SyncProgressListener listener)
    {
        LastSyncProgressListener = listener;
        var handle = new FakeSyncProgressSubscriptionHandle();
        LastSyncProgressSubscription = handle;
        return handle;
    }

    public RelativeTime[] FormatRelativeTimes(long[] timestampsMs) =>
        timestampsMs.Select(_ => new RelativeTime(1, RelativeTimeUnit.Now, "Just now")).ToArray();

    public PasteDetailViewModel GetPasteDetail(long pasteId)
    {
        if (OnGetPasteDetail is not null)
        {
            return OnGetPasteDetail(pasteId);
        }
        return new(
            Id: pasteId,
            CreatedAtMs: 1000,
            Kind: PasteKind.Text,
            Title: null,
            SourceApp: "Notepad",
            SourceIconPath: null,
            FullText: $"Full text {pasteId}",
            Html: null,
            Rtf: null,
            Url: null,
            UrlTitle: null,
            ColorArgb: null,
            ImagePath: null,
            ImageWidth: null,
            ImageHeight: null,
            FilePaths: Array.Empty<string>(),
            SizeBytes: 12,
            Favorite: false,
            IsRemote: false,
            TagIds: Array.Empty<long>());
    }

    public PasteEditSession LoadPasteForEdit(long pasteId)
    {
        if (OnLoadPasteForEdit is not null)
        {
            return OnLoadPasteForEdit(pasteId);
        }
        return new PasteEditSession(
            PasteId: pasteId,
            Kind: PasteKind.Text,
            OriginalContentHash: $"hash-{pasteId}",
            Text: $"Full text {pasteId}",
            RichDocument: null,
            HtmlBackgroundArgb: null);
    }

    public PasteEditOutcome UpdatePasteTextContent(long pasteId, string text, string originalContentHash)
    {
        if (OnUpdatePasteTextContent is not null)
        {
            return OnUpdatePasteTextContent(pasteId, text, originalContentHash);
        }
        return new PasteEditOutcome.Updated();
    }

    public PasteEditOutcome UpdatePasteRichTextContent(long pasteId, RichTextDocument document, string originalContentHash)
    {
        if (OnUpdatePasteRichTextContent is not null)
        {
            return OnUpdatePasteRichTextContent(pasteId, document, originalContentHash);
        }
        return new PasteEditOutcome.Updated();
    }

    public PasteEditOutcome UpdatePasteColor(long pasteId, int newColorArgb, int originalColorArgb)
    {
        if (OnUpdatePasteColor is not null)
        {
            return OnUpdatePasteColor(pasteId, newColorArgb, originalColorArgb);
        }
        return new PasteEditOutcome.Updated();
    }

    public string PrepareRtfTempFile(long pasteId)
    {
        if (OnPrepareRtfTempFile is not null)
        {
            return OnPrepareRtfTempFile(pasteId);
        }
        return $@"C:\Temp\{pasteId}.rtf";
    }

    public Func<string, PasteWriteOutcome?>? OnRecordExtractedText { get; set; }
    public List<string> RecordedExtractedTexts { get; } = new();

    public PasteWriteOutcome? RecordExtractedText(string text)
    {
        RecordedExtractedTexts.Add(text);
        if (OnRecordExtractedText is not null)
        {
            return OnRecordExtractedText(text);
        }
        return string.IsNullOrWhiteSpace(text)
            ? null
            : new PasteWriteOutcome(PasteId: 99, WrittenToClipboard: true, ReadyToPaste: true);
    }

    public void UpdatePasteTitle(long pasteId, string title) => UpdatedPasteTitles.Add((pasteId, title));
    public void DeletePaste(long pasteId) => DeletedPasteIds.Add(pasteId);

    public List<(long PasteId, PasteWriteMode Mode, bool UpdateCreateTime)> CopyPasteCalls { get; } = [];

    public PasteWriteOutcome CopyPaste(long pasteId, PasteWriteMode mode, bool updateCreateTime)
    {
        lock (CopyPasteCalls)
        {
            CopyPasteCalls.Add((pasteId, mode, updateCreateTime));
        }
        if (updateCreateTime)
        {
            return PasteSelected(pasteId, mode);
        }
        return new(pasteId, WrittenToClipboard: true, ReadyToPaste: false);
    }

    public PasteWriteOutcome PasteSelected(long pasteId, PasteWriteMode mode)
    {
        if (OnPasteSelected is not null)
        {
            return OnPasteSelected(pasteId, mode);
        }
        return new PasteWriteOutcome(pasteId, WrittenToClipboard: true, ReadyToPaste: true);
    }

    public PasteWriteOutcome CutPaste(long pasteId, long undoDelayMs) =>
        new(pasteId, WrittenToClipboard: true, ReadyToPaste: false);

    public void CancelCut(long pasteId) => CancelledCutIds.Add(pasteId);

    public PasteTagViewModel[] ListTags() => OnListTags is not null ? OnListTags() : StoredTags.ToArray();

    public PasteTagViewModel CreateTag(string name, long color)
    {
        var nextId = StoredTags.Count == 0 ? 1L : StoredTags.Max(t => t.Id) + 1;
        var nextOrder = StoredTags.Count == 0 ? 1L : StoredTags.Max(t => t.SortOrder) + 1;
        var tag = new PasteTagViewModel(nextId, name, color, nextOrder);
        StoredTags.Add(tag);
        return tag;
    }

    public void RenameTag(long tagId, string name)
    {
        var idx = StoredTags.FindIndex(t => t.Id == tagId);
        if (idx >= 0)
        {
            StoredTags[idx] = StoredTags[idx] with { Name = name };
        }
    }

    public void UpdateTagColor(long tagId, long color)
    {
        var idx = StoredTags.FindIndex(t => t.Id == tagId);
        if (idx >= 0)
        {
            StoredTags[idx] = StoredTags[idx] with { Color = color };
        }
    }

    public void DeleteTag(long tagId) => StoredTags.RemoveAll(t => t.Id == tagId);

    public void ReorderTags(long[] orderedIds)
    {
        OnReorderTags?.Invoke(orderedIds);
        var byId = StoredTags.ToDictionary(t => t.Id);
        StoredTags.Clear();
        for (var i = 0; i < orderedIds.Length; i++)
        {
            if (byId.TryGetValue(orderedIds[i], out var tag))
            {
                StoredTags.Add(tag with { SortOrder = i + 1 });
            }
        }
    }

    public long[] GetPasteTags(long pasteId) =>
        PasteTags.TryGetValue(pasteId, out var set) ? set.ToArray() : Array.Empty<long>();

    public Func<long, long, long[]>? OnTogglePasteTag { get; set; }

    public long[] TogglePasteTag(long pasteId, long tagId)
    {
        if (OnTogglePasteTag is not null)
        {
            return OnTogglePasteTag(pasteId, tagId);
        }

        if (!PasteTags.TryGetValue(pasteId, out var set))
        {
            set = new HashSet<long>();
            PasteTags[pasteId] = set;
        }
        if (!set.Remove(tagId))
        {
            set.Add(tagId);
        }
        return set.ToArray();
    }

    public ConnectedDeviceViewModel[] ListConnectedDevices() => ConnectedDevices.ToArray();
    public void SyncPasteToDevice(long pasteId, string targetAppInstanceId) { }

    public LocaleSnapshot CurrentLocale() => ActiveLocale;

    public LocaleSnapshot SetLocale(string locale)
    {
        var matched = Locales.First(l => l.Code == locale || l.LegacyCode == locale);
        ActiveLocale = new LocaleSnapshot(matched.Code, matched.LegacyCode, matched.DisplayName, matched.LayoutDirection, ActiveLocale.Revision + 1);
        return ActiveLocale;
    }

    public LocaleInfo[] SupportedLocales() => Locales;
    public string Translate(string key, TextArg[] args) => $"{ActiveLocale.Locale}:{key}";

    public ILocaleSubscriptionHandle SubscribeLocale(LocaleListener listener)
    {
        LastLocaleListener = listener;
        return new FakeLocaleSubscriptionHandle();
    }

    public SettingsSnapshot RefreshLaunchAtLogin() => CurrentSettings();

    public SettingsSnapshot CurrentSettings()
    {
        if (StoredSettings is not null)
        {
            return StoredSettings;
        }

        StoredSettings = SettingsStore.DefaultSnapshot(Version) with
        {
            Revision = 1,
            LanguageCode = ActiveLocale.Locale,
            EnableAutoStartUp = false,
            SearchWindowHeight = WindowHeight,
            PastePrimaryTypeOnly = false,
            EnableSoundEffect = false,
            MaxNonFilePasteSizeMib = 10,
            MaxBackupFileSizeMib = 50,
            Port = 14567,
            EnableEncryptSync = true,
            EnableClipboardRelay = true,
            MaxSyncFileSizeMib = 50,
            EnableExpirationCleanup = false,
            ImageCleanTimeIndex = 0,
            FileCleanTimeIndex = 0,
            EnableThresholdCleanup = false,
            MaxStorageMib = 1024,
            CleanupPercentage = 80,
            ShowTutorial = false,
            LastSeenChangelogVersion = Version,
        };
        return StoredSettings;
    }

    public SettingsSnapshot UpdateSettings(SettingsPatch patch)
    {
        AppliedPatches.Add(patch);
        if (OnUpdateSettings is not null)
        {
            var custom = OnUpdateSettings(patch);
            StoredSettings = custom;
            return custom;
        }
        var current = CurrentSettings();
        var next = current with
        {
            Revision = current.Revision + 1,
            Font = patch.Font ?? current.Font,
            ThemeMode = patch.ThemeMode ?? current.ThemeMode,
            EnableAutoStartUp = patch.EnableAutoStartUp ?? current.EnableAutoStartUp,
            AutoDownloadUpdate = patch.AutoDownloadUpdate ?? current.AutoDownloadUpdate,
            EnableDebugMode = patch.EnableDebugMode ?? current.EnableDebugMode,
            SearchWindowHeight = patch.SearchWindowHeight ?? current.SearchWindowHeight,
            EnableSearchWindowAnimation = patch.EnableSearchWindowAnimation ?? current.EnableSearchWindowAnimation,
            SearchWindowCoverTaskbar = patch.SearchWindowCoverTaskbar ?? current.SearchWindowCoverTaskbar,
            ShowDockIcon = patch.ShowDockIcon ?? current.ShowDockIcon,
            ShowPastePanelButton = patch.ShowPastePanelButton ?? current.ShowPastePanelButton,
            PastePanelButtonSize = patch.PastePanelButtonSize ?? current.PastePanelButtonSize,
            EnablePasteboardListening = patch.EnablePasteboardListening ?? current.EnablePasteboardListening,
            PastePrimaryTypeOnly = patch.PastePrimaryTypeOnly ?? current.PastePrimaryTypeOnly,
            LegacySoftwareCompatibility = patch.LegacySoftwareCompatibility ?? current.LegacySoftwareCompatibility,
            EnableUrlPreview = patch.EnableUrlPreview ?? current.EnableUrlPreview,
            EnableSoundEffect = patch.EnableSoundEffect ?? current.EnableSoundEffect,
            SourceExclusions = patch.SourceExclusions ?? current.SourceExclusions,
            SourceExclusionPatterns = patch.SourceExclusionPatterns ?? current.SourceExclusionPatterns,
            EnableRecordText = patch.EnableRecordText ?? current.EnableRecordText,
            EnableRecordUrl = patch.EnableRecordUrl ?? current.EnableRecordUrl,
            EnableRecordHtml = patch.EnableRecordHtml ?? current.EnableRecordHtml,
            EnableRecordRtf = patch.EnableRecordRtf ?? current.EnableRecordRtf,
            EnableRecordImage = patch.EnableRecordImage ?? current.EnableRecordImage,
            EnableRecordFile = patch.EnableRecordFile ?? current.EnableRecordFile,
            EnableRecordColor = patch.EnableRecordColor ?? current.EnableRecordColor,
            MaxNonFilePasteSizeMib = patch.MaxNonFilePasteSizeMib ?? current.MaxNonFilePasteSizeMib,
            MaxBackupFileSizeMib = patch.MaxBackupFileSizeMib ?? current.MaxBackupFileSizeMib,
            LargeFileDestinationPath = patch.LargeFileDestinationPath ?? current.LargeFileDestinationPath,
            Port = patch.Port ?? current.Port,
            EnableDiscovery = patch.EnableDiscovery ?? current.EnableDiscovery,
            UseNetworkInterfaces = patch.UseNetworkInterfaces ?? current.UseNetworkInterfaces,
            EnableEncryptSync = patch.EnableEncryptSync ?? current.EnableEncryptSync,
            EnableClipboardRelay = patch.EnableClipboardRelay ?? current.EnableClipboardRelay,
            EnableAutoPastePull = patch.EnableAutoPastePull ?? current.EnableAutoPastePull,
            EnableAutoPullWriteClipboard = patch.EnableAutoPullWriteClipboard ?? current.EnableAutoPullWriteClipboard,
            EnableRemoteShowPairingCode = patch.EnableRemoteShowPairingCode ?? current.EnableRemoteShowPairingCode,
            EnableSyncText = patch.EnableSyncText ?? current.EnableSyncText,
            EnableSyncUrl = patch.EnableSyncUrl ?? current.EnableSyncUrl,
            EnableSyncHtml = patch.EnableSyncHtml ?? current.EnableSyncHtml,
            EnableSyncRtf = patch.EnableSyncRtf ?? current.EnableSyncRtf,
            EnableSyncImage = patch.EnableSyncImage ?? current.EnableSyncImage,
            EnableSyncFile = patch.EnableSyncFile ?? current.EnableSyncFile,
            EnableSyncColor = patch.EnableSyncColor ?? current.EnableSyncColor,
            EnabledSyncFileSizeLimit = patch.EnabledSyncFileSizeLimit ?? current.EnabledSyncFileSizeLimit,
            MaxSyncFileSizeMib = patch.MaxSyncFileSizeMib ?? current.MaxSyncFileSizeMib,
            EnableExpirationCleanup = patch.EnableExpirationCleanup ?? current.EnableExpirationCleanup,
            ImageCleanTimeIndex = patch.ImageCleanTimeIndex ?? current.ImageCleanTimeIndex,
            FileCleanTimeIndex = patch.FileCleanTimeIndex ?? current.FileCleanTimeIndex,
            TextRetentionMinutes = patch.TextRetentionMinutes ?? current.TextRetentionMinutes,
            ClearSystemClipboardOnExpire = patch.ClearSystemClipboardOnExpire ?? current.ClearSystemClipboardOnExpire,
            EnableThresholdCleanup = patch.EnableThresholdCleanup ?? current.EnableThresholdCleanup,
            MaxStorageMib = patch.MaxStorageMib ?? current.MaxStorageMib,
            CleanupPercentage = patch.CleanupPercentage ?? current.CleanupPercentage,
            ShowTutorial = patch.ShowTutorial ?? current.ShowTutorial,
            LastSeenChangelogVersion = patch.LastSeenChangelogVersion ?? current.LastSeenChangelogVersion,
            OcrLanguage = patch.OcrLanguage ?? current.OcrLanguage,
            UseManualProxy = patch.UseManualProxy ?? current.UseManualProxy,
            ProxyType = patch.ProxyType ?? current.ProxyType,
            ProxyHost = patch.ProxyHost ?? current.ProxyHost,
            ProxyPort = patch.ProxyPort ?? current.ProxyPort,
            ShowGrantAccessibility = patch.ShowGrantAccessibility ?? current.ShowGrantAccessibility,
            ShowInstallCliPrompt = patch.ShowInstallCliPrompt ?? current.ShowInstallCliPrompt,
            EnableMcpServer = patch.EnableMcpServer ?? current.EnableMcpServer,
            McpServerPort = patch.McpServerPort ?? current.McpServerPort,
        };
        StoredSettings = next;
        return next;
    }

    public ISettingsSubscriptionHandle SubscribeSettings(SettingsListener listener)
    {
        LastSettingsListener = listener;
        var handle = new FakeSettingsSubscriptionHandle();
        LastSettingsSubscription = handle;
        return handle;
    }

    public NetworkInterfacesSnapshot CurrentNetworkInterfaces() => StoredNetworkInterfaces;

    public INetworkInterfacesSubscriptionHandle SubscribeNetworkInterfaces(NetworkInterfacesListener listener)
    {
        LastNetworkInterfacesListener = listener;
        var handle = new FakeNetworkInterfacesSubscriptionHandle();
        LastNetworkInterfacesSubscription = handle;
        return handle;
    }

    public void NotifyNetworkChanged() => NotifyNetworkChangedCount++;

    public void NotifySystemWake() => NotifySystemWakeCount++;

    public NetworkProfileSnapshot CurrentNetworkProfile() => StoredNetworkProfile;

    public INetworkProfileSubscriptionHandle SubscribeNetworkProfile(NetworkProfileListener listener)
    {
        LastNetworkProfileListener = listener;
        var handle = new FakeNetworkProfileSubscriptionHandle();
        LastNetworkProfileSubscription = handle;
        return handle;
    }

    public void RefreshNetworkProfile() => RecordedNetworkProfileCommands.Add("refresh");

    public void SetMainWindowVisible(bool visible) => RecordedMainWindowVisibility.Add(visible);

    public void ShowNetworkWarning() => RecordedNetworkProfileCommands.Add("show");

    public void DismissNetworkWarning() => RecordedNetworkProfileCommands.Add("dismiss");

    public void OpenNetworkSettings() => RecordedNetworkProfileCommands.Add("open_settings");

    public string[] DistinctPasteSources() => DistinctSources.ToArray();

    public string? ResolveSourceIconPath(string source) =>
        SourceIconPaths.TryGetValue(source, out var path) ? path : null;

    public INotificationSubscriptionHandle SubscribeNotifications(NotificationListener listener)
    {
        LastNotificationListener = listener;
        var handle = new FakeNotificationSubscriptionHandle();
        LastNotificationSubscription = handle;
        return handle;
    }

    public void SendNotification(string title, string? message, NotificationMessageType messageType, ulong? durationMs)
    {
        SentNotifications.Add(new UiNotification((ulong)(SentNotifications.Count + 1), title, message, messageType, durationMs));
    }

    public DevicesSnapshot CurrentDevices() => StoredDevicesSnapshot ?? new(
        Revision: 1,
        LocalDevice: new LocalDeviceViewModel(
            AppInstanceId: InstanceId,
            DeviceName: "Win-Dev",
            UserName: "dev",
            AppVersion: Version,
            DeviceId: "win-dev-id",
            PlatformKind: DevicePlatformKind.Windows,
            PlatformDisplayName: "Windows",
            PlatformVersion: "11",
            Arch: "x86_64",
            Port: 14567),
        OnlineDevices: Array.Empty<DeviceUiModel>(),
        OfflineDevices: Array.Empty<DeviceUiModel>(),
        NearbyDevices: Array.Empty<NearbyDeviceViewModel>(),
        BlockedDevices: BlockedDevicesList.ToArray(),
        SearchingNearby: false,
        UnverifiedDevice: null,
        PairingSessions: Array.Empty<PairingSessionViewModel>(),
        AcceptanceOpenUntil: 0,
        AcceptanceLocked: false,
        ShowPairingCodeSeq: 0,
        QrCodePayload: null,
        QrCodeExpiresAt: 0);

    public IDevicesSubscriptionHandle SubscribeDevices(DevicesListener listener)
    {
        LastDevicesListener = listener;
        var handle = new FakeDevicesSubscriptionHandle();
        LastDevicesSubscription = handle;
        return handle;
    }

    public void RefreshAllDevices() => RecordedDeviceCommands.Enqueue("refresh_all");
    public void RefreshDevice(string appInstanceId) => RecordedDeviceCommands.Enqueue($"refresh:{appInstanceId}");
    public void RefreshNearbyDevices() => RecordedDeviceCommands.Enqueue("refresh_nearby");
    public void PairNearbyDevice(string appInstanceId) => RecordedDeviceCommands.Enqueue($"pair_nearby:{appInstanceId}");
    public void BlockNearbyDevice(string appInstanceId) => RecordedDeviceCommands.Enqueue($"block_nearby:{appInstanceId}");

    public bool UnblockDevice(string appInstanceId)
    {
        UnblockedDeviceIds.Add(appInstanceId);
        RecordedDeviceCommands.Enqueue($"unblock:{appInstanceId}");
        return BlockedDevicesList.RemoveAll(d => d.AppInstanceId == appInstanceId) > 0;
    }

    public AddDeviceOutcome AddDeviceManually(string ip, ushort port)
    {
        RecordedDeviceCommands.Enqueue($"add:{ip}:{port}");
        return OnAddDeviceManually?.Invoke(ip, port) ?? AddDeviceOutcome.Added;
    }

    public void UpdateDeviceNoteName(string appInstanceId, string noteName)
        => RecordedDeviceCommands.Enqueue($"note:{appInstanceId}:{noteName}");

    public void UpdateDeviceAllowSend(string appInstanceId, bool allowSend)
        => RecordedDeviceCommands.Enqueue($"allow_send:{appInstanceId}:{allowSend}");

    public void UpdateDeviceAllowReceive(string appInstanceId, bool allowReceive)
        => RecordedDeviceCommands.Enqueue($"allow_receive:{appInstanceId}:{allowReceive}");

    public void RemoveDevice(string appInstanceId) => RecordedDeviceCommands.Enqueue($"remove:{appInstanceId}");
    public void ToVerifyDevice(string appInstanceId) => RecordedDeviceCommands.Enqueue($"to_verify:{appInstanceId}");
    public void IgnoreVerifyDevice(string appInstanceId) => RecordedDeviceCommands.Enqueue($"ignore_verify:{appInstanceId}");

    public PairingV3UiResult PairingV3Start(string peerAppInstanceId)
    {
        RecordedDeviceCommands.Enqueue($"v3_start:{peerAppInstanceId}");
        return OnPairingV3Start?.Invoke(peerAppInstanceId)
            ?? new PairingV3UiResult.SessionReady("sess-1", 1, 30_000, "AB12 CD34");
    }

    public PairingV3UiResult PairingV3SubmitPin(string sessionId, string pin)
    {
        RecordedDeviceCommands.Enqueue($"v3_pin:{sessionId}:{pin}");
        return OnPairingV3SubmitPin?.Invoke(sessionId, pin) ?? new PairingV3UiResult.Paired();
    }

    public PairingV3UiResult PairingV3Recover(string sessionId)
    {
        RecordedDeviceCommands.Enqueue($"v3_recover:{sessionId}");
        return OnPairingV3Recover?.Invoke(sessionId)
            ?? new PairingV3UiResult.SessionReady(sessionId, 2, 60_000, "AB12 CD34");
    }

    public PairingV3UiResult PairingV3Restart(string sessionId, string peerAppInstanceId)
    {
        RecordedDeviceCommands.Enqueue($"v3_restart:{sessionId}:{peerAppInstanceId}");
        return OnPairingV3Restart?.Invoke(sessionId, peerAppInstanceId)
            ?? new PairingV3UiResult.SessionReady("sess-2", 1, 60_000, "AB12 CD34");
    }

    public bool PairingV3Cancel(string sessionId)
    {
        RecordedDeviceCommands.Enqueue($"v3_cancel:{sessionId}");
        return true;
    }

    public bool PairingV3Reject(string sessionId)
    {
        RecordedDeviceCommands.Enqueue($"v3_reject:{sessionId}");
        return true;
    }

    public bool PairingV3Dismiss(string sessionId)
    {
        RecordedDeviceCommands.Enqueue($"v3_dismiss:{sessionId}");
        DismissedPairingSessionIds.Enqueue(sessionId);
        return true;
    }

    public void PairingV3OpenAcceptanceWindow() => RecordedDeviceCommands.Enqueue("v3_open_window");
    public void PairingV3RenewAcceptanceWindow() => RecordedDeviceCommands.Enqueue("v3_renew_window");
    public void PairingV3CloseAcceptanceWindow() => RecordedDeviceCommands.Enqueue("v3_close_window");
    public void PairingQrStart() => RecordedDeviceCommands.Enqueue("qr_start");
    public void PairingQrStop() => RecordedDeviceCommands.Enqueue("qr_stop");

    public ShortcutKeyViewModel[] ShortcutsCatalog { get; set; } = WindowsShortcutKeyMapper.DefaultWindowsCatalog();
    public ShortcutsSnapshot ShortcutsSnapshotValue { get; set; } = WindowsShortcutKeyMapper.DefaultWindowsSnapshot();
    public ShortcutsListener? ActiveShortcutsListener { get; private set; }
    public FakeShortcutsSubscription? LastShortcutsSubscription { get; private set; }
    public Func<ShortcutAction, int[], ShortcutUpdateResult>? OnUpdateShortcut { get; set; }
    public Func<ShortcutPasteKind, PasteWriteOutcome?>? OnPrepareShortcutPaste { get; set; }

    public ShortcutKeyViewModel[] ShortcutKeyCatalog() => ShortcutsCatalog;
    public ShortcutsSnapshot CurrentShortcuts() => ShortcutsSnapshotValue;

    public ShortcutUpdateResult UpdateShortcut(ShortcutAction action, int[] keyCodes)
    {
        if (OnUpdateShortcut is not null)
        {
            return OnUpdateShortcut(action, keyCodes);
        }

        var normalized = WindowsShortcutKeyMapper.Normalize(keyCodes, ShortcutsCatalog);
        var updatedBindings = ShortcutsSnapshotValue.Bindings
            .Select(b => b.Action == action ? new ShortcutBindingViewModel(action, normalized, false) : b)
            .ToArray();
        ShortcutsSnapshotValue = new ShortcutsSnapshot(ShortcutsSnapshotValue.Revision + 1, updatedBindings);
        return new ShortcutUpdateResult.Updated(ShortcutsSnapshotValue);
    }

    public IShortcutsSubscriptionHandle SubscribeShortcuts(ShortcutsListener listener)
    {
        ActiveShortcutsListener = listener;
        LastShortcutsSubscription = new FakeShortcutsSubscription();
        return LastShortcutsSubscription;
    }

    public PasteWriteOutcome? PrepareShortcutPaste(ShortcutPasteKind kind)
        => OnPrepareShortcutPaste is not null
            ? OnPrepareShortcutPaste(kind)
            : new PasteWriteOutcome(PasteId: 1, WrittenToClipboard: true, ReadyToPaste: true);

    public Func<bool, StorageStatisticsViewModel>? OnGetStorageStatistics { get; set; }
    public Func<ulong>? OnClearUntaggedPastes { get; set; }
    public Func<string, string?>? OnValidateLargeFileDestination { get; set; }
    public Func<string, string?>? OnCheckStorageMigrationPath { get; set; }
    public Action<string>? OnMigrateStorageAndShutdown { get; set; }
    public Func<ExportRequest, TransferProgressListener?, ExportResult>? OnExportPastes { get; set; }
    public Func<string, TransferProgressListener?, ImportResult>? OnImportPastes { get; set; }
    public int ClearUntaggedCalls { get; private set; }
    public ExportRequest? LastExportRequest { get; private set; }
    public string? LastImportArchivePath { get; private set; }
    public string? LastMigratedTargetPath { get; private set; }

    public StorageStatisticsViewModel GetStorageStatistics(bool taggedOnly)
    {
        if (OnGetStorageStatistics is not null)
        {
            return OnGetStorageStatistics(taggedOnly);
        }

        return taggedOnly
            ? new StorageStatisticsViewModel(
                PasteCount: 2, PasteSizeBytes: 512, PasteSizeFormatted: "512 B",
                TextCount: 2, TextSizeBytes: 512, TextSizeFormatted: "512 B",
                ColorCount: 0, ColorSizeBytes: 0, ColorSizeFormatted: "0 B",
                UrlCount: 0, UrlSizeBytes: 0, UrlSizeFormatted: "0 B",
                HtmlCount: 0, HtmlSizeBytes: 0, HtmlSizeFormatted: "0 B",
                RtfCount: 0, RtfSizeBytes: 0, RtfSizeFormatted: "0 B",
                ImageCount: 0, ImageSizeBytes: 0, ImageSizeFormatted: "0 B",
                FileCount: 0, FileSizeBytes: 0, FileSizeFormatted: "0 B")
            : new StorageStatisticsViewModel(
                PasteCount: 5, PasteSizeBytes: 2048, PasteSizeFormatted: "2 KB",
                TextCount: 5, TextSizeBytes: 2048, TextSizeFormatted: "2 KB",
                ColorCount: 0, ColorSizeBytes: 0, ColorSizeFormatted: "0 B",
                UrlCount: 0, UrlSizeBytes: 0, UrlSizeFormatted: "0 B",
                HtmlCount: 0, HtmlSizeBytes: 0, HtmlSizeFormatted: "0 B",
                RtfCount: 0, RtfSizeBytes: 0, RtfSizeFormatted: "0 B",
                ImageCount: 0, ImageSizeBytes: 0, ImageSizeFormatted: "0 B",
                FileCount: 0, FileSizeBytes: 0, FileSizeFormatted: "0 B");
    }

    public ulong ClearUntaggedPastes()
    {
        ClearUntaggedCalls++;
        return OnClearUntaggedPastes is not null ? OnClearUntaggedPastes() : 3UL;
    }

    public string? ValidateLargeFileDestination(string path)
        => OnValidateLargeFileDestination?.Invoke(path);

    public string? CheckStorageMigrationPath(string path)
        => OnCheckStorageMigrationPath?.Invoke(path);

    public void MigrateStorageAndShutdown(string targetPath)
    {
        LastMigratedTargetPath = targetPath;
        if (OnMigrateStorageAndShutdown is not null)
        {
            OnMigrateStorageAndShutdown(targetPath);
            return;
        }
        Running = false;
    }

    public ExportResult ExportPastes(ExportRequest request, TransferProgressListener? listener)
    {
        LastExportRequest = request;
        if (OnExportPastes is not null)
        {
            return OnExportPastes(request, listener);
        }
        listener?.OnProgress(0.5f);
        listener?.OnProgress(1.0f);
        return new ExportResult.Success("crosspaste-export-1.data", 2);
    }

    public ImportResult ImportPastes(string archivePath, TransferProgressListener? listener)
    {
        LastImportArchivePath = archivePath;
        if (OnImportPastes is not null)
        {
            return OnImportPastes(archivePath, listener);
        }
        listener?.OnProgress(0.5f);
        listener?.OnProgress(1.0f);
        return new ImportResult.Completed(3, 4);
    }

    public NotificationCenterListener? LastNotificationCenterListener { get; private set; }
    public FakeNotificationCenterSubscriptionHandle? LastNotificationCenterSubscription { get; private set; }
    public Func<NotificationCenterSnapshot>? OnLoadSavedNotifications { get; set; }
    public Func<NotificationCenterSnapshot>? OnCurrentSavedNotifications { get; set; }
    public Func<NotificationCenterSnapshot>? OnClearSavedNotifications { get; set; }
    public Func<SettingsSnapshot>? OnSeedChangelogVersionIfNeeded { get; set; }
    public ChangelogEntry[] StoredChangelogEntries { get; set; } = Array.Empty<ChangelogEntry>();
    public string StoredPluginsDirectory { get; set; } = @"C:\Users\dev\.crosspaste\plugins";
    public NotificationCenterSnapshot StoredNotificationCenterSnapshot { get; set; } = new(
        Revision: 1,
        Loaded: true,
        Entries: Array.Empty<SavedNotificationViewModel>(),
        HasSavedNotifications: false);
    public List<string> SavedNotificationTitleKeys { get; } = new();
    public Func<SettingsPatch, SettingsSnapshot>? OnUpdateSettings { get; set; }

    public NotificationCenterSnapshot LoadSavedNotifications() =>
        OnLoadSavedNotifications is not null ? OnLoadSavedNotifications() : StoredNotificationCenterSnapshot;

    public NotificationCenterSnapshot CurrentSavedNotifications() =>
        OnCurrentSavedNotifications is not null ? OnCurrentSavedNotifications() : StoredNotificationCenterSnapshot;

    public bool SaveNotification(
        string titleKey,
        string? messageKey,
        NotificationMessageType messageType,
        string? onceKey,
        string[] messageArgs)
    {
        SavedNotificationTitleKeys.Add(titleKey);
        return true;
    }

    public NotificationCenterSnapshot ClearSavedNotifications()
    {
        if (OnClearSavedNotifications is not null)
        {
            return OnClearSavedNotifications();
        }

        StoredNotificationCenterSnapshot = new(
            Revision: StoredNotificationCenterSnapshot.Revision + 1,
            Loaded: true,
            Entries: Array.Empty<SavedNotificationViewModel>(),
            HasSavedNotifications: false);
        return StoredNotificationCenterSnapshot;
    }

    public INotificationCenterSubscriptionHandle SubscribeSavedNotifications(NotificationCenterListener listener)
    {
        LastNotificationCenterListener = listener;
        var handle = new FakeNotificationCenterSubscriptionHandle();
        LastNotificationCenterSubscription = handle;
        return handle;
    }

    public SettingsSnapshot SeedChangelogVersionIfNeeded()
    {
        if (OnSeedChangelogVersionIfNeeded is not null)
        {
            return OnSeedChangelogVersionIfNeeded();
        }

        var current = CurrentSettings();
        var seeded = current with
        {
            Revision = current.Revision + 1,
            LastSeenChangelogVersion = string.IsNullOrEmpty(current.LastSeenChangelogVersion)
                ? current.AppVersion
                : current.LastSeenChangelogVersion,
            ShowChangelogBadge = false,
        };
        StoredSettings = seeded;
        return seeded;
    }

    public ChangelogEntry[] LoadChangelogEntries() => StoredChangelogEntries;

    public string PluginsDirectory() => StoredPluginsDirectory;

    public PluginsListener? LastPluginsListener { get; private set; }
    public FakePluginsSubscriptionHandle? LastPluginsSubscription { get; private set; }
    public CrossMousePromoListener? LastCrossMousePromoListener { get; private set; }
    public FakeCrossMousePromoSubscriptionHandle? LastCrossMousePromoSubscription { get; private set; }
    public OfficialPluginsListener? LastOfficialPluginsListener { get; private set; }
    public FakeOfficialPluginsSubscriptionHandle? LastOfficialPluginsSubscription { get; private set; }
    public Func<PluginListSnapshot>? OnCurrentPlugins { get; set; }
    public Func<PluginListSnapshot>? OnReloadPlugins { get; set; }
    public Func<string, bool, PluginEnableApproval?, PluginListSnapshot>? OnSetPluginEnabled { get; set; }
    public Func<string, long, string?, PluginRunResult>? OnRunPluginOnPaste { get; set; }
    public Action<string>? OnOpenServicePluginSettings { get; set; }
    public Func<string, PluginListSnapshot>? OnRestartServicePlugin { get; set; }
    public Func<CrossMousePromoSnapshot>? OnCurrentCrossmousePromo { get; set; }
    public Func<CrossMousePromoSnapshot>? OnMarkCrossmousePluginsPageViewed { get; set; }
    public Func<CrossMousePromoSnapshot>? OnDismissCrossmouseNotice { get; set; }
    public Func<CrossMousePromoSnapshot>? OnCompleteCrossmouseNoticeAction { get; set; }
    public Func<CrossMousePromoSnapshot>? OnDismissCrossmouseOwnedPrompt { get; set; }
    public Func<OfficialPluginsSnapshot>? OnCurrentOfficialPlugins { get; set; }
    public Func<bool, OfficialPluginsSnapshot>? OnRefreshOfficialPlugins { get; set; }
    public Func<string, OfficialPluginInstallOutcome>? OnInstallOrUpdateOfficialPlugin { get; set; }
    public Action<string>? OnCancelOfficialPluginInstall { get; set; }
    public Func<string, string?, PluginListSnapshot>? OnUninstallOfficialPlugin { get; set; }

    public PluginListSnapshot CurrentPlugins() =>
        OnCurrentPlugins is not null
            ? OnCurrentPlugins()
            : new PluginListSnapshot(1, StoredPluginsDirectory, Array.Empty<PluginItemViewModel>());

    public PluginListSnapshot ReloadPlugins() =>
        OnReloadPlugins is not null
            ? OnReloadPlugins()
            : CurrentPlugins();

    public PluginListSnapshot SetPluginEnabled(string directoryPath, bool enabled, PluginEnableApproval? approval) =>
        OnSetPluginEnabled is not null
            ? OnSetPluginEnabled(directoryPath, enabled, approval)
            : CurrentPlugins();

    public IPluginsSubscriptionHandle SubscribePlugins(PluginsListener listener)
    {
        LastPluginsListener = listener;
        var handle = new FakePluginsSubscriptionHandle();
        LastPluginsSubscription = handle;
        return handle;
    }

    public PluginRunResult RunPluginOnPaste(string directoryPath, long pasteId, string? actionId) =>
        OnRunPluginOnPaste is not null
            ? OnRunPluginOnPaste(directoryPath, pasteId, actionId)
            : new PluginRunResult(OpenedUrl: null);

    public void OpenServicePluginSettings(string directoryPath) =>
        OnOpenServicePluginSettings?.Invoke(directoryPath);

    public PluginListSnapshot RestartServicePlugin(string directoryPath) =>
        OnRestartServicePlugin is not null
            ? OnRestartServicePlugin(directoryPath)
            : CurrentPlugins();

    public CrossMousePromoSnapshot CurrentCrossmousePromo() =>
        OnCurrentCrossmousePromo is not null
            ? OnCurrentCrossmousePromo()
            : PluginsStore.DefaultCrossMousePromoSnapshot();

    public ICrossMousePromoSubscriptionHandle SubscribeCrossmousePromo(CrossMousePromoListener listener)
    {
        LastCrossMousePromoListener = listener;
        var handle = new FakeCrossMousePromoSubscriptionHandle();
        LastCrossMousePromoSubscription = handle;
        return handle;
    }

    public CrossMousePromoSnapshot MarkCrossmousePluginsPageViewed() =>
        OnMarkCrossmousePluginsPageViewed is not null
            ? OnMarkCrossmousePluginsPageViewed()
            : CurrentCrossmousePromo();

    public CrossMousePromoSnapshot DismissCrossmouseNotice() =>
        OnDismissCrossmouseNotice is not null
            ? OnDismissCrossmouseNotice()
            : CurrentCrossmousePromo();

    public CrossMousePromoSnapshot CompleteCrossmouseNoticeAction() =>
        OnCompleteCrossmouseNoticeAction is not null
            ? OnCompleteCrossmouseNoticeAction()
            : CurrentCrossmousePromo();

    public CrossMousePromoSnapshot DismissCrossmouseOwnedPrompt() =>
        OnDismissCrossmouseOwnedPrompt is not null
            ? OnDismissCrossmouseOwnedPrompt()
            : CurrentCrossmousePromo();

    public OfficialPluginsSnapshot CurrentOfficialPlugins() =>
        OnCurrentOfficialPlugins is not null
            ? OnCurrentOfficialPlugins()
            : PluginsStore.DefaultOfficialPluginsSnapshot();

    public IOfficialPluginsSubscriptionHandle SubscribeOfficialPlugins(OfficialPluginsListener listener)
    {
        LastOfficialPluginsListener = listener;
        var handle = new FakeOfficialPluginsSubscriptionHandle();
        LastOfficialPluginsSubscription = handle;
        return handle;
    }

    public OfficialPluginsSnapshot RefreshOfficialPlugins(bool force) =>
        OnRefreshOfficialPlugins is not null
            ? OnRefreshOfficialPlugins(force)
            : CurrentOfficialPlugins();

    public OfficialPluginInstallOutcome InstallOrUpdateOfficialPlugin(string pluginId) =>
        OnInstallOrUpdateOfficialPlugin is not null
            ? OnInstallOrUpdateOfficialPlugin(pluginId)
            : new OfficialPluginInstallOutcome(
                PluginId: pluginId,
                Version: "0.1.0",
                DirectoryPath: StoredPluginsDirectory,
                WasUpgrade: false,
                AutoEnabled: false,
                RequiresEnableConsent: false,
                PluginForConsent: null);

    public void CancelOfficialPluginInstall(string pluginId) =>
        OnCancelOfficialPluginInstall?.Invoke(pluginId);

    public PluginListSnapshot UninstallOfficialPlugin(string pluginId, string? expectedDirectory) =>
        OnUninstallOfficialPlugin is not null
            ? OnUninstallOfficialPlugin(pluginId, expectedDirectory)
            : CurrentPlugins();

    public long? ConsumeDroppedContent(DroppedPastePayload payload)
    {
        ConsumedDroppedPayloads.Add(payload);
        return OnConsumeDroppedContent is not null ? OnConsumeDroppedContent(payload) : 42L;
    }

    public AccountSnapshot StoredAccountSnapshot { get; set; } = AccountStore.DefaultSnapshot();
    public AccountListener? LastAccountListener { get; private set; }
    public FakeAccountSubscriptionHandle? LastAccountSubscription { get; private set; }
    public List<string> AccountStartEmailCalls { get; } = new();
    public List<(string Email, string ChallengeId, string Code)> AccountVerifyEmailCalls { get; } = new();
    public int AccountCancelSignInCount { get; private set; }
    public int AccountRefreshPageCount { get; private set; }
    public int AccountResetPageStateCount { get; private set; }
    public List<string> AccountRemoveDeviceCalls { get; } = new();
    public int AccountSignOutCount { get; private set; }
    public int AccountDeleteCount { get; private set; }
    public int AccountDismissRemovedCount { get; private set; }
    public int AccountCheckSessionIfDueCount { get; private set; }
    public List<string> AccountEventLog { get; } = new();
    private readonly object _accountLogLock = new();
    private ulong _accountSignInGeneration;

    public string[] SnapshotAccountEventLog()
    {
        lock (_accountLogLock)
        {
            return AccountEventLog.ToArray();
        }
    }
    public Func<string, EmailCodeStartOutcome>? OnAccountStartEmailCode { get; set; }
    public Func<string, string, string, AccountActionOutcome>? OnAccountVerifyEmailCode { get; set; }
    public Func<string, AccountActionOutcome>? OnAccountRemoveDevice { get; set; }
    public Func<AccountActionOutcome>? OnAccountDelete { get; set; }

    public AccountSnapshot CurrentAccount() => StoredAccountSnapshot;

    public IAccountSubscriptionHandle SubscribeAccount(AccountListener listener)
    {
        LastAccountListener = listener;
        var handle = new FakeAccountSubscriptionHandle();
        LastAccountSubscription = handle;
        return handle;
    }

    public EmailCodeStartOutcome AccountStartEmailCode(string email)
    {
        lock (_accountLogLock)
        {
            AccountStartEmailCalls.Add(email);
            AccountEventLog.Add($"start:{email}");
        }
        return OnAccountStartEmailCode is not null
            ? OnAccountStartEmailCode(email)
            : new EmailCodeStartOutcome("chg-1", 60, null);
    }

    public ulong AccountBeginSignInAttempt()
    {
        lock (_accountLogLock)
        {
            _accountSignInGeneration++;
            AccountEventLog.Add($"beginAttempt:{_accountSignInGeneration}");
            return _accountSignInGeneration;
        }
    }

    public AccountActionOutcome AccountVerifyEmailCode(
        string email,
        string challengeId,
        string code,
        ulong attempt)
    {
        lock (_accountLogLock)
        {
            if (attempt == 0 || attempt != _accountSignInGeneration)
            {
                AccountEventLog.Add($"verifyStale:{code}:{attempt}");
                return new AccountActionOutcome(false, true, null);
            }
            AccountVerifyEmailCalls.Add((email, challengeId, code));
            AccountEventLog.Add($"verify:{code}");
        }
        return OnAccountVerifyEmailCode is not null
            ? OnAccountVerifyEmailCode(email, challengeId, code)
            : new AccountActionOutcome(true, false, null);
    }

    public void AccountCancelPendingSignIn()
    {
        lock (_accountLogLock)
        {
            _accountSignInGeneration++;
            AccountCancelSignInCount++;
            AccountEventLog.Add("cancel");
        }
    }

    public void AccountRefreshPage()
    {
        lock (_accountLogLock)
        {
            AccountRefreshPageCount++;
            AccountEventLog.Add("refresh");
        }
    }

    public void AccountResetPageState()
    {
        lock (_accountLogLock)
        {
            AccountResetPageStateCount++;
            AccountEventLog.Add("reset");
        }
    }

    public AccountActionOutcome AccountRemoveDevice(string deviceId)
    {
        lock (_accountLogLock)
        {
            AccountRemoveDeviceCalls.Add(deviceId);
            AccountEventLog.Add($"removeDevice:{deviceId}");
        }
        return OnAccountRemoveDevice is not null
            ? OnAccountRemoveDevice(deviceId)
            : new AccountActionOutcome(true, false, null);
    }

    public void AccountSignOut()
    {
        lock (_accountLogLock)
        {
            AccountSignOutCount++;
            AccountEventLog.Add("signOut");
        }
    }

    public AccountActionOutcome AccountDelete()
    {
        AccountDeleteCount++;
        return OnAccountDelete is not null
            ? OnAccountDelete()
            : new AccountActionOutcome(true, false, null);
    }

    public void AccountDismissRemovedNotice() => AccountDismissRemovedCount++;
    public void AccountCheckSessionIfDue() => AccountCheckSessionIfDueCount++;

    public void ReleaseIdleMemory()
    {
        Interlocked.Increment(ref _releaseIdleMemoryCount);
        OnReleaseIdleMemory?.Invoke();
    }

    public void Shutdown()
    {
        ShutdownCount++;
        Running = false;
        OnShutdown?.Invoke();
    }

    public void Dispose()
    {
        DisposeCount++;
        OnDispose?.Invoke();
    }
}

internal sealed class FakeShortcutsSubscription : IShortcutsSubscriptionHandle, IDisposable
{
    public bool IsCancelled { get; private set; }
    public bool IsDisposed { get; private set; }
    public void Cancel() => IsCancelled = true;
    public void Dispose() => IsDisposed = true;
}

internal sealed class FakeKeystrokeDispatcher : IPasteKeystrokeDispatcher
{
    public bool ShouldSucceed { get; set; } = true;
    public int CtrlVCount { get; private set; }
    public List<WindowsPasteKeySpec> SentSpecs { get; } = new();

    public bool SendCtrlV()
    {
        CtrlVCount++;
        return ShouldSucceed;
    }

    public bool SendPasteShortcut(WindowsPasteKeySpec spec)
    {
        CtrlVCount++;
        SentSpecs.Add(spec);
        return ShouldSucceed;
    }
}

public sealed class CoreLogicTests
{
    private static PasteCardViewModel MakeCard(long id, long createdAtMs, string preview) =>
        new(
            Id: id,
            CreatedAtMs: createdAtMs,
            Kind: PasteKind.Text,
            Preview: preview,
            Title: null,
            SourceApp: "Notepad",
            SourceIconPath: null,
            ThumbnailPath: null,
            ColorArgb: null,
            FileCount: null,
            CharCount: (uint)preview.Length,
            UrlTitle: null,
            UrlRaw: null,
            PrimaryFileName: null,
            PrimaryFilePath: null,
            ExternalFolderName: null,
            IsRefFiles: false,
            ImageWidth: null,
            ImageHeight: null,
            RichBackgroundArgb: null,
            RichPreviewHtml: null,
            RichPreviewRtf: null,
            SizeBytes: preview.Length,
            Favorite: false,
            IsRemote: false,
            IsLoading: false);

    [Fact]
    public void LaunchOptions_ParsesMinimizeFlag()
    {
        Assert.False(LaunchOptions.Parse(Array.Empty<string>()).StartMinimized);
        Assert.True(LaunchOptions.Parse(["--minimize"]).StartMinimized);
        Assert.True(LaunchOptions.Parse(["--MINIMIZE"]).StartMinimized);
        Assert.True(LaunchOptions.Parse(Array.Empty<string>(), activatedByStartupTask: true).StartMinimized);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void ColorFormatting_HandlesOpaqueAndTranslucentArgb()
    {
        Assert.Equal("#FF8000", ColorFormatting.ToHexString(unchecked((int)0xFFFF8000)));
        Assert.Equal("#80FF8000", ColorFormatting.ToHexString(unchecked((int)0x80FF8000)));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void SearchWindowMetrics_ComputesKotlinParityDimensionsAndBottomDockedRect()
    {
        var defaultMetrics = new SearchWindowMetrics();
        Assert.Equal(332.0, defaultMetrics.WindowHeight);
        Assert.Equal(252.0, defaultMetrics.CardSize);
        Assert.Equal(60.0, defaultMetrics.CardTitleHeight, precision: 4);
        Assert.Equal(192.0, defaultMetrics.CardContentHeight, precision: 4);

        Assert.Equal(250.0, SearchWindowMetrics.ClampHeight(100));
        Assert.Equal(420.0, SearchWindowMetrics.ClampHeight(900));

        // 150% DPI on secondary monitor starting at X=1920
        var rect = SearchWindowMetrics.BottomDockedPixelRect(
            new PixelRect(1920, 0, 2560, 1440),
            dpiScale: 1.5,
            searchWindowHeight: 332);
        Assert.Equal(1920, rect.X);
        Assert.Equal(2560, rect.Width);
        Assert.Equal(498, rect.Height);
        Assert.Equal(1440 - 498, rect.Y);

        var (wideSide, wideSearch) = SearchWindowMetrics.TopBarColumnWidths(2560);
        Assert.Equal(800.0, wideSearch);
        Assert.Equal(880.0, wideSide);

        var (midSide, midSearch) = SearchWindowMetrics.TopBarColumnWidths(1440);
        Assert.Equal(600.0, midSearch);
        Assert.Equal(420.0, midSide);

        var (narrowSide, narrowSearch) = SearchWindowMetrics.TopBarColumnWidths(1000);
        Assert.True(narrowSide >= 160.0);
        Assert.True(narrowSearch >= 240.0);
        Assert.Equal(1000.0, narrowSide * 2 + narrowSearch, precision: 4);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void SearchWindowMetrics_ScalesCardTitleAndTimeTypographyProportionally()
    {
        var defaultMetrics = new SearchWindowMetrics();
        Assert.Equal(15.0, defaultMetrics.CardTitleFontSize, precision: 4);
        Assert.Equal(12.0, defaultMetrics.CardTimeFontSize, precision: 4);
        Assert.Equal(2.0, defaultMetrics.CardTitleSpacing, precision: 4);

        foreach (var height in new[] { SearchWindowMetrics.MinHeight, 290.0, SearchWindowMetrics.DefaultHeight, 380.0, SearchWindowMetrics.MaxHeight })
        {
            var m = new SearchWindowMetrics(height);
            var expectedScale = m.CardTitleHeight / SearchWindowMetrics.DefaultCardTitleHeight;
            Assert.Equal(15.0 * expectedScale, m.CardTitleFontSize, precision: 4);
            Assert.Equal(12.0 * expectedScale, m.CardTimeFontSize, precision: 4);
            Assert.Equal(2.0 * expectedScale, m.CardTitleSpacing, precision: 4);
        }

        var tallMetrics = new SearchWindowMetrics(SearchWindowMetrics.MaxHeight);
        Assert.Equal(15.0 * (340.0 / 252.0), tallMetrics.CardTitleFontSize, precision: 4);
        Assert.Equal(12.0 * (340.0 / 252.0), tallMetrics.CardTimeFontSize, precision: 4);
        Assert.True(tallMetrics.CardTitleFontSize > defaultMetrics.CardTitleFontSize);
        Assert.True(tallMetrics.CardTimeFontSize > defaultMetrics.CardTimeFontSize);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void TagChipPalette_FlattensPastelContainersOpaqueOverSurface()
    {
        var light = TagChipPalette.Resolve(0xFF00_7AFF, isDark: false, surfaceArgb: 0xFFFD_FCFFu);
        var dark = TagChipPalette.Resolve(0xFF00_7AFF, isDark: true, surfaceArgb: 0xFF1A_1C1Eu);

        // Container fills must be fully opaque (alpha == 0xFF)
        Assert.Equal(0xFFu, (light.ContainerArgb >> 24) & 0xFF);
        Assert.Equal(0xFFu, (light.SelectedContainerArgb >> 24) & 0xFF);
        Assert.Equal(0xFFu, (dark.ContainerArgb >> 24) & 0xFF);
        Assert.NotEqual(light.ContainerArgb, light.SelectedContainerArgb);
        Assert.Equal(CardColorAccessibility.BlackArgb, SearchWindowMetrics.BestTextColorArgb(0xFFFF_FFFFu));
        Assert.Equal(CardColorAccessibility.WhiteArgb, SearchWindowMetrics.BestTextColorArgb(0xFF00_0000u));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void SearchWindowKeyRouter_MatchesKotlin5ZoneNavigationAndRtl()
    {
        // Tab order: SearchInput -> TypeFilter -> TagBar -> Settings -> PasteList -> SearchInput
        var tab = new SearchKeyStroke(SearchKeyCode.Tab);
        var shiftTab = new SearchKeyStroke(SearchKeyCode.Tab, IsShiftPressed: true);

        Assert.Equal(SearchWindowKeyAction.FocusTypeFilter,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, new SearchKeyState(SearchFocusZone.SearchInput), tab));
        Assert.Equal(SearchWindowKeyAction.FocusTagBar,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, new SearchKeyState(SearchFocusZone.TypeFilter), tab));
        Assert.Equal(SearchWindowKeyAction.FocusSettings,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, new SearchKeyState(SearchFocusZone.TagBar), tab));
        Assert.Equal(SearchWindowKeyAction.FocusPasteList,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, new SearchKeyState(SearchFocusZone.Settings), tab));
        Assert.Equal(SearchWindowKeyAction.FocusSearchInput,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, new SearchKeyState(SearchFocusZone.PasteList), tab));

        // Shift+Tab from Settings enters TagBar at end ('+' chip)
        Assert.Equal(SearchWindowKeyAction.FocusTagBarEnd,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, new SearchKeyState(SearchFocusZone.Settings), shiftTab));

        // Right arrow in SearchInput leaves only when caret is at end
        Assert.Equal(SearchWindowKeyAction.FocusTypeFilter,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, new SearchKeyState(SearchFocusZone.SearchInput, IsSearchCaretAtEnd: true), new SearchKeyStroke(SearchKeyCode.Right)));
        Assert.Null(
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, new SearchKeyState(SearchFocusZone.SearchInput, IsSearchCaretAtEnd: false), new SearchKeyStroke(SearchKeyCode.Right)));

        // Ctrl+N / Ctrl+P select next / prev card in bubble phase
        Assert.Equal(SearchWindowKeyAction.SelectNext,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Bubble, new SearchKeyState(SearchFocusZone.PasteList), new SearchKeyStroke(SearchKeyCode.LetterN, IsCtrlPressed: true)));
        Assert.Equal(SearchWindowKeyAction.SelectPrev,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Bubble, new SearchKeyState(SearchFocusZone.PasteList), new SearchKeyStroke(SearchKeyCode.LetterP, IsCtrlPressed: true)));

        // RTL flips Left/Right for card selection
        Assert.Equal(SearchWindowKeyAction.SelectNext,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Bubble, new SearchKeyState(SearchFocusZone.PasteList, IsRightToLeft: true), new SearchKeyStroke(SearchKeyCode.Left)));

        // Modified arrows in Bubble phase must not hijack text selection/word navigation
        Assert.Null(
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Bubble, new SearchKeyState(SearchFocusZone.SearchInput), new SearchKeyStroke(SearchKeyCode.Left, IsShiftPressed: true)));
        Assert.Null(
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Bubble, new SearchKeyState(SearchFocusZone.SearchInput), new SearchKeyStroke(SearchKeyCode.Right, IsCtrlPressed: true)));

        // Shift+Enter must still trigger default paste in both SearchInput and PasteList
        Assert.Equal(SearchWindowKeyAction.Paste,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Bubble, new SearchKeyState(SearchFocusZone.SearchInput), new SearchKeyStroke(SearchKeyCode.Enter, IsShiftPressed: true)));
        Assert.Equal(SearchWindowKeyAction.Paste,
            SearchWindowKeyRouter.Resolve(SearchKeyPhase.Bubble, new SearchKeyState(SearchFocusZone.PasteList), new SearchKeyStroke(SearchKeyCode.Enter, IsShiftPressed: true)));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public async Task TitleEditCommitter_PreventsDoubleCommitAndRevertsBlank()
    {
        var committer = new TitleEditCommitter();
        var reverted = false;
        await committer.CommitAsync(
            text: "   ",
            originalTitle: "Text",
            updateNameAsync: _ => Task.FromResult(true),
            onRevert: () => reverted = true,
            onSaved: _ => Assert.Fail("Should not save blank"),
            onFailure: () => Assert.Fail("Should not fail blank"));
        Assert.True(reverted);

        var gate = new TaskCompletionSource<bool>();
        var calls = 0;
        string? saved = null;
        var first = committer.CommitAsync(
            text: "New Title",
            originalTitle: "Text",
            updateNameAsync: _ =>
            {
                calls++;
                return gate.Task;
            },
            onRevert: () => { },
            onSaved: value => saved = value,
            onFailure: () => { });

        // Concurrent commit while first is in flight is ignored
        await committer.CommitAsync(
            text: "Second Title",
            originalTitle: "Text",
            updateNameAsync: _ =>
            {
                calls++;
                return Task.FromResult(true);
            },
            onRevert: () => { },
            onSaved: _ => { },
            onFailure: () => { });

        gate.SetResult(true);
        await first;
        Assert.Equal(1, calls);
        Assert.Equal("New Title", saved);
    }

    [Fact]
    public void LocaleStore_TracksLocaleAndRtlLayoutDirection()
    {
        var host = new FakeHost();
        using var store = new LocaleStore(ImmediateUiDispatcher.Instance);
        store.Attach(host);

        Assert.False(store.IsRightToLeft);
        Assert.Equal("en:text", store.PasteKindTitle(PasteKind.Text));

        store.SetLocale("fa");
        Assert.True(store.IsRightToLeft);
        Assert.Equal("fa:link", store.PasteKindTitle(PasteKind.Url));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public async Task HistoryStore_SupportsTypeFilterTagFilterAndCutUndo()
    {
        var host = new FakeHost();
        using var store = new HistoryStore(ImmediateUiDispatcher.Instance);
        store.Attach(host);

        store.SetSelectedKind(PasteKind.Image);
        Assert.Equal(PasteKind.Image, store.SelectedKind);
        Assert.Equal([PasteKind.Image], host.LastSubscription!.Queries.Last().KindFilter);

        store.BeginDraftNewTag("Work");
        Assert.True(store.IsEditingTag);
        var created = await store.CommitDraftNewTagAsync("Work");
        Assert.True(created);
        Assert.Single(store.Tags);

        var tagId = store.Tags[0].Id;
        store.ToggleTagFilter(tagId);
        Assert.Equal(tagId, store.SelectedTagId);
        Assert.Equal(tagId, host.LastSubscription!.Queries.Last().TagId);

        var cutErr = await store.CutPasteAsync(42);
        Assert.Null(cutErr);
        Assert.Equal(42L, store.PendingCutPasteId);

        await store.CancelCutAsync();
        Assert.Null(store.PendingCutPasteId);
        Assert.Contains(42L, host.CancelledCutIds);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public async Task HistoryStore_RenameTagWithUnchangedNameNotifiesToExitEditMode()
    {
        var host = new FakeHost();
        using var store = new HistoryStore(ImmediateUiDispatcher.Instance);
        store.Attach(host);

        store.BeginDraftNewTag("Work");
        await store.CommitDraftNewTagAsync("Work");
        var tagId = store.Tags[0].Id;

        store.EditingTagId = tagId;
        Assert.True(store.IsEditingTag);

        var notifications = 0;
        store.StateChanged += () => notifications++;

        // Confirming with the exact same name must still notify so the inline TextBox exits.
        var renamed = await store.RenameTagAsync(tagId, "Work");
        Assert.True(renamed);
        Assert.False(store.IsEditingTag);
        Assert.Null(store.EditingTagId);
        Assert.True(notifications >= 1);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public async Task HistoryStore_InlineEditsCommittedImmediatelyBeforeDetachStillPersist()
    {
        var host = new FakeHost();
        using var store = new HistoryStore(ImmediateUiDispatcher.Instance);

        // Card title edit started immediately before Detach must still persist.
        store.Attach(host);
        var titleTask = store.UpdatePasteTitleAsync(42, "Saved on deactivate");
        store.Detach();
        Assert.True(await titleTask);
        Assert.Contains((42L, "Saved on deactivate"), host.UpdatedPasteTitles);

        // Draft new tag started immediately before Detach must still persist.
        store.Attach(host);
        store.BeginDraftNewTag("Ideas");
        var createTagTask = store.CommitDraftNewTagAsync("Ideas");
        store.Detach();
        Assert.True(await createTagTask);
        var createdTag = Assert.Single(host.StoredTags);
        Assert.Equal("Ideas", createdTag.Name);

        // Tag rename started immediately before Detach must still persist.
        store.Attach(host);
        store.EditingTagId = createdTag.Id;
        var renameTagTask = store.RenameTagAsync(createdTag.Id, "Pinned Ideas");
        store.Detach();
        Assert.True(await renameTagTask);
        Assert.Equal("Pinned Ideas", Assert.Single(host.StoredTags).Name);
    }

    [Fact]
    public async Task HistoryStore_LoadConnectedDevicesAsyncReturnsFreshList()
    {
        var host = new FakeHost();
        using var store = new HistoryStore(ImmediateUiDispatcher.Instance);
        store.Attach(host);

        Assert.Empty(await store.LoadConnectedDevicesAsync());

        host.ConnectedDevices.Add(new ConnectedDeviceViewModel("peer-1", "MacBook Pro"));
        var refreshed = await store.LoadConnectedDevicesAsync();
        Assert.Single(refreshed);
        Assert.Equal("MacBook Pro", refreshed[0].DisplayName);
        Assert.Single(store.ConnectedDevices);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void OpenTargetResolver_RevealsExecutablesAndOpensOnlyPreviewableMediaOrHttpUrls()
    {
        var exeCard = MakeCard(1, 100, "setup.exe") with
        {
            Kind = PasteKind.File,
            PrimaryFilePath = @"C:\Downloads\setup.exe",
        };
        var exeTarget = OpenTargetResolver.Resolve(exeCard, fileExists: _ => true, directoryExists: _ => false);
        Assert.Equal(OpenTargetKind.RevealFileInExplorer, exeTarget.Kind);

        var scriptCard = MakeCard(2, 100, "run.ps1") with
        {
            Kind = PasteKind.File,
            PrimaryFilePath = @"C:\Scripts\run.ps1",
        };
        var scriptTarget = OpenTargetResolver.Resolve(scriptCard, fileExists: _ => true, directoryExists: _ => false);
        Assert.Equal(OpenTargetKind.RevealFileInExplorer, scriptTarget.Kind);

        var pngCard = MakeCard(3, 100, "photo.png") with
        {
            Kind = PasteKind.File,
            PrimaryFilePath = @"C:\Pictures\photo.png",
        };
        var pngTarget = OpenTargetResolver.Resolve(pngCard, fileExists: _ => true, directoryExists: _ => false);
        Assert.Equal(OpenTargetKind.OpenFileDirect, pngTarget.Kind);

        var mp4Card = MakeCard(4, 100, "clip.mp4") with
        {
            Kind = PasteKind.File,
            PrimaryFilePath = @"C:\Videos\clip.mp4",
        };
        var mp4Target = OpenTargetResolver.Resolve(mp4Card, fileExists: _ => true, directoryExists: _ => false);
        Assert.Equal(OpenTargetKind.OpenFileDirect, mp4Target.Kind);

        var urlCard = MakeCard(5, 100, "https://crosspaste.com") with
        {
            Kind = PasteKind.Url,
            UrlRaw = "https://crosspaste.com",
        };
        var urlTarget = OpenTargetResolver.Resolve(urlCard);
        Assert.Equal(OpenTargetKind.OpenUrl, urlTarget.Kind);

        var mailtoCard = MakeCard(7, 100, "mailto:support@crosspaste.com") with
        {
            Kind = PasteKind.Url,
            UrlRaw = "mailto:support@crosspaste.com",
        };
        Assert.Equal(OpenTargetKind.OpenUrl, OpenTargetResolver.Resolve(mailtoCard).Kind);

        var ftpCard = MakeCard(8, 100, "ftp://files.example.com/pub") with
        {
            Kind = PasteKind.Url,
            UrlRaw = "ftp://files.example.com/pub",
        };
        Assert.Equal(OpenTargetKind.OpenUrl, OpenTargetResolver.Resolve(ftpCard).Kind);

        var badUrlCard = MakeCard(6, 100, "file:///C:/Windows/notepad.exe") with
        {
            Kind = PasteKind.Url,
            UrlRaw = "file:///C:/Windows/notepad.exe",
        };
        var badUrlTarget = OpenTargetResolver.Resolve(badUrlCard);
        Assert.Equal(OpenTargetKind.None, badUrlTarget.Kind);
    }

    [Fact]
    public async Task AppLifecycleController_StartsAndShutsDownCleanly()
    {
        var fakeHost = new FakeHost
        {
            CurrentSyncStatus = new SyncStatus.Unavailable("port already in use")
        };
        var tcs = new TaskCompletionSource<HostLifecycleState>();
        using var controller = new AppLifecycleController(ImmediateUiDispatcher.Instance, () => fakeHost);

        controller.Start(state =>
        {
            if (state is not HostLifecycleState.Starting)
            {
                tcs.TrySetResult(state);
            }
        });

        var finalState = await tcs.Task.WaitAsync(TimeSpan.FromSeconds(5));
        var running = Assert.IsType<HostLifecycleState.Running>(finalState);
        Assert.Equal("win-proto-instance-001", running.AppInstanceId);
        var unavailable = Assert.IsType<SyncStatus.Unavailable>(running.SyncStatus);
        Assert.Equal("port already in use", unavailable.Reason);

        controller.ShutdownSynchronously();
        controller.ShutdownSynchronously(); // idempotent

        Assert.Equal(1, fakeHost.ShutdownCount);
        Assert.Equal(1, fakeHost.DisposeCount);
        Assert.Null(controller.ActiveHost);
    }

    [Fact]
    public async Task AppLifecycleController_ShutdownSynchronously_SwallowsShutdownAndDisposeExceptions()
    {
        var fakeHost = new FakeHost
        {
            OnShutdown = () => throw new InvalidOperationException("simulated shutdown failure"),
            OnDispose = () => throw new ObjectDisposedException("FakeHost"),
        };
        var tcs = new TaskCompletionSource<HostLifecycleState>();
        using var controller = new AppLifecycleController(ImmediateUiDispatcher.Instance, () => fakeHost);

        controller.Start(state =>
        {
            if (state is not HostLifecycleState.Starting)
            {
                tcs.TrySetResult(state);
            }
        });

        _ = Assert.IsType<HostLifecycleState.Running>(await tcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));

        var exception = Record.Exception(() => controller.ShutdownSynchronously());
        Assert.Null(exception);
        Assert.Equal(1, fakeHost.ShutdownCount);
        Assert.Equal(1, fakeHost.DisposeCount);
        Assert.Null(controller.ActiveHost);
    }

    [Fact]
    public async Task AppLifecycleController_ShutdownSynchronously_DoesNotThrowOnInvalidTimeout()
    {
        var fakeHost = new FakeHost();
        var tcs = new TaskCompletionSource<HostLifecycleState>();
        using var controller = new AppLifecycleController(ImmediateUiDispatcher.Instance, () => fakeHost);

        controller.Start(state =>
        {
            if (state is not HostLifecycleState.Starting)
            {
                tcs.TrySetResult(state);
            }
        });

        _ = Assert.IsType<HostLifecycleState.Running>(await tcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));

        var exception = Record.Exception(() => controller.ShutdownSynchronously(TimeSpan.FromSeconds(-2)));
        Assert.Null(exception);
        Assert.Null(controller.ActiveHost);
    }

    [Fact]
    public async Task AppLifecycleController_ShutdownAsync_SharesInFlightShutdownWithShutdownSynchronously()
    {
        using var shutdownEntered = new ManualResetEventSlim(false);
        using var allowShutdownFinish = new ManualResetEventSlim(false);
        var fakeHost = new FakeHost
        {
            OnShutdown = () =>
            {
                shutdownEntered.Set();
                allowShutdownFinish.Wait(TimeSpan.FromSeconds(5));
            },
        };
        var startedTcs = new TaskCompletionSource<HostLifecycleState>();
        using var controller = new AppLifecycleController(ImmediateUiDispatcher.Instance, () => fakeHost);

        try
        {
            controller.Start(state =>
            {
                if (state is not HostLifecycleState.Starting)
                {
                    startedTcs.TrySetResult(state);
                }
            });

            _ = Assert.IsType<HostLifecycleState.Running>(await startedTcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));

            var asyncShutdown = controller.ShutdownAsync(TimeSpan.FromSeconds(5));
            Assert.True(shutdownEntered.Wait(TimeSpan.FromSeconds(5)));
            Assert.False(asyncShutdown.IsCompleted);

            // Simulate AppDomain.ProcessExit racing with an in-flight UI-initiated async shutdown:
            // ShutdownSynchronously must join the shared shutdown task instead of returning early
            // before host.Shutdown() releases app.lock.
            var syncShutdown = Task.Run(() => controller.ShutdownSynchronously(TimeSpan.FromSeconds(5)));
            var completedEarly = await Task.WhenAny(syncShutdown, Task.Delay(TimeSpan.FromMilliseconds(100))) == syncShutdown;
            Assert.False(completedEarly);

            allowShutdownFinish.Set();
            await Task.WhenAll(asyncShutdown, syncShutdown).WaitAsync(TimeSpan.FromSeconds(5));

            Assert.Equal(1, fakeHost.ShutdownCount);
            Assert.Equal(1, fakeHost.DisposeCount);
            Assert.Null(controller.ActiveHost);
        }
        finally
        {
            allowShutdownFinish.Set();
        }
    }

    [Fact]
    public async Task AppLifecycleController_ShutdownAsync_HandlesTimeoutAndInvalidTimeoutWithoutThrowing()
    {
        using var shutdownEntered = new ManualResetEventSlim(false);
        using var allowShutdownFinish = new ManualResetEventSlim(false);
        var fakeHost = new FakeHost
        {
            OnShutdown = () =>
            {
                shutdownEntered.Set();
                allowShutdownFinish.Wait(TimeSpan.FromSeconds(5));
            },
        };
        var startedTcs = new TaskCompletionSource<HostLifecycleState>();
        using var controller = new AppLifecycleController(ImmediateUiDispatcher.Instance, () => fakeHost);

        try
        {
            controller.Start(state =>
            {
                if (state is not HostLifecycleState.Starting)
                {
                    startedTcs.TrySetResult(state);
                }
            });

            _ = Assert.IsType<HostLifecycleState.Running>(await startedTcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));

            var timeoutException = await Record.ExceptionAsync(() =>
                controller.ShutdownAsync(TimeSpan.FromMilliseconds(50)));
            Assert.Null(timeoutException);
            Assert.True(shutdownEntered.Wait(TimeSpan.FromSeconds(5)));

            var invalidTimeoutException = await Record.ExceptionAsync(() =>
                controller.ShutdownAsync(TimeSpan.FromSeconds(-2)));
            Assert.Null(invalidTimeoutException);
            Assert.Null(controller.ActiveHost);
        }
        finally
        {
            allowShutdownFinish.Set();
        }
    }

    [Fact]
    public async Task SettingsStore_UpdateAsync_AutoStartUp_TracksPendingStateAndRejectsDuplicateInFlight()
    {
        using var entered = new ManualResetEventSlim(false);
        using var release = new ManualResetEventSlim(false);
        var callCount = 0;
        var shouldFail = true;
        var host = new FakeHost();
        host.OnUpdateSettings = patch =>
        {
            Interlocked.Increment(ref callCount);
            entered.Set();
            release.Wait(TimeSpan.FromSeconds(5));
            if (shouldFail)
            {
                throw new CrossPasteException.InvalidInput("startup_task_busy");
            }
            var current = host.CurrentSettings();
            return current with
            {
                Revision = current.Revision + 1,
                EnableAutoStartUp = patch.EnableAutoStartUp ?? current.EnableAutoStartUp,
            };
        };

        using var store = new SettingsStore(ImmediateUiDispatcher.Instance);
        var pendingEvents = 0;
        store.PendingUpdatesChanged += () => Interlocked.Increment(ref pendingEvents);
        store.Attach(host);

        try
        {
            var initial = store.Snapshot.EnableAutoStartUp;
            var toggled = !initial;
            Assert.False(store.IsUpdatingAutoStartUp);
            Assert.Equal(initial, store.EffectiveAutoStartUp);

            var firstUpdate = store.UpdateAsync(new SettingsPatch(EnableAutoStartUp: toggled));
            Assert.True(entered.Wait(TimeSpan.FromSeconds(5)));
            Assert.True(store.IsUpdatingAutoStartUp);
            Assert.Equal(toggled, store.EffectiveAutoStartUp);
            Assert.Equal(1, Volatile.Read(ref pendingEvents));

            // A duplicate in-flight toggle must be rejected without invoking the host a second time.
            var duplicateOk = await store.UpdateAsync(new SettingsPatch(EnableAutoStartUp: initial));
            Assert.False(duplicateOk);
            Assert.Equal(1, Volatile.Read(ref callCount));

            // Failure clears pending state and reverts EffectiveAutoStartUp to committed snapshot.
            release.Set();
            var firstOk = await firstUpdate.WaitAsync(TimeSpan.FromSeconds(5));
            Assert.False(firstOk);
            Assert.False(store.IsUpdatingAutoStartUp);
            Assert.Equal(initial, store.EffectiveAutoStartUp);
            Assert.Equal(initial, store.Snapshot.EnableAutoStartUp);
            Assert.Equal(2, Volatile.Read(ref pendingEvents));

            // Subsequent update succeeds and commits new value.
            shouldFail = false;
            var secondOk = await store.UpdateAsync(new SettingsPatch(EnableAutoStartUp: toggled))
                .WaitAsync(TimeSpan.FromSeconds(5));
            Assert.True(secondOk);
            Assert.False(store.IsUpdatingAutoStartUp);
            Assert.Equal(toggled, store.EffectiveAutoStartUp);
            Assert.Equal(toggled, store.Snapshot.EnableAutoStartUp);
            Assert.Equal(2, Volatile.Read(ref callCount));
        }
        finally
        {
            release.Set();
        }
    }

    [Fact]
    public async Task SettingsStore_DrainPendingUpdatesAsync_WaitsAfterDisposeAndRespectsTimeout()
    {
        using var entered = new ManualResetEventSlim(false);
        using var release = new ManualResetEventSlim(false);
        var host = new FakeHost();
        host.OnUpdateSettings = patch =>
        {
            entered.Set();
            release.Wait(TimeSpan.FromSeconds(5));
            var current = host.CurrentSettings();
            return current with
            {
                Revision = current.Revision + 1,
                EnableAutoStartUp = patch.EnableAutoStartUp ?? current.EnableAutoStartUp,
            };
        };

        var store = new SettingsStore(ImmediateUiDispatcher.Instance);
        store.Attach(host);

        try
        {
            var updateTask = store.UpdateAsync(new SettingsPatch(EnableAutoStartUp: false));
            Assert.True(entered.Wait(TimeSpan.FromSeconds(5)));

            // TeardownShellResourcesForShutdown disposes SettingsStore before CompleteQuitAfterHostShutdownAsync
            // drains pending host updates; DrainPendingUpdatesAsync must still wait for the in-flight call.
            store.Dispose();

            var drainShort = await Record.ExceptionAsync(() =>
                store.DrainPendingUpdatesAsync(TimeSpan.FromMilliseconds(50)));
            Assert.Null(drainShort);

            var drainWait = store.DrainPendingUpdatesAsync(TimeSpan.FromSeconds(5));
            var finishedEarly = await Task.WhenAny(drainWait, Task.Delay(TimeSpan.FromMilliseconds(100))) == drainWait;
            Assert.False(finishedEarly);

            release.Set();
            await drainWait.WaitAsync(TimeSpan.FromSeconds(5));
            await updateTask.WaitAsync(TimeSpan.FromSeconds(5));
        }
        finally
        {
            release.Set();
            store.Dispose();
        }
    }

    [Fact]
    public async Task HistoryStore_GetPasteDetailAsync_ReturnsNullOnNonCrossPasteException()
    {
        var dispatcher = new ManualUiDispatcher();
        var host = new FakeHost
        {
            OnGetPasteDetail = _ => throw new ObjectDisposedException("CrossPasteHost"),
        };
        using var store = new HistoryStore(dispatcher);
        store.Attach(host);

        var detail = await store.GetPasteDetailAsync(42);
        Assert.Null(detail);
        Assert.Null(store.LastError);

        // CrossPasteException continues to populate LastError while returning null.
        host.OnGetPasteDetail = _ => throw new CrossPasteException.InvalidInput("paste_missing");
        var detailAfterFfiError = await store.GetPasteDetailAsync(42);
        Assert.Null(detailAfterFfiError);
        Assert.Contains("paste_missing", store.LastError);
    }

    [Fact]
    public async Task AppLifecycleController_ReportsAlreadyRunningDiagnostic()
    {
        var tcs = new TaskCompletionSource<HostLifecycleState>();
        using var controller = new AppLifecycleController(
            ImmediateUiDispatcher.Instance,
            () => throw new CrossPasteException.AlreadyRunning("4242"));

        controller.Start(state =>
        {
            if (state is not HostLifecycleState.Starting)
            {
                tcs.TrySetResult(state);
            }
        });

        var finalState = await tcs.Task.WaitAsync(TimeSpan.FromSeconds(5));
        var already = Assert.IsType<HostLifecycleState.AlreadyRunning>(finalState);
        Assert.Equal("4242", already.RunningPid);
    }

    [Fact]
    public void HistoryStore_CoalescesRapidSnapshotsAndDropsUpdatesAfterDetach()
    {
        var dispatcher = new ManualUiDispatcher();
        var host = new FakeHost();
        using var store = new HistoryStore(dispatcher);

        var notifications = 0;
        store.StateChanged += () => notifications++;

        store.Attach(host);
        Assert.NotNull(host.LastListener);
        Assert.Equal(1UL, store.CurrentGeneration);
        // Drain background tag/device attach callbacks before testing snapshot coalescing.
        Thread.Sleep(50);
        dispatcher.DrainAll();
        notifications = 0;

        for (ulong rev = 1; rev <= 5; rev++)
        {
            host.LastListener!.OnSnapshot(new HistorySnapshot(
                Revision: rev,
                QueryGeneration: 1,
                Items: [MakeCard((long)rev, 1000 + (long)rev, $"rev-{rev}")],
                NextCursor: null,
                HasMore: false));
        }

        Assert.Equal(1, dispatcher.PendingCount);
        dispatcher.DrainAll();

        Assert.Equal(1, notifications);
        Assert.Equal(5UL, store.LatestRevision);
        Assert.Single(store.Items);
        Assert.Equal("rev-5", store.Items[0].Preview);

        host.LastListener!.OnSnapshot(new HistorySnapshot(
            Revision: 6,
            QueryGeneration: 1,
            Items: [MakeCard(6, 2000, "should-be-dropped")],
            NextCursor: null,
            HasMore: false));

        store.Detach();
        Assert.True(host.LastSubscription!.Cancelled);

        notifications = 0;
        dispatcher.DrainAll();
        Assert.Equal(0, notifications);
        Assert.Equal("rev-5", store.Items[0].Preview);
    }

    [Fact]
    public void HistoryStore_DropsLateOlderGenerationSnapshotsAndResetsSelectionOnNewQuery()
    {
        var host = new FakeHost();
        using var store = new HistoryStore(ImmediateUiDispatcher.Instance);
        store.Attach(host);

        host.LastListener!.OnSnapshot(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: 1,
            Items: [MakeCard(10, 300, "first"), MakeCard(20, 200, "second")],
            NextCursor: null,
            HasMore: false));

        Assert.Equal(10L, store.SelectedPasteId);
        store.MoveSelection(+1);
        Assert.Equal(20L, store.SelectedPasteId);

        // Same-generation live refresh preserves the selected paste ID even when new items prepend.
        host.LastListener!.OnSnapshot(new HistorySnapshot(
            Revision: 2,
            QueryGeneration: 1,
            Items: [MakeCard(15, 350, "live"), MakeCard(10, 300, "first"), MakeCard(20, 200, "second")],
            NextCursor: null,
            HasMore: false));
        Assert.Equal(20L, store.SelectedPasteId);

        store.UpdateSearchText("hello");
        Assert.Equal(2UL, store.CurrentGeneration);
        Assert.False(store.HasCurrentGenerationResults);
        Assert.Null(store.SelectedPasteId);
        Assert.False(store.HasMore);

        host.LastListener!.OnSnapshot(new HistorySnapshot(
            Revision: 99,
            QueryGeneration: 1,
            Items: [MakeCard(999, 999, "stale")],
            NextCursor: new HistoryCursor(CreatedAtMs: 999, Id: 999),
            HasMore: true));

        Assert.Equal(3, store.Items.Count);
        Assert.False(store.HasCurrentGenerationResults);
        Assert.Null(store.SelectedPasteId);

        host.LastListener!.OnSnapshot(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: 2,
            Items: [MakeCard(30, 400, "hello new"), MakeCard(20, 200, "second")],
            NextCursor: null,
            HasMore: false));

        Assert.True(store.HasCurrentGenerationResults);
        // Switching query generation resets selection to the first match (1:1 with Kotlin and macOS).
        Assert.Equal(30L, store.SelectedPasteId);
    }

    [Fact]
    public async Task HistoryStore_BlocksLoadMoreUntilNewGenerationFirstPageArrives()
    {
        var queryPageCalls = 0;
        var host = new FakeHost
        {
            OnQueryPage = query =>
            {
                queryPageCalls++;
                return new HistorySnapshot(1, query.Generation, Array.Empty<PasteCardViewModel>(), null, false);
            }
        };

        using var store = new HistoryStore(ImmediateUiDispatcher.Instance, pageLimit: 2);
        store.Attach(host);

        host.LastListener!.OnSnapshot(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: 1,
            Items: [MakeCard(1, 200, "first"), MakeCard(2, 100, "second")],
            NextCursor: new HistoryCursor(CreatedAtMs: 100, Id: 2),
            HasMore: true));

        Assert.True(store.HasCurrentGenerationResults);
        Assert.True(store.HasMore);

        store.UpdateSearchText("filtered");
        Assert.False(store.HasCurrentGenerationResults);
        Assert.False(store.HasMore);

        await store.LoadMoreAsync();
        Assert.Equal(0, queryPageCalls);
    }

    [Fact]
    public async Task HistoryStore_PaginatesWithCursorAndDeduplicates()
    {
        var host = new FakeHost
        {
            OnQueryPage = query =>
            {
                Assert.NotNull(query.After);
                Assert.Equal(100L, query.After!.CreatedAtMs);
                Assert.Equal(2L, query.After!.Id);
                return new HistorySnapshot(
                    Revision: 1,
                    QueryGeneration: query.Generation,
                    Items: [MakeCard(2, 100, "dup"), MakeCard(3, 50, "third")],
                    NextCursor: null,
                    HasMore: false);
            }
        };

        using var store = new HistoryStore(ImmediateUiDispatcher.Instance, pageLimit: 2);
        store.Attach(host);

        host.LastListener!.OnSnapshot(new HistorySnapshot(
            Revision: 1,
            QueryGeneration: 1,
            Items: [MakeCard(1, 200, "first"), MakeCard(2, 100, "second")],
            NextCursor: new HistoryCursor(CreatedAtMs: 100, Id: 2),
            HasMore: true));

        await store.LoadMoreAsync();

        Assert.False(store.HasMore);
        Assert.Equal([1L, 2L, 3L], store.Items.Select(i => i.Id).ToArray());
    }

    [Fact]
    public async Task PasteActionController_SendsCtrlVWhenTargetFocusConfirmedAndDegradesOtherwise()
    {
        var host = new FakeHost();
        var keys = new FakeKeystrokeDispatcher();
        var controller = new PasteActionController(
            ImmediateUiDispatcher.Instance,
            keys,
            focusRestoreDelay: TimeSpan.Zero,
            focusPollInterval: TimeSpan.FromMilliseconds(5),
            focusRestoreTimeout: TimeSpan.FromMilliseconds(30));

        var tcs1 = new TaskCompletionSource<PasteDispatchResult>();
        Assert.True(controller.PerformPaste(
            pasteId: 7,
            mode: PasteWriteMode.Default,
            host: host,
            onBeforeFocusRestore: () => { },
            restoreFocus: () => true,
            isTargetForeground: () => true,
            onComplete: r => tcs1.TrySetResult(r)));

        var res1 = await tcs1.Task.WaitAsync(TimeSpan.FromSeconds(5));
        Assert.Equal(new PasteDispatchResult.PastedAutomatically(7), res1);
        Assert.Equal(1, keys.CtrlVCount);

        var tcs2 = new TaskCompletionSource<PasteDispatchResult>();
        Assert.True(controller.PerformPaste(
            pasteId: 8,
            mode: PasteWriteMode.PrimaryOnly,
            host: host,
            onBeforeFocusRestore: () => { },
            restoreFocus: () => true,
            isTargetForeground: () => false,
            onComplete: r => tcs2.TrySetResult(r)));

        var res2 = await tcs2.Task.WaitAsync(TimeSpan.FromSeconds(5));
        Assert.Equal(new PasteDispatchResult.CopiedManualPasteRequired(8), res2);
        Assert.Equal(1, keys.CtrlVCount);

        keys.ShouldSucceed = false;
        var tcs2b = new TaskCompletionSource<PasteDispatchResult>();
        Assert.True(controller.PerformPaste(
            pasteId: 88,
            mode: PasteWriteMode.Default,
            host: host,
            onBeforeFocusRestore: () => { },
            restoreFocus: () => true,
            isTargetForeground: () => true,
            onComplete: r => tcs2b.TrySetResult(r)));

        var res2b = await tcs2b.Task.WaitAsync(TimeSpan.FromSeconds(5));
        Assert.Equal(new PasteDispatchResult.CopiedManualPasteRequired(88), res2b);
        Assert.Equal(2, keys.CtrlVCount);
        keys.ShouldSucceed = true;

        host.OnPasteSelected = (_, _) => throw new CrossPasteException.PasteboardUnavailable();
        var tcs3 = new TaskCompletionSource<PasteDispatchResult>();
        Assert.True(controller.PerformPaste(
            pasteId: 9,
            mode: PasteWriteMode.Default,
            host: host,
            onBeforeFocusRestore: () => { },
            restoreFocus: () => true,
            isTargetForeground: () => true,
            onComplete: r => tcs3.TrySetResult(r)));

        var res3 = await tcs3.Task.WaitAsync(TimeSpan.FromSeconds(5));
        Assert.IsType<PasteDispatchResult.Failed>(res3);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void MainWindowMetrics_ClampsHeightAndCentersOrReclampsInsideWorkArea()
    {
        // Standard 1080p usable height keeps exact 600x700 design size.
        var normal = MainWindowMetrics.ClampedLogicalSize(usableHeight: 1040);
        Assert.Equal(600.0, normal.Width);
        Assert.Equal(700.0, normal.Height);

        // Heavily scaled / small display clamps height to usableHeight - 32 while keeping 600 width.
        var clamped = MainWindowMetrics.ClampedLogicalSize(usableHeight: 620);
        Assert.Equal(600.0, clamped.Width);
        Assert.Equal(588.0, clamped.Height);

        // Implausibly tiny usableHeight (< 200) skips clamping.
        var implausible = MainWindowMetrics.ClampedLogicalSize(usableHeight: 120);
        Assert.Equal(700.0, implausible.Height);

        // 4K 200% DPI work area (3840x2080 physical = 1920x1040 logical) -> 1200x1400 centered.
        var work4k = new PixelRect(0, 0, 3840, 2080);
        var centered = MainWindowMetrics.CenteredPixelRect(work4k, dpiScale: 2.0);
        Assert.Equal(1200, centered.Width);
        Assert.Equal(1400, centered.Height);
        Assert.Equal(1320, centered.X);
        Assert.Equal(340, centered.Y);

        // Re-clamping preserves dragged top-left when inside workArea and clamps when off-edge.
        var dragged = new PixelRect(3200, 1200, 1200, 1400);
        var reclamped = MainWindowMetrics.ReclampedPixelRect(dragged, work4k, dpiScale: 2.0);
        Assert.Equal(2640, reclamped.X);
        Assert.Equal(680, reclamped.Y);
        Assert.Equal(1200, reclamped.Width);
        Assert.Equal(1400, reclamped.Height);
    }

    [Fact]
    public void MainWindowRouter_TracksBackStackAndSidebarRoot()
    {
        var router = new MainWindowRouter(MainWindowRoute.Settings);
        Assert.Equal(MainWindowRoute.Settings, router.CurrentRoute);
        Assert.False(router.CanNavigateBack);
        Assert.Equal(MainWindowRoute.Settings, router.SidebarRoot);

        router.Navigate(MainWindowRoute.PasteboardSettings);
        router.Navigate(MainWindowRoute.SourceControl);
        Assert.True(router.CanNavigateBack);
        Assert.Equal(MainWindowRoute.SourceControl, router.CurrentRoute);
        Assert.Equal(MainWindowRoute.Settings, router.SidebarRoot);
        Assert.Equal("source_control_settings", MainWindowRouteMetadata.TitleKey(router.CurrentRoute));

        router.NavigateBack();
        Assert.Equal(MainWindowRoute.PasteboardSettings, router.CurrentRoute);
        Assert.True(router.CanNavigateBack);

        router.NavigateAndClearStack(MainWindowRoute.About);
        Assert.Equal(MainWindowRoute.About, router.CurrentRoute);
        Assert.False(router.CanNavigateBack);
        Assert.Equal(MainWindowRoute.About, router.SidebarRoot);
    }

    [Fact]
    public void SettingsStore_UpdatesViaHostEnforcesMonotonicRevisionsAndManagesSourceExclusions()
    {
        var dispatcher = new ManualUiDispatcher();
        var host = new FakeHost();
        using var store = new SettingsStore(dispatcher);

        // Detached writes fail safely without mutating snapshot.
        Assert.False(store.Update(new SettingsPatch(ThemeMode: ThemeMode.Dark)));
        Assert.NotNull(store.LastErrorMessage);

        store.Attach(host);
        Assert.True(store.IsAttached);
        Assert.Null(store.LastErrorMessage);
        Assert.Equal(1UL, store.Snapshot.Revision);

        // Valid host update advances revision.
        Assert.True(store.Update(new SettingsPatch(ThemeMode: ThemeMode.Dark, SearchWindowHeight: 360)));
        Assert.Equal(ThemeMode.Dark, store.Snapshot.ThemeMode);
        Assert.Equal(360u, store.Snapshot.SearchWindowHeight);
        Assert.Equal(2UL, store.Snapshot.Revision);

        // Stale background callback with older revision is ignored.
        host.LastSettingsListener!.OnSnapshot(store.Snapshot with { Revision = 1, ThemeMode = ThemeMode.Light });
        dispatcher.DrainAll();
        Assert.Equal(ThemeMode.Dark, store.Snapshot.ThemeMode);

        // Source exclusions & case-insensitive patterns dedup.
        Assert.True(store.AddSourceExclusion("1Password"));
        Assert.False(store.AddSourceExclusion("1Password"));
        Assert.Equal(["1Password"], store.Snapshot.SourceExclusions);

        Assert.True(store.AddSourceExclusionPattern(" KeePass "));
        Assert.False(store.AddSourceExclusionPattern("keepass"));
        Assert.Equal(["KeePass"], store.Snapshot.SourceExclusionPatterns);

        Assert.True(store.RemoveSourceExclusion("1Password"));
        Assert.Empty(store.Snapshot.SourceExclusions);

        Assert.True(store.RemoveSourceExclusionPattern("KeePass"));
        Assert.Empty(store.Snapshot.SourceExclusionPatterns);

        store.Detach();
        Assert.True(host.LastSettingsSubscription!.Cancelled);
    }

    [Fact]
    public void NotificationStore_EnqueuesCapsAtFiveDismissesAndAutoExpires()
    {
        var dispatcher = new ManualUiDispatcher();
        var pendingDelays = new List<TaskCompletionSource>();
        using var store = new NotificationStore(
            dispatcher,
            delayAsync: (_, ct) =>
            {
                var tcs = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
                ct.Register(() => tcs.TrySetCanceled(ct));
                pendingDelays.Add(tcs);
                return tcs.Task;
            });

        var host = new FakeHost();
        store.Attach(host);

        for (ulong i = 1; i <= 7; i++)
        {
            host.LastNotificationListener!.OnNotification(new UiNotification(
                Id: i,
                Title: $"Toast {i}",
                Message: null,
                MessageType: NotificationMessageType.Info,
                DurationMs: 3000));
        }

        dispatcher.DrainAll();
        Assert.Equal(NotificationStore.MaxActiveToasts, store.ActiveToasts.Count);
        Assert.Equal(7UL, store.ActiveToasts[0].Id);
        Assert.Equal(3UL, store.ActiveToasts[^1].Id);

        // Complete expiry for Toast 7 (last delay scheduled).
        pendingDelays[^1].TrySetResult();
        // Give continuation a brief moment to enqueue onto ManualUiDispatcher.
        SpinWait.SpinUntil(() => dispatcher.PendingCount > 0, TimeSpan.FromSeconds(2));
        dispatcher.DrainAll();
        Assert.DoesNotContain(store.ActiveToasts, t => t.Id == 7UL);

        store.Dismiss(6UL);
        Assert.DoesNotContain(store.ActiveToasts, t => t.Id == 6UL);

        store.Detach();
        Assert.True(host.LastNotificationSubscription!.Cancelled);
    }

    [Fact]
    public void FontUriHelperAndSourceExclusionHelper_RoundTripAndFilterCorrectly()
    {
        var uri = FontUriHelper.SystemFontUri("Segoe UI Variable");
        Assert.Equal("system:Segoe%20UI%20Variable", uri);
        Assert.Equal("Segoe UI Variable", FontUriHelper.FamilyNameFromUri(uri));
        Assert.Equal("Default", FontUriHelper.DisplayNameForUri(""));
        Assert.Null(FontUriHelper.FamilyNameFromUri("file:///legacy/font.ttf"));

        var fonts = FontUriHelper.BuildSelectableFonts(["@VerticalFont", "Consolas", "Arial", "consolas", ".Private"]);
        Assert.Equal(["Default", "Arial", "Consolas"], fonts.Select(f => f.Name).ToArray());

        var merged = SourceExclusionHelper.MergeCandidates(
            historySources: ["Notepad", "1Password", "Code"],
            runningApps: ["Code", "Explorer", ""],
            exclusions: ["1Password"]);
        Assert.Equal(["Code", "Explorer", "Notepad"], merged);

        Assert.Equal("KeePassXC", SourceExclusionHelper.ResolveExeSourceName(@"C:\Program Files\KeePassXC\KeePassXC.exe"));
        Assert.Null(SourceExclusionHelper.ResolveExeSourceName(@"C:\Notes\readme.txt"));
    }

    [Fact]
    public void MainWindowRouter_SupportsParameterizedDeviceDetailRoutes()
    {
        var router = new MainWindowRouter(MainWindowRoute.Devices);
        Assert.Equal(MainWindowRoute.Devices, router.CurrentRoute);
        Assert.Null(router.CurrentParameter);
        Assert.False(router.CanNavigateBack);

        router.Navigate(MainWindowRoute.DeviceDetail, "peer-1");
        Assert.Equal(MainWindowRoute.DeviceDetail, router.CurrentRoute);
        Assert.Equal("peer-1", router.CurrentParameter);
        Assert.Equal(MainWindowRoute.Devices, router.SidebarRoot);
        Assert.Equal("device_detail", MainWindowRouteMetadata.TitleKey(router.CurrentRoute));
        Assert.True(router.CanNavigateBack);

        router.Navigate(MainWindowRoute.NearbyDeviceDetail, "nearby-2");
        Assert.Equal(MainWindowRoute.NearbyDeviceDetail, router.CurrentRoute);
        Assert.Equal("nearby-2", router.CurrentParameter);
        Assert.Equal(MainWindowRoute.Devices, router.SidebarRoot);
        Assert.Equal("nearby_device_detail", MainWindowRouteMetadata.TitleKey(router.CurrentRoute));

        router.NavigateBack();
        Assert.Equal(MainWindowRoute.DeviceDetail, router.CurrentRoute);
        Assert.Equal("peer-1", router.CurrentParameter);

        router.NavigateAndClearStack(MainWindowRoute.PairingCode);
        Assert.Equal(MainWindowRoute.PairingCode, router.CurrentRoute);
        Assert.Null(router.CurrentParameter);
        Assert.False(router.CanNavigateBack);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void PairingTokenCardLogic_FiltersVisibleSelfDismissingAndComputesProgress()
    {
        var sessions = new PairingSessionViewModel[]
        {
            new("acc-pin", PairingRole.Acceptor, "Mac", "m1", "AA11", "123456", 35_000, 1, PairingSessionState.PinAvailable, 100),
            new("acc-trusted", PairingRole.Acceptor, "iPhone", "m2", "BB22", null, 0, 1, PairingSessionState.Trusted, 101),
            new("acc-cancelled", PairingRole.Acceptor, "Linux", "m3", "CC33", null, 0, 1, PairingSessionState.Cancelled, 102),
            new("acc-rejected", PairingRole.Acceptor, "iPad", "m4", "DD44", null, 0, 1, PairingSessionState.Rejected, 103),
            new("acc-expired", PairingRole.Acceptor, "Android", "m5", "EE55", null, 0, 1, PairingSessionState.Expired, 104),
            new("init-pin", PairingRole.Initiator, "Win", "m6", "FF66", null, 35_000, 1, PairingSessionState.PinAvailable, 105),
        };

        var visible = PairingTokenCardLogic.VisibleTokenCardSessions(sessions);
        Assert.Equal(["acc-pin", "acc-expired"], visible.Select(static s => s.SessionId).ToArray());

        var selfDismissing = PairingTokenCardLogic.SelfDismissingSessionIds(sessions);
        Assert.Equal(["acc-trusted", "acc-cancelled"], selfDismissing.ToArray());

        Assert.Equal(0, PairingTokenCardLogic.SecondsUntil(10_000, 10_000));
        Assert.Equal(0, PairingTokenCardLogic.SecondsUntil(9_500, 10_000));
        Assert.Equal(1, PairingTokenCardLogic.SecondsUntil(10_001, 10_000));
        Assert.Equal(30, PairingTokenCardLogic.SecondsUntil(40_000, 10_000));

        Assert.Equal(0.0, PairingTokenCardLogic.PinProgress(0));
        Assert.Equal(0.5, PairingTokenCardLogic.PinProgress(15));
        Assert.Equal(1.0, PairingTokenCardLogic.PinProgress(45));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void PairingCodeMetrics_ClampsDisplaySizeAndExpiryCountdown()
    {
        Assert.Equal(120.0, PairingCodeMetrics.QrDisplaySize(100.0));
        Assert.Equal(260.0, PairingCodeMetrics.QrDisplaySize(400.0));
        Assert.Equal(320.0, PairingCodeMetrics.QrDisplaySize(800.0));

        // Loading state (expiresAt <= 0) shows 30 so countdown never flashes 0.
        Assert.Equal(30, PairingCodeMetrics.QrSecondsRemaining(0, 1_000_000));
        Assert.Equal(30, PairingCodeMetrics.QrSecondsRemaining(-1, 1_000_000));
        Assert.Equal(12, PairingCodeMetrics.QrSecondsRemaining(1_011_200, 1_000_000));
        Assert.Equal(30, PairingCodeMetrics.QrSecondsRemaining(1_045_000, 1_000_000));
        Assert.Equal(0, PairingCodeMetrics.QrSecondsRemaining(999_000, 1_000_000));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void DevicesInputValidation_SanitizesAndValidatesIpPortAndPin()
    {
        Assert.Equal("192.168.0.10", DevicesInputValidation.FormatIpInput("192.168.0.10abc"));
        Assert.Equal("123.456.789.012", DevicesInputValidation.FormatIpInput("123.456.789.012345"));
        Assert.True(DevicesInputValidation.IsValidIpv4("192.168.1.25"));
        Assert.True(DevicesInputValidation.IsValidIpv4("0.0.0.0"));
        Assert.False(DevicesInputValidation.IsValidIpv4("192.168.001.10"));
        Assert.False(DevicesInputValidation.IsValidIpv4("01.2.3.4"));
        Assert.False(DevicesInputValidation.IsValidIpv4("192.168.00.1"));
        Assert.False(DevicesInputValidation.IsValidIpv4("256.1.1.1"));
        Assert.False(DevicesInputValidation.IsValidIpv4("192.168.1"));
        Assert.False(DevicesInputValidation.IsValidIpv4("192.168.1."));

        // Preserves 5-digit out-of-range numbers without silently rewriting them, rejected by ParseValidPort.
        Assert.Equal("99999", DevicesInputValidation.SanitizePortInput("99999x"));
        Assert.Null(DevicesInputValidation.ParseValidPort("99999"));
        Assert.Null(DevicesInputValidation.ParseValidPort("0"));
        Assert.Equal((ushort)13129, DevicesInputValidation.ParseValidPort("13129"));
        Assert.Equal((ushort)65535, DevicesInputValidation.ParseValidPort("65535"));

        Assert.Equal("482910", DevicesInputValidation.SanitizePinInput("48-29 1099"));
    }

    [Fact]
    public void TokenAutoConfirmGate_ConsumesOnlyOnceAndRespectsManualSubmission()
    {
        var gate = new TokenAutoConfirmGate();
        Assert.False(gate.TryConsume(false));
        Assert.False(gate.Consumed);

        Assert.True(gate.TryConsume(true));
        Assert.True(gate.Consumed);

        Assert.False(gate.TryConsume(false));
        Assert.False(gate.TryConsume(true));

        var manualGate = new TokenAutoConfirmGate();
        manualGate.MarkConsumed();
        Assert.True(manualGate.Consumed);
        Assert.False(manualGate.TryConsume(true));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public async Task DevicesStore_HandlesRemoteWakeupAutoDismissAndFifoLifecycleAcrossLateAttach()
    {
        var dispatcher = new ManualUiDispatcher();
        var host = new FakeHost();
        using var store = new DevicesStore(dispatcher);

        var wakeupCount = 0;
        store.RequestShowMainWindow += () => wakeupCount++;

        // Activate before Attach(host): desired state must survive and execute once host attaches.
        store.SetLocalPairingAcceptanceActive(true);
        store.SetPairingQrActive(true);
        Assert.Empty(host.RecordedDeviceCommands);

        store.Attach(host);
        await store.FlushQueuedCommandsAsync();

        var commandsAfterAttach = host.RecordedDeviceCommands.ToArray();
        Assert.Contains("v3_open_window", commandsAfterAttach);
        Assert.Contains("qr_start", commandsAfterAttach);

        // Remote `/sync/showPairingCode` seq bump triggers Main Window wakeup.
        var baseSnap = host.CurrentDevices();
        host.LastDevicesListener!.OnDevicesChanged(baseSnap with { Revision = 2, ShowPairingCodeSeq = 1 });
        dispatcher.DrainAll();
        Assert.Equal(1, wakeupCount);

        // Incoming acceptor session triggers wakeup; Trusted acceptor session auto-dismisses.
        var acceptorPin = new PairingSessionViewModel(
            "acc-1", PairingRole.Acceptor, "MacBook", "mac-1", "11AA 22BB",
            "654321", 50_000, 1, PairingSessionState.PinAvailable, 100);
        var acceptorTrusted = new PairingSessionViewModel(
            "acc-2", PairingRole.Acceptor, "iPhone", "ios-1", "33CC 44DD",
            null, 0, 1, PairingSessionState.Trusted, 101);
        host.LastDevicesListener.OnDevicesChanged(baseSnap with
        {
            Revision = 3,
            ShowPairingCodeSeq = 1,
            PairingSessions = [acceptorPin, acceptorTrusted],
        });
        dispatcher.DrainAll();
        Assert.Equal(2, wakeupCount);

        SpinWait.SpinUntil(() => host.DismissedPairingSessionIds.Contains("acc-2"), TimeSpan.FromSeconds(2));
        Assert.Contains("acc-2", host.DismissedPairingSessionIds);

        // Out-of-order older revision is ignored.
        host.LastDevicesListener.OnDevicesChanged(baseSnap with { Revision = 2, ShowPairingCodeSeq = 99 });
        dispatcher.DrainAll();
        Assert.Equal(3UL, store.Snapshot.Revision);
        Assert.Equal(2, wakeupCount);

        // Deactivating closes acceptance window & stops QR in FIFO order.
        store.SetLocalPairingAcceptanceActive(false);
        store.SetPairingQrActive(false);
        await store.FlushQueuedCommandsAsync();

        var allCommands = host.RecordedDeviceCommands.ToArray();
        Assert.True(Array.IndexOf(allCommands, "v3_open_window") < Array.LastIndexOf(allCommands, "v3_close_window"));
        Assert.True(Array.IndexOf(allCommands, "qr_start") < Array.LastIndexOf(allCommands, "qr_stop"));

        store.Detach();
        Assert.True(host.LastDevicesSubscription!.Cancelled);
    }

    [Fact]
    public void QrCodeBitmapRenderer_RendersCrispBgraWithWhiteQuietZone()
    {
        Assert.Null(QrCodeBitmapRenderer.Render(null));
        Assert.Null(QrCodeBitmapRenderer.Render(string.Empty));

        // Synthetic 3x3 diagonal matrix rendered to 110x110 with 4-module quiet zone:
        // total modules = 3 + 8 = 11 -> multiple = 10 px/module, drawWidth = 30, leftPadding = 40.
        var matrix = new bool[3, 3];
        matrix[0, 0] = true;
        matrix[1, 1] = true;
        matrix[2, 2] = true;
        var synthetic = QrCodeBitmapRenderer.RenderMatrix(matrix, pixelSize: 110, quietZoneModules: 4);
        Assert.NotNull(synthetic);
        Assert.Equal(110, synthetic!.Width);
        Assert.Equal(110, synthetic.Height);
        Assert.Equal(110 * 110 * 4, synthetic.BgraPixels.Length);

        // Top-left corner (0, 0) is inside the white quiet zone.
        Assert.Equal((byte)0xFF, synthetic.BgraPixels[0]);
        Assert.Equal((byte)0xFF, synthetic.BgraPixels[1]);
        Assert.Equal((byte)0xFF, synthetic.BgraPixels[2]);
        Assert.Equal((byte)0xFF, synthetic.BgraPixels[3]);

        // Pixel (40, 40) is the top-left of module (0, 0) -> pure black opaque.
        var blackIdx = (40 * 110 + 40) * 4;
        Assert.Equal((byte)0x00, synthetic.BgraPixels[blackIdx]);
        Assert.Equal((byte)0x00, synthetic.BgraPixels[blackIdx + 1]);
        Assert.Equal((byte)0x00, synthetic.BgraPixels[blackIdx + 2]);
        Assert.Equal((byte)0xFF, synthetic.BgraPixels[blackIdx + 3]);

        // Real Base64 sync payload renders cleanly at 512x512 with pure white outer border and dark modules.
        var rendered = QrCodeBitmapRenderer.Render("eyJ2IjoxLCJob3N0IjoiMTkyLjE2OC4xLjEwIiwicG9ydCI6MTMxMjl9");
        Assert.NotNull(rendered);
        Assert.Equal(PairingCodeMetrics.QrBitmapSize, rendered!.Width);
        Assert.Equal(PairingCodeMetrics.QrBitmapSize, rendered.Height);
        Assert.True(rendered.ModuleCount >= 21);

        var hasBlack = false;
        var hasWhite = false;
        for (var i = 0; i < rendered.BgraPixels.Length; i += 4)
        {
            if (rendered.BgraPixels[i] == 0x00) hasBlack = true;
            if (rendered.BgraPixels[i] == 0xFF) hasWhite = true;
            if (hasBlack && hasWhite) break;
        }
        Assert.True(hasBlack && hasWhite);

        // Oversized Byte-mode payload exceeding QR Version 40 EC-L capacity (> 2953 bytes) returns null instead of throwing.
        var oversized = new string('a', 3100);
        Assert.Null(QrCodeBitmapRenderer.Render(oversized));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public async Task DevicesStore_SerializesSyncPermissionUpdatesInFifoOrder()
    {
        var dispatcher = new ManualUiDispatcher();
        var host = new FakeHost();
        using var store = new DevicesStore(dispatcher);
        store.Attach(host);

        store.UpdateAllowSend("peer-1", true);
        store.UpdateAllowSend("peer-1", false);
        store.UpdateAllowSend("peer-1", true);
        store.UpdateAllowReceive("peer-1", false);
        store.UpdateAllowReceive("peer-1", true);

        await store.FlushQueuedCommandsAsync();

        var sendCommands = host.RecordedDeviceCommands
            .Where(static c => c.StartsWith("allow_send:peer-1:", StringComparison.Ordinal))
            .ToArray();
        Assert.Equal(
            ["allow_send:peer-1:True", "allow_send:peer-1:False", "allow_send:peer-1:True"],
            sendCommands);

        var receiveCommands = host.RecordedDeviceCommands
            .Where(static c => c.StartsWith("allow_receive:peer-1:", StringComparison.Ordinal))
            .ToArray();
        Assert.Equal(
            ["allow_receive:peer-1:False", "allow_receive:peer-1:True"],
            receiveCommands);
    }

    [Fact]
    public void DevicesModalLogic_MatchesLogicalAddDeviceInstanceAcrossOverlayAndReplacement()
    {
        var firstAdd = new DevicesDialog.AddDevice();
        var secondAdd = new DevicesDialog.AddDevice();

        // Same logical instance (including while overlaid by UnverifiedDevice): clears on Added.
        Assert.True(DevicesModalLogic.ShouldClearActiveDialogOnAddSuccess(firstAdd, firstAdd, AddDeviceOutcome.Added));
        Assert.False(DevicesModalLogic.ShouldClearActiveDialogOnAddSuccess(firstAdd, firstAdd, AddDeviceOutcome.Unreachable));
        Assert.False(DevicesModalLogic.ShouldClearActiveDialogOnAddSuccess(firstAdd, firstAdd, null));

        // Replaced by a newer AddDevice instance or another dialog: stale completion must not clear it.
        Assert.False(DevicesModalLogic.ShouldClearActiveDialogOnAddSuccess(secondAdd, firstAdd, AddDeviceOutcome.Added));
        Assert.False(DevicesModalLogic.ShouldClearActiveDialogOnAddSuccess(new DevicesDialog.CurrentDevice(), firstAdd, AddDeviceOutcome.Added));
        Assert.False(DevicesModalLogic.ShouldClearActiveDialogOnAddSuccess(null, firstAdd, AddDeviceOutcome.Added));
    }

    [Fact]
    public void WindowsShortcutKeyMapper_CatalogAndDefaultsMatchKotlinWindowsSpec()
    {
        var catalog = WindowsShortcutKeyMapper.DefaultWindowsCatalog();
        Assert.Equal(81, catalog.Length);
        Assert.Equal(81, catalog.Select(k => k.Code).Distinct().Count());
        Assert.Equal(4, catalog.Count(k => k.IsModifier));

        var snapshot = WindowsShortcutKeyMapper.DefaultWindowsSnapshot(catalog);
        Assert.Equal(11, snapshot.Bindings.Length);

        var paste = snapshot.Bindings.Single(b => b.Action == ShortcutAction.Paste);
        Assert.Equal(new[] { "Ctrl", "V" }, paste.Keys.Select(k => k.Label).ToArray());

        var showMain = snapshot.Bindings.Single(b => b.Action == ShortcutAction.ShowMain);
        Assert.Equal(new[] { "Shift", "Win", "," }, showMain.Keys.Select(k => k.Label).ToArray());

        var showSearch = snapshot.Bindings.Single(b => b.Action == ShortcutAction.ShowSearch);
        Assert.Equal(new[] { "Shift", "Win", "Space" }, showSearch.Keys.Select(k => k.Label).ToArray());

        var hideWindow = snapshot.Bindings.Single(b => b.Action == ShortcutAction.HideWindow);
        Assert.Equal(new[] { "Esc" }, hideWindow.Keys.Select(k => k.Label).ToArray());
        Assert.True(WindowsShortcutKeyMapper.IsBareEscapeBinding(hideWindow));

        var showPastePanel = snapshot.Bindings.Single(b => b.Action == ShortcutAction.ShowPastePanel);
        Assert.Empty(showPastePanel.Keys);
    }

    [Fact]
    public void WindowsShortcutKeyMapper_CaptureNormalizesAndValidatesRuntimeDispatchRules()
    {
        var catalog = WindowsShortcutKeyMapper.DefaultWindowsCatalog();

        // Modifier-only press returns live sorted modifiers (Ctrl -> Alt -> Shift -> Win).
        var mods = WindowsShortcutKeyMapper.CaptureOnKeyDown(
            WindowsShortcutKeyMapper.VkRWin,
            ctrl: true,
            alt: false,
            shift: true,
            win: false,
            catalog);
        Assert.NotNull(mods);
        Assert.Equal(new[] { "Ctrl", "Shift", "Win" }, mods!.Select(k => k.Label).ToArray());

        // Non-modifier + modifiers normalizes to canonical order.
        var combo = WindowsShortcutKeyMapper.CaptureOnKeyDown(
            0x54, // VK_T
            ctrl: true,
            alt: true,
            shift: false,
            win: true,
            catalog);
        Assert.NotNull(combo);
        Assert.Equal(new[] { "Ctrl", "Alt", "Win", "T" }, combo!.Select(k => k.Label).ToArray());

        // Unsupported virtual key returns null so existing capture is preserved.
        Assert.Null(WindowsShortcutKeyMapper.CaptureOnKeyDown(0xFF, false, false, false, false, catalog));

        // Win32 RegisterHotKey spec checks.
        var validBinding = new ShortcutBindingViewModel(ShortcutAction.PastePlainText, combo!, false);
        var spec = WindowsShortcutKeyMapper.Win32HotKeySpec(validBinding);
        Assert.Equal(
            new WindowsHotKeySpec(
                WindowsShortcutKeyMapper.ModControl | WindowsShortcutKeyMapper.ModAlt | WindowsShortcutKeyMapper.ModWin,
                0x54),
            spec);

        // Reserved paste conflict or HideWindow/Paste actions never register a global Win32 hotkey.
        Assert.Null(WindowsShortcutKeyMapper.Win32HotKeySpec(validBinding with { HasReservedPasteConflict = true }));
        Assert.Null(WindowsShortcutKeyMapper.Win32HotKeySpec(validBinding with { Action = ShortcutAction.HideWindow }));
        Assert.Null(WindowsShortcutKeyMapper.Win32HotKeySpec(validBinding with { Action = ShortcutAction.Paste }));

        // Bare non-function key rejected for global hotkey actions, but F5 is accepted.
        var bareA = WindowsShortcutKeyMapper.Normalize([30], catalog);
        var bareF5 = WindowsShortcutKeyMapper.Normalize([63], catalog);
        var bareEsc = WindowsShortcutKeyMapper.Normalize([WindowsShortcutKeyMapper.VcEscape], catalog);
        Assert.False(WindowsShortcutKeyMapper.IsSupportedBinding(ShortcutAction.ShowSearch, bareA));
        Assert.False(WindowsShortcutKeyMapper.IsSupportedBinding(ShortcutAction.ShowSearch, mods!));
        Assert.True(WindowsShortcutKeyMapper.IsSupportedBinding(ShortcutAction.ShowSearch, bareF5));
        Assert.True(WindowsShortcutKeyMapper.IsSupportedBinding(ShortcutAction.ShowSearch, Array.Empty<ShortcutKeyViewModel>()));

        // HideWindow allows bare Esc or modified key, but rejects modifier-only.
        Assert.True(WindowsShortcutKeyMapper.IsSupportedBinding(ShortcutAction.HideWindow, bareEsc));
        Assert.True(WindowsShortcutKeyMapper.IsSupportedBinding(ShortcutAction.HideWindow, combo!));
        Assert.False(WindowsShortcutKeyMapper.IsSupportedBinding(ShortcutAction.HideWindow, mods!));

        // MatchesKeyDown matches exact chord for HideWindow.
        var hideBinding = new ShortcutBindingViewModel(ShortcutAction.HideWindow, combo!, false);
        Assert.True(WindowsShortcutKeyMapper.MatchesKeyDown(hideBinding, 0x54, ctrl: true, alt: true, shift: false, win: true, catalog));
        Assert.False(WindowsShortcutKeyMapper.MatchesKeyDown(hideBinding, 0x54, ctrl: true, alt: false, shift: false, win: true, catalog));
    }

    [Fact]
    public void ShortcutsStore_AttachMonotonicRevisionEditingAndValidationToastsWork()
    {
        var dispatcher = new ImmediateUiDispatcher();
        var host = new FakeHost();
        var localeStore = new LocaleStore(dispatcher);
        var notificationStore = new NotificationStore(dispatcher);
        using var store = new ShortcutsStore(dispatcher);

        var editingModes = new List<bool>();
        store.EditingModeChanged += editingModes.Add;

        store.Attach(host);
        Assert.True(store.IsAttached);
        Assert.Equal("Ctrl+V", store.PasteShortcutDisplayString);

        // Editing mode transitions suspend/resume hotkeys cleanly.
        store.BeginEditing(ShortcutAction.PastePlainText);
        store.BeginEditing(ShortcutAction.PastePrimaryType);
        store.EndEditing();
        Assert.Equal(new[] { true, false }, editingModes);

        // Monotonic revision ignores stale callbacks from host listener.
        var rev5 = host.ShortcutsSnapshotValue with { Revision = 5 };
        var rev3 = host.ShortcutsSnapshotValue with { Revision = 3 };
        host.ShortcutsSnapshotValue = rev5;
        host.ActiveShortcutsListener!.OnSnapshot(rev5);
        Assert.Equal(5UL, store.Snapshot.Revision);
        host.ActiveShortcutsListener!.OnSnapshot(rev3);
        Assert.Equal(5UL, store.Snapshot.Revision);

        // Invalid bare typing key rejected with error toast without calling host.
        var bareA = WindowsShortcutKeyMapper.Normalize([30], store.KeyCatalog);
        Assert.False(store.SubmitCapturedKeys(ShortcutAction.PastePlainText, bareA, localeStore, notificationStore));
        Assert.Equal(NotificationMessageType.Error, notificationStore.ActiveToasts[0].MessageType);
        Assert.Contains("modifier", notificationStore.ActiveToasts[0].Title, StringComparison.OrdinalIgnoreCase);

        // Reserved paste conflict produces error toast.
        host.OnUpdateShortcut = (_, _) => new ShortcutUpdateResult.ReservedForPaste();
        var ctrlV = WindowsShortcutKeyMapper.Normalize([WindowsShortcutKeyMapper.VcControl, WindowsShortcutKeyMapper.VcV], store.KeyCatalog);
        Assert.False(store.SubmitCapturedKeys(ShortcutAction.PastePlainText, ctrlV, localeStore, notificationStore));
        Assert.Equal(NotificationMessageType.Error, notificationStore.ActiveToasts[0].MessageType);
        Assert.Contains("reserved", notificationStore.ActiveToasts[0].Title, StringComparison.OrdinalIgnoreCase);

        // Already-assigned conflict names the conflicting action.
        host.OnUpdateShortcut = (_, _) => new ShortcutUpdateResult.AlreadyAssigned(ShortcutAction.ShowSearch);
        var shiftWinSpace = WindowsShortcutKeyMapper.Normalize(
            [WindowsShortcutKeyMapper.VcShift, WindowsShortcutKeyMapper.VcMeta, WindowsShortcutKeyMapper.VcSpace],
            store.KeyCatalog);
        Assert.False(store.SubmitCapturedKeys(ShortcutAction.PastePlainText, shiftWinSpace, localeStore, notificationStore));
        Assert.Contains("Show or hide search window", notificationStore.ActiveToasts[0].Title, StringComparison.Ordinal);

        // OS-level registration probe rejects shortcuts already taken by Windows/other apps without persisting.
        var updateCalls = 0;
        host.OnUpdateShortcut = (_, _) =>
        {
            updateCalls++;
            return new ShortcutUpdateResult.Updated(host.ShortcutsSnapshotValue);
        };
        store.CanRegisterGlobalShortcut = (_, _) => false;
        var ctrlShiftT = WindowsShortcutKeyMapper.Normalize([WindowsShortcutKeyMapper.VcControl, WindowsShortcutKeyMapper.VcShift, 20], store.KeyCatalog);
        Assert.False(store.SubmitCapturedKeys(ShortcutAction.PastePlainText, ctrlShiftT, localeStore, notificationStore));
        Assert.Equal(0, updateCalls);
        Assert.Empty(store.Keys(ShortcutAction.PastePlainText));
        Assert.Equal(NotificationMessageType.Error, notificationStore.ActiveToasts[0].MessageType);
        Assert.Contains("Ctrl+Shift+T", notificationStore.ActiveToasts[0].Title, StringComparison.Ordinal);

        // Failed registration state tracking notifies listeners when startup/sync registration fails.
        var regNotifications = 0;
        store.RegistrationStateChanged += () => regNotifications++;
        store.SetRegistrationFailedActions([ShortcutAction.ShowSearch]);
        Assert.True(store.IsRegistrationFailed(ShortcutAction.ShowSearch));
        Assert.False(store.IsRegistrationFailed(ShortcutAction.ShowMain));
        Assert.Equal(1, regNotifications);
        store.SetRegistrationFailedActions([]);
        Assert.False(store.IsRegistrationFailed(ShortcutAction.ShowSearch));
        Assert.Equal(2, regNotifications);

        // Valid combination succeeds once OS probe accepts it.
        store.CanRegisterGlobalShortcut = (_, _) => true;
        host.OnUpdateShortcut = null;
        Assert.True(store.SubmitCapturedKeys(ShortcutAction.PastePlainText, ctrlShiftT, localeStore, notificationStore));
        Assert.Equal(new[] { "Ctrl", "Shift", "T" }, store.Keys(ShortcutAction.PastePlainText).Select(k => k.Label).ToArray());

        // Empty capture clears the binding.
        Assert.True(store.SubmitCapturedKeys(ShortcutAction.PastePlainText, Array.Empty<ShortcutKeyViewModel>(), localeStore, notificationStore));
        Assert.Empty(store.Keys(ShortcutAction.PastePlainText));

        store.Detach();
        Assert.True(host.LastShortcutsSubscription!.IsCancelled);
        Assert.True(host.LastShortcutsSubscription.IsDisposed);
    }

    [Fact]
    public async Task PasteActionController_GlobalShortcutPasteWaitsForModifierReleaseAndSendsConfiguredSpec()
    {
        var dispatcher = new ImmediateUiDispatcher();
        var keystrokes = new FakeKeystrokeDispatcher();
        var controller = new PasteActionController(dispatcher, keystrokes);
        var host = new FakeHost();

        // 1. No item available -> completes cleanly without injecting keystrokes.
        host.OnPrepareShortcutPaste = _ => null;
        var noItemTcs = new TaskCompletionSource<ShortcutPasteDispatchResult>(TaskCreationOptions.RunContinuationsAsynchronously);
        Assert.True(controller.PerformGlobalShortcutPaste(
            ShortcutPasteKind.RemoteLast,
            host,
            WindowsPasteKeySpec.DefaultCtrlV,
            areShortcutModifiersDown: () => false,
            onBeforeSendKeystroke: null,
            onComplete: r => noItemTcs.TrySetResult(r)));
        Assert.IsType<ShortcutPasteDispatchResult.NoItemAvailable>(await noItemTcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.Equal(0, keystrokes.CtrlVCount);

        // 2. Waits until held modifiers release, checks foreground target, calls suppression hook, and sends custom paste chord.
        host.OnPrepareShortcutPaste = _ => new PasteWriteOutcome(PasteId: 1, WrittenToClipboard: true, ReadyToPaste: true);
        var pollCount = 0;
        var suppressed = false;
        var customSpec = new WindowsPasteKeySpec([WindowsShortcutKeyMapper.VkShift], 0x2D); // Shift+Insert
        var pastedTcs = new TaskCompletionSource<ShortcutPasteDispatchResult>(TaskCreationOptions.RunContinuationsAsynchronously);
        Assert.True(controller.PerformGlobalShortcutPaste(
            ShortcutPasteKind.PlainText,
            host,
            customSpec,
            areShortcutModifiersDown: () => Interlocked.Increment(ref pollCount) < 3,
            onBeforeSendKeystroke: () => suppressed = true,
            onComplete: r => pastedTcs.TrySetResult(r),
            isTargetForeground: () => true,
            modifierReleaseTimeout: TimeSpan.FromMilliseconds(500),
            modifierPollInterval: TimeSpan.FromMilliseconds(5),
            releaseSettleDelay: TimeSpan.FromMilliseconds(5)));

        Assert.IsType<ShortcutPasteDispatchResult.PastedAutomatically>(await pastedTcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.True(pollCount >= 3);
        Assert.True(suppressed);
        Assert.Single(keystrokes.SentSpecs);
        Assert.Equal(0x2D, keystrokes.SentSpecs[0].TriggerVirtualKey);

        // 3. Modifiers still held after timeout -> skips SendInput and falls back to CopiedManualPasteRequired.
        var countBeforeTimeout = keystrokes.SentSpecs.Count;
        var heldTimeoutTcs = new TaskCompletionSource<ShortcutPasteDispatchResult>(TaskCreationOptions.RunContinuationsAsynchronously);
        Assert.True(controller.PerformGlobalShortcutPaste(
            ShortcutPasteKind.PlainText,
            host,
            WindowsPasteKeySpec.DefaultCtrlV,
            areShortcutModifiersDown: () => true,
            onBeforeSendKeystroke: null,
            onComplete: r => heldTimeoutTcs.TrySetResult(r),
            isTargetForeground: () => true,
            modifierReleaseTimeout: TimeSpan.FromMilliseconds(30),
            modifierPollInterval: TimeSpan.FromMilliseconds(5),
            releaseSettleDelay: TimeSpan.Zero));
        Assert.IsType<ShortcutPasteDispatchResult.CopiedManualPasteRequired>(await heldTimeoutTcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.Equal(countBeforeTimeout, keystrokes.SentSpecs.Count);

        // 4. Foreground window changed before send -> skips SendInput and falls back to CopiedManualPasteRequired.
        var focusChangedTcs = new TaskCompletionSource<ShortcutPasteDispatchResult>(TaskCreationOptions.RunContinuationsAsynchronously);
        Assert.True(controller.PerformGlobalShortcutPaste(
            ShortcutPasteKind.PlainText,
            host,
            WindowsPasteKeySpec.DefaultCtrlV,
            areShortcutModifiersDown: () => false,
            onBeforeSendKeystroke: null,
            onComplete: r => focusChangedTcs.TrySetResult(r),
            isTargetForeground: () => false,
            releaseSettleDelay: TimeSpan.Zero));
        Assert.IsType<ShortcutPasteDispatchResult.CopiedManualPasteRequired>(await focusChangedTcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.Equal(countBeforeTimeout, keystrokes.SentSpecs.Count);

        // 5. Keystroke failure degrades to CopiedManualPasteRequired.
        keystrokes.ShouldSucceed = false;
        var fallbackTcs = new TaskCompletionSource<ShortcutPasteDispatchResult>(TaskCreationOptions.RunContinuationsAsynchronously);
        Assert.True(controller.PerformGlobalShortcutPaste(
            ShortcutPasteKind.LocalLast,
            host,
            WindowsPasteKeySpec.DefaultCtrlV,
            areShortcutModifiersDown: () => false,
            onBeforeSendKeystroke: null,
            onComplete: r => fallbackTcs.TrySetResult(r),
            isTargetForeground: () => true,
            releaseSettleDelay: TimeSpan.Zero));
        Assert.IsType<ShortcutPasteDispatchResult.CopiedManualPasteRequired>(await fallbackTcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));
    }

    [Fact]
    public void ThemePaletteHelper_ResolvesLiveSystemDarkDetectionAndTransitions()
    {
        // UISettings Foreground luminance: white foreground => Dark OS mode; black foreground => Light OS mode.
        Assert.True(ThemePaletteHelper.IsLightForegroundRgb(255, 255, 255));
        Assert.True(ThemePaletteHelper.IsLightForegroundRgb(240, 240, 240));
        Assert.False(ThemePaletteHelper.IsLightForegroundRgb(0, 0, 0));
        Assert.False(ThemePaletteHelper.IsLightForegroundRgb(32, 32, 32));

        // Registry HKCU\...\Personalize\AppsUseLightTheme: 0 => Dark, 1 => Light, null => unknown.
        Assert.Equal(true, ThemePaletteHelper.IsAppsUseLightThemeDark(0));
        Assert.Equal(false, ThemePaletteHelper.IsAppsUseLightThemeDark(1));
        Assert.Null(ThemePaletteHelper.IsAppsUseLightThemeDark(null));

        // Switching Light -> System while OS is Dark immediately resolves to Dark.
        Assert.False(ThemePaletteHelper.ResolveIsDark(ThemeMode.Light, isSystemDark: true));
        Assert.True(ThemePaletteHelper.ResolveIsDark(ThemeMode.System, isSystemDark: true));
        Assert.False(ThemePaletteHelper.Resolve(ThemeMode.Light, isSystemDark: true).IsDark);
        Assert.True(ThemePaletteHelper.Resolve(ThemeMode.System, isSystemDark: true).IsDark);

        // Switching Dark -> System while OS is Light immediately resolves to Light.
        Assert.True(ThemePaletteHelper.ResolveIsDark(ThemeMode.Dark, isSystemDark: false));
        Assert.False(ThemePaletteHelper.ResolveIsDark(ThemeMode.System, isSystemDark: false));
        Assert.True(ThemePaletteHelper.Resolve(ThemeMode.Dark, isSystemDark: false).IsDark);
        Assert.False(ThemePaletteHelper.Resolve(ThemeMode.System, isSystemDark: false).IsDark);
    }

    [Fact]
    public void SystemThemeTracker_SyncQueryBeforeQueuedRefreshDoesNotSwallowNotification()
    {
        var liveIsDark = false;
        var tracker = new SystemThemeTracker(() => liveIsDark);
        var received = new List<bool>();
        tracker.SystemThemeChanged += isDark => received.Add(isDark);

        // OS switches Light -> Dark; Search Window synchronously queries before queued Refresh runs.
        liveIsDark = true;
        Assert.True(tracker.QueryIsSystemDark());
        Assert.Empty(received);

        // Queued Refresh must still notify all subscribers (e.g. Management Window).
        Assert.True(tracker.Refresh());
        Assert.Equal([true], received);

        // Duplicate Refresh (e.g. both UISettings and WM_SETTINGCHANGE) must not double-fire.
        Assert.False(tracker.Refresh());
        Assert.Single(received);

        // Same sequence in reverse: Dark -> Light with synchronous query ahead of Refresh.
        liveIsDark = false;
        Assert.False(tracker.QueryIsSystemDark());
        Assert.True(tracker.Refresh());
        Assert.Equal([true, false], received);
    }

    // =========================================================================
    // Storage Management, Migration, Export & Import Tests
    // =========================================================================

    [Fact]
    public void StorageHelpers_CleanTimeOptionsByteFormattingAndArchiveExtensionMatchKotlin()
    {
        var options = StorageStore.LoadCleanTimeOptions();
        Assert.Equal(16, options.Length);
        Assert.Equal(1, options[0].Days);
        Assert.Equal("day", options[0].UnitKey);
        Assert.Equal(7, options[6].Days);
        Assert.Equal("week", options[6].UnitKey);
        Assert.Equal(365, options[^1].Days);
        Assert.Equal("year", options[^1].UnitKey);

        Assert.Equal("0 B", StorageStore.FormatBytesFallback(0));
        Assert.Equal("512 B", StorageStore.FormatBytesFallback(512));
        Assert.Equal("1 KB", StorageStore.FormatBytesFallback(1024));
        Assert.Equal("1.5 KB", StorageStore.FormatBytesFallback(1536));
        Assert.Equal("1.7 MB", StorageStore.FormatBytesFallback(1_863_330));

        Assert.True(StorageStore.IsSupportedImportArchivePath(@"C:\exports\backup.data"));
        Assert.True(StorageStore.IsSupportedImportArchivePath(@"C:\exports\BACKUP.DATA"));
        Assert.False(StorageStore.IsSupportedImportArchivePath(@"C:\exports\backup.zip"));
        Assert.False(StorageStore.IsSupportedImportArchivePath(null));

        var textOptions = StorageStore.LoadTextRetentionOptions();
        Assert.Equal(0, textOptions[0].Minutes);
        Assert.Equal("forever", textOptions[0].UnitKey);
        Assert.Contains(textOptions, o => o.Minutes == 1 && o.UnitKey == "minute");
        Assert.Contains(textOptions, o => o.Minutes == 30 && o.UnitKey == "minute");

        var withCustom = StorageStore.LoadTextRetentionOptionsForSelection(7);
        Assert.Equal(textOptions.Length + 1, withCustom.Length);
        Assert.Contains(withCustom, o => o.Minutes == 7 && o.Quantity == 7 && o.UnitKey == "minute");
    }

    [Fact]
    public async Task StorageStore_RefreshesStatisticsClearsUntaggedAndRunsExportImport()
    {
        var dispatcher = new ManualUiDispatcher();
        var host = new FakeHost();
        using var localeStore = new LocaleStore(dispatcher);
        using var notificationStore = new NotificationStore(dispatcher);
        using var store = new StorageStore(dispatcher, delayAsync: (_, _) => Task.CompletedTask);

        store.Attach(host, defaultMaxSyncFileSizeMib: 256);
        Assert.Equal(256, store.ExportMaxFileSizeMib);

        store.RefreshStatistics();
        await WaitUntilAsync(dispatcher, () => store.Statistics is not null);
        Assert.Equal(5, store.Statistics!.PasteCount);
        Assert.Equal("2 KB", store.Statistics.PasteSizeFormatted);

        store.SetTaggedOnlyStatistics(true);
        await WaitUntilAsync(dispatcher, () => store.Statistics?.PasteCount == 2);
        Assert.Equal("512 B", store.Statistics!.PasteSizeFormatted);

        store.OpenClearConfirmDialog();
        Assert.Equal(StorageDialogKind.ClearUntaggedConfirm, store.ActiveDialog);
        store.ClearUntaggedPastes(localeStore, notificationStore);
        await WaitUntilAsync(dispatcher, () => !store.IsClearingUntagged && host.ClearUntaggedCalls == 1);
        Assert.False(store.ShowClearConfirmDialog);
        Assert.Equal(StorageDialogKind.None, store.ActiveDialog);

        // Export flow
        store.ToggleExportKind(PasteKind.Color);
        Assert.DoesNotContain(PasteKind.Color, store.ExportSelectedKinds);
        store.SetExportTaggedOnly(true);
        store.SetExportSizeFilterEnabled(true);
        store.SetExportMaxFileSizeMib(64);
        store.StartExport(@"C:\Temp\exports", notificationStore);
        await WaitUntilAsync(dispatcher, () => !store.IsExporting && host.LastExportRequest is not null);
        Assert.True(host.LastExportRequest!.OnlyTagged);
        Assert.Equal(64L, host.LastExportRequest.MaxFileSizeMib);
        Assert.DoesNotContain(PasteKind.Color, host.LastExportRequest.Kinds);
        Assert.Equal(@"C:\Temp\exports", host.LastExportRequest.ExportDir);

        // Import flow (mirrors PasteImportSelection lifecycle)
        var archivePath = @"C:\Temp\crosspaste-export-123.data";
        store.SelectImportFile(archivePath);
        Assert.Equal(archivePath, store.SelectedImportPath);
        store.StartImport(notificationStore);
        await WaitUntilAsync(dispatcher, () => !store.IsImporting && store.ImportOutcome is not null);
        Assert.Null(store.SelectedImportPath);
        Assert.Equal("crosspaste-export-123.data", store.ImportOutcome!.FileName);
        var completed = Assert.IsType<ImportResult.Completed>(store.ImportOutcome.Result);
        Assert.Equal(3UL, completed.SuccessCount);
        Assert.Equal(4UL, completed.TotalCount);

        store.DismissImportOutcome();
        Assert.Null(store.ImportOutcome);
    }

    [Fact]
    public void StorageStore_LargeFileDestinationValidationRejectsOrPersistsPath()
    {
        var dispatcher = new ManualUiDispatcher();
        var host = new FakeHost
        {
            OnValidateLargeFileDestination = path =>
                path.Contains("managed", StringComparison.OrdinalIgnoreCase)
                    ? "cant_select_child_directory"
                    : null,
        };
        using var localeStore = new LocaleStore(dispatcher);
        using var settingsStore = new SettingsStore(dispatcher);
        using var notificationStore = new NotificationStore(dispatcher);
        using var store = new StorageStore(dispatcher);

        settingsStore.Attach(host);
        store.Attach(host);

        var rejected = store.ValidateAndApplyLargeFileDestination(
            @"C:\Users\demo\.crosspaste\managed",
            settingsStore,
            localeStore,
            notificationStore);
        Assert.False(rejected);
        Assert.Single(notificationStore.ActiveToasts);
        Assert.Equal(NotificationMessageType.Error, notificationStore.ActiveToasts[0].MessageType);
        Assert.Null(notificationStore.ActiveToasts[0].DurationMs);

        var accepted = store.ValidateAndApplyLargeFileDestination(
            @"D:\Downloads\CrossPasteLarge",
            settingsStore,
            localeStore,
            notificationStore);
        Assert.True(accepted);
        Assert.Equal(@"D:\Downloads\CrossPasteLarge", settingsStore.Snapshot.LargeFileDestinationPath);

        Assert.True(store.ResetLargeFileDestination(settingsStore));
        Assert.Equal(string.Empty, settingsStore.Snapshot.LargeFileDestinationPath);
    }

    [Fact]
    public async Task StorageStore_MigrationSuccessAndFailureRecoveryFlows()
    {
        var dispatcher = new ManualUiDispatcher();
        using var localeStore = new LocaleStore(dispatcher);
        using var notificationStore = new NotificationStore(dispatcher);

        // 1. Success path triggers relaunch callback after shutdown_and_migrate.
        var okHost = new FakeHost();
        using var okStore = new StorageStore(dispatcher, delayAsync: (_, _) => Task.CompletedTask);
        okStore.Attach(okHost);
        var relaunched = false;
        okStore.OnRequestRelaunchAfterMigration = () => relaunched = true;

        Assert.True(okStore.ValidateAndStageMigrationPath(@"D:\CrossPasteData", localeStore, notificationStore));
        Assert.Equal(StorageDialogKind.MigrationConfirm, okStore.ActiveDialog);
        okStore.ConfirmMigration(localeStore, notificationStore);

        await WaitUntilAsync(dispatcher, () => relaunched);
        Assert.Equal(@"D:\CrossPasteData", okHost.LastMigratedTargetPath);
        Assert.Null(okStore.PendingMigrationPath);
        Assert.False(okStore.IsMigrating);

        // 2. Pre-shutdown error leaves host running -> no recovery callback, direct persistent error toast.
        var preFailHost = new FakeHost
        {
            OnMigrateStorageAndShutdown = _ => throw new CrossPasteException.InvalidInput("directory_not_empty"),
        };
        using var failStore = new StorageStore(dispatcher, delayAsync: (_, _) => Task.CompletedTask);
        failStore.Attach(preFailHost);
        var recoveredMessages = new List<string>();
        failStore.OnRecoverAfterMigrationFailure = msg => recoveredMessages.Add(msg);

        Assert.True(failStore.ValidateAndStageMigrationPath(@"D:\NonEmpty", localeStore, notificationStore));
        failStore.ConfirmMigration(localeStore, notificationStore);

        await WaitUntilAsync(dispatcher, () => !failStore.IsMigrating && failStore.PendingMigrationPath is null);
        Assert.Empty(recoveredMessages);
        Assert.Equal(NotificationMessageType.Error, notificationStore.ActiveToasts[0].MessageType);
        Assert.Equal("Directory must be empty", notificationStore.ActiveToasts[0].Title);

        // 3. Post-shutdown I/O error stops host -> invokes recovery callback with error message.
        var postFailHost = new FakeHost();
        postFailHost.OnMigrateStorageAndShutdown = _ =>
        {
            postFailHost.Running = false;
            throw new CrossPasteException.InvalidInput("No space left on device");
        };
        failStore.Attach(postFailHost);
        Assert.True(failStore.ValidateAndStageMigrationPath(@"D:\FullDisk", localeStore, notificationStore));
        failStore.ConfirmMigration(localeStore, notificationStore);

        await WaitUntilAsync(dispatcher, () => !failStore.IsMigrating && recoveredMessages.Count == 1);
        Assert.Equal("No space left on device", recoveredMessages[0]);
        Assert.Null(failStore.PendingMigrationPath);
    }

    [Fact]
    public async Task AppLifecycleController_RestartBootsFreshHostAfterStoppedState()
    {
        var dispatcher = new ManualUiDispatcher();
        var startCount = 0;
        var hosts = new List<FakeHost>();

        using var lifecycle = new AppLifecycleController(dispatcher, () =>
        {
            startCount++;
            var h = new FakeHost { InstanceId = $"inst-{startCount}" };
            hosts.Add(h);
            return h;
        });

        HostLifecycleState.Running? r1 = null;
        lifecycle.Start(s =>
        {
            if (s is HostLifecycleState.Running r)
            {
                r1 = r;
            }
        });
        await WaitUntilAsync(dispatcher, () => r1 is not null);
        Assert.Equal("inst-1", r1!.AppInstanceId);

        // Simulate post-shutdown migration failure leaving host stopped
        hosts[0].Running = false;

        HostLifecycleState.Running? r2 = null;
        lifecycle.Restart(s =>
        {
            if (s is HostLifecycleState.Running r)
            {
                r2 = r;
            }
        });
        await WaitUntilAsync(dispatcher, () => r2 is not null);
        Assert.Equal("inst-2", r2!.AppInstanceId);
        Assert.Equal(2, startCount);
        Assert.Equal(1, hosts[0].DisposeCount);
    }

    [Fact]
    public async Task StorageStore_DefersDefaultExportLimitUntilFirstExportOpenAndSkipsStatsDuringMigration()
    {
        var dispatcher = new ManualUiDispatcher();
        var statsCalls = 0;
        var migrationGate = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var migrationEntered = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);

        var host = new FakeHost
        {
            OnGetStorageStatistics = _ =>
            {
                Interlocked.Increment(ref statsCalls);
                return new StorageStatisticsViewModel(
                    PasteCount: 1, PasteSizeBytes: 10, PasteSizeFormatted: "10 B",
                    TextCount: 1, TextSizeBytes: 10, TextSizeFormatted: "10 B",
                    ColorCount: 0, ColorSizeBytes: 0, ColorSizeFormatted: "0 B",
                    UrlCount: 0, UrlSizeBytes: 0, UrlSizeFormatted: "0 B",
                    HtmlCount: 0, HtmlSizeBytes: 0, HtmlSizeFormatted: "0 B",
                    RtfCount: 0, RtfSizeBytes: 0, RtfSizeFormatted: "0 B",
                    ImageCount: 0, ImageSizeBytes: 0, ImageSizeFormatted: "0 B",
                    FileCount: 0, FileSizeBytes: 0, FileSizeFormatted: "0 B");
            },
            OnMigrateStorageAndShutdown = _ =>
            {
                migrationEntered.TrySetResult();
                migrationGate.Task.GetAwaiter().GetResult();
            },
        };

        using var localeStore = new LocaleStore(dispatcher);
        using var notificationStore = new NotificationStore(dispatcher);
        using var store = new StorageStore(dispatcher, delayAsync: (_, _) => Task.CompletedTask);

        // Attach without pinning defaultMaxSyncFileSizeMib so later sync-limit edits take effect on first Export open.
        store.Attach(host);
        store.SyncDefaultExportLimitIfUnset(2048);
        Assert.Equal(2048, store.ExportMaxFileSizeMib);

        // Subsequent sync calls and user edits keep the user's export limit intact.
        store.SyncDefaultExportLimitIfUnset(128);
        Assert.Equal(2048, store.ExportMaxFileSizeMib);
        store.SetExportMaxFileSizeMib(768);
        store.SyncDefaultExportLimitIfUnset(4096);
        Assert.Equal(768, store.ExportMaxFileSizeMib);

        // While migration is active, RefreshStatistics must be suppressed.
        Assert.True(store.ValidateAndStageMigrationPath(@"D:\CrossPasteMigrated", localeStore, notificationStore));
        store.ConfirmMigration(localeStore, notificationStore);
        await migrationEntered.Task.WaitAsync(TimeSpan.FromSeconds(5));
        Assert.True(store.IsMigrating);

        store.RefreshStatistics();
        await Task.Delay(50);
        dispatcher.DrainAll();
        Assert.Equal(0, Volatile.Read(ref statsCalls));

        migrationGate.TrySetResult();
        await WaitUntilAsync(dispatcher, () => !store.IsMigrating);
    }

    [Fact]
    public void MainWindowRouteMetadata_MapsNotificationCenterAndExtensionSubRoutes()
    {
        Assert.Equal("notification_center", MainWindowRouteMetadata.TitleKey(MainWindowRoute.NotificationCenter));
        Assert.Equal(MainWindowRoute.NotificationCenter, MainWindowRouteMetadata.SidebarRoot(MainWindowRoute.NotificationCenter));

        Assert.Equal("mcp_settings", MainWindowRouteMetadata.TitleKey(MainWindowRoute.McpSettings));
        Assert.Equal(MainWindowRoute.Extension, MainWindowRouteMetadata.SidebarRoot(MainWindowRoute.McpSettings));

        Assert.Equal("command_line", MainWindowRouteMetadata.TitleKey(MainWindowRoute.CliTool));
        Assert.Equal(MainWindowRoute.Extension, MainWindowRouteMetadata.SidebarRoot(MainWindowRoute.CliTool));

        Assert.Equal("plugins", MainWindowRouteMetadata.TitleKey(MainWindowRoute.Plugins));
        Assert.Equal(MainWindowRoute.Extension, MainWindowRouteMetadata.SidebarRoot(MainWindowRoute.Plugins));
    }

    [Fact]
    public async Task NotificationStore_LoadsSubscribesClearsAndRespectsMonotonicRevision()
    {
        var dispatcher = new ManualUiDispatcher();
        var notice1 = new SavedNotificationViewModel(
            Id: "n-1",
            TitleKey: "update_available",
            Title: "A new version is available",
            Message: "v3.1.0",
            MessageType: NotificationMessageType.Info,
            CreatedAtMs: 1_700_000_000_000,
            RelativeTime: "Just now");
        var host = new FakeHost
        {
            StoredNotificationCenterSnapshot = new NotificationCenterSnapshot(
                Revision: 2,
                Loaded: true,
                Entries: [notice1],
                HasSavedNotifications: true),
        };

        using var store = new NotificationStore(dispatcher, delayAsync: (_, _) => Task.CompletedTask);
        store.Attach(host);
        await WaitUntilAsync(dispatcher, () => store.IsNotificationCenterLoaded && store.SavedNotifications.Count == 1);

        Assert.True(store.HasSavedNotifications);
        Assert.Single(store.SavedNotifications);
        Assert.Equal("n-1", store.SavedNotifications[0].Id);

        // Stale revision is ignored.
        host.LastNotificationCenterListener!.OnSnapshot(new NotificationCenterSnapshot(
            Revision: 1,
            Loaded: true,
            Entries: Array.Empty<SavedNotificationViewModel>(),
            HasSavedNotifications: false));
        dispatcher.DrainAll();
        Assert.Single(store.SavedNotifications);

        // Newer snapshot updates entries.
        var notice2 = notice1 with { Id = "n-2", RelativeTime = "5 seconds ago" };
        host.LastNotificationCenterListener.OnSnapshot(new NotificationCenterSnapshot(
            Revision: 3,
            Loaded: true,
            Entries: [notice2, notice1],
            HasSavedNotifications: true));
        dispatcher.DrainAll();
        Assert.Equal(2, store.SavedNotifications.Count);

        // Clear all empties list.
        host.StoredNotificationCenterSnapshot = new NotificationCenterSnapshot(
            Revision: 3,
            Loaded: true,
            Entries: [notice2, notice1],
            HasSavedNotifications: true);
        await store.ClearSavedNotificationsAsync();
        dispatcher.DrainAll();
        Assert.Empty(store.SavedNotifications);
        Assert.False(store.HasSavedNotifications);
        Assert.False(store.NotificationCenterClearFailed);

        // Clear failure sets NotificationCenterClearFailed cleanly.
        host.OnClearSavedNotifications = () => throw new InvalidOperationException("disk full");
        await store.ClearSavedNotificationsAsync();
        dispatcher.DrainAll();
        Assert.True(store.NotificationCenterClearFailed);

        store.Detach();
        Assert.True(host.LastNotificationCenterSubscription!.Cancelled);
    }

    [Fact]
    public async Task NotificationStore_LoadFailureSetsFlagAndRecoversOnRetry()
    {
        var dispatcher = new ManualUiDispatcher();
        var shouldFail = true;
        var host = new FakeHost
        {
            OnLoadSavedNotifications = () =>
            {
                if (shouldFail)
                {
                    throw new InvalidOperationException("corrupt json");
                }
                return new NotificationCenterSnapshot(
                    Revision: 1,
                    Loaded: true,
                    Entries: Array.Empty<SavedNotificationViewModel>(),
                    HasSavedNotifications: false);
            },
        };

        using var store = new NotificationStore(dispatcher);
        store.Attach(host);
        await WaitUntilAsync(dispatcher, () => store.NotificationCenterLoadFailed);
        Assert.False(store.IsNotificationCenterLoaded);

        shouldFail = false;
        await store.LoadSavedNotificationsAsync();
        dispatcher.DrainAll();
        Assert.True(store.IsNotificationCenterLoaded);
        Assert.False(store.NotificationCenterLoadFailed);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void ChangelogInlineParser_ParsesBoldBareLinksAndTrailingPunctuation()
    {
        var segments = ChangelogInlineParser.Parse(
            "See **Release Notes** at https://crosspaste.com/docs/changelog. Also (https://github.com/CrossPaste/crosspaste-desktop), and **unclosed");

        Assert.Equal(
            new ChangelogInlineSegment[]
            {
                new ChangelogInlineSegment.Text("See "),
                new ChangelogInlineSegment.Bold("Release Notes"),
                new ChangelogInlineSegment.Text(" at "),
                new ChangelogInlineSegment.Link("https://crosspaste.com/docs/changelog", "https://crosspaste.com/docs/changelog"),
                new ChangelogInlineSegment.Text(". Also ("),
                new ChangelogInlineSegment.Link("https://github.com/CrossPaste/crosspaste-desktop", "https://github.com/CrossPaste/crosspaste-desktop"),
                new ChangelogInlineSegment.Text("), and **unclosed"),
            },
            segments);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void ChangelogEntrySelector_PicksCurrentVersionOrFallsBackToFirst()
    {
        static void AssertEntryEqual(ChangelogEntry expected, ChangelogEntry? actual)
        {
            Assert.NotNull(actual);
            Assert.Equal(expected.Version, actual!.Version);
            Assert.Equal(expected.Date, actual.Date);
            Assert.Equal(expected.Body, actual.Body);
        }

        var v3 = new ChangelogEntry("3.0.0", "2026-11-26", ["## Highlights", "- Native rewrite"]);
        var v2 = new ChangelogEntry("2.3.1", "2026-09-01", ["- Previous release"]);

        var (primary, rest) = ChangelogEntrySelector.Select([v3, v2], "2.3.1");
        AssertEntryEqual(v2, primary);
        Assert.Single(rest);
        AssertEntryEqual(v3, rest[0]);

        var (fallback, fallbackRest) = ChangelogEntrySelector.Select([v3, v2], "9.9.9");
        AssertEntryEqual(v3, fallback);
        Assert.Single(fallbackRest);
        AssertEntryEqual(v2, fallbackRest[0]);
    }

    [Fact]
    public async Task UpdateCheckStore_EvaluatesPrimaryFallbackDismissalAndUpToDate()
    {
        var dispatcher = new ManualUiDispatcher();
        var openedUrls = new List<string>();
        var showMainWindowCount = 0;
        var upToDateMessages = new List<string>();
        var endpoints = new UpdateEndpoints(
            MetadataPropertiesUrl: "https://example.test/metadata.properties",
            VersionApiUrl: "https://example.test/desktop.json",
            ReleasesUrl: "https://example.test/releases",
            MacosAppcastUrl: "https://example.test/appcast-macos.xml",
            WindowsAppcastUrl: "https://example.test/appcast-windows.xml",
            MicrosoftStoreUri: "ms-windows-store://pdp?productId=9P6X7D7DMCCR");

        using var sparkleDriver = new ManualFallbackSparkleDriver();
        var mode = "primary-update";
        var store = new UpdateCheckStore(
            dispatcher,
            url => openedUrls.Add(url),
            getEndpoints: () => endpoints,
            fetchTextAsync: (_, url, _) => Task.FromResult<string?>(mode switch
            {
                "primary-update" when url == endpoints.MetadataPropertiesUrl => "app.version=3.1.0\napp.revision=1",
                "fallback-uptodate" when url == endpoints.VersionApiUrl => "{\"version\":\"3.0.0\",\"revision\":\"1\"}",
                _ => null,
            }),
            evalMetadataProperties: (current, body) =>
                body.Contains("3.1.0", StringComparison.Ordinal)
                    ? new UpdateCheckEvaluation(true, current, "3.1.0", "3.1.0.1", "https://example.test/releases/3.1.0.1")
                    : null,
            evalVersionJson: (current, body) =>
                body.Contains("3.0.0", StringComparison.Ordinal)
                    ? new UpdateCheckEvaluation(false, current, "3.0.0", "3.0.0.1", endpoints.ReleasesUrl)
                    : null,
            sparkleDriver: sparkleDriver);
        store.OnRequestShowMainWindowForUpdate = () => showMainWindowCount++;
        store.OnUserCheckUpToDate = msg => upToDateMessages.Add(msg);

        using var localeStore = new LocaleStore(dispatcher);
        using var notificationStore = new NotificationStore(
            dispatcher,
            delayAsync: (_, ct) => Task.Delay(Timeout.InfiniteTimeSpan, ct));
        var settings = SettingsStore.DefaultSnapshot(appVersion: "3.0.0");

        // Primary endpoint returns newer release -> shows modal + requests main window.
        await store.CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated: true);
        dispatcher.DrainAll();
        Assert.True(store.ShowUpdateDialog);
        Assert.Equal("3.1.0", store.LatestEvaluation?.LatestVersion);
        Assert.Equal(1, showMainWindowCount);

        // Dismissing suppresses background re-prompt for the same version.
        store.DismissDialog();
        Assert.False(store.ShowUpdateDialog);
        await store.CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated: false);
        dispatcher.DrainAll();
        Assert.False(store.ShowUpdateDialog);

        // User-initiated check still re-shows the dialog even if dismissed earlier.
        await store.CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated: true);
        dispatcher.DrainAll();
        Assert.True(store.ShowUpdateDialog);

        // Opening release page closes dialog and launches release URL.
        store.OpenReleasePage();
        Assert.False(store.ShowUpdateDialog);
        Assert.Contains("https://example.test/releases/3.1.0.1", openedUrls);

        // Fallback endpoint reports up-to-date -> pushes toast + invokes up-to-date callback.
        mode = "fallback-uptodate";
        await store.CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated: true);
        dispatcher.DrainAll();
        Assert.False(store.ShowUpdateDialog);
        Assert.Single(upToDateMessages);
        Assert.Single(notificationStore.ActiveToasts);

        // Both endpoints unreachable -> user-initiated opens Releases page directly.
        mode = "offline";
        openedUrls.Clear();
        await store.CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated: true);
        dispatcher.DrainAll();
        Assert.Single(openedUrls);
        Assert.Equal(endpoints.ReleasesUrl, openedUrls[0]);
    }

    [Fact]
    public void UpdateCheckStore_TryValidateHttpUrl_RejectsNonHttpSchemesAndControlChars()
    {
        Assert.True(UpdateCheckStore.TryValidateHttpUrl("https://crosspaste.com/releases", out var httpsUrl));
        Assert.Equal("https://crosspaste.com/releases", httpsUrl);
        Assert.True(UpdateCheckStore.TryValidateHttpUrl("http://example.test/notes", out var httpUrl));
        Assert.Equal("http://example.test/notes", httpUrl);

        foreach (var bad in new[]
        {
            null,
            "",
            "   ",
            "file:///C:/Windows/System32/cmd.exe",
            "ms-msdt:/id PCWDiagnostic",
            "javascript:alert(1)",
            "ftp://files.example.com/pub",
            "https://crosspaste.com/\r\nevil",
        })
        {
            Assert.False(UpdateCheckStore.TryValidateHttpUrl(bad, out _));
        }
    }

    [Fact]
    public void UpdateCheckStore_TryBuildManualProxyUri_HandlesHttpSocksIpv6AndInvalid()
    {
        var baseSettings = SettingsStore.DefaultSnapshot();
        Assert.Null(UpdateCheckStore.TryBuildManualProxyUri(baseSettings));

        var httpProxy = baseSettings with
        {
            UseManualProxy = true,
            ProxyType = "HTTP",
            ProxyHost = "127.0.0.1",
            ProxyPort = "7890",
        };
        Assert.Equal("http://127.0.0.1:7890/", UpdateCheckStore.TryBuildManualProxyUri(httpProxy)?.ToString());

        var socksIpv6 = baseSettings with
        {
            UseManualProxy = true,
            ProxyType = "SOCKS",
            ProxyHost = "::1",
            ProxyPort = "1080",
        };
        Assert.Equal("socks5://[::1]:1080/", UpdateCheckStore.TryBuildManualProxyUri(socksIpv6)?.ToString());

        var bracketedIpv6 = socksIpv6 with { ProxyHost = "[::1]" };
        Assert.Equal("socks5://[::1]:1080/", UpdateCheckStore.TryBuildManualProxyUri(bracketedIpv6)?.ToString());

        var scopedIpv6 = httpProxy with { ProxyHost = "fe80::1%12", ProxyPort = "7890" };
        Assert.False(ProxySettingsHelper.TryValidateManualProxy("fe80::1%12", "7890", out _, out _));
        Assert.Null(UpdateCheckStore.TryBuildManualProxyUri(scopedIpv6));

        var bracketedScopedIpv6 = socksIpv6 with { ProxyHost = "[fe80::1%12]", ProxyPort = "1080" };
        Assert.False(ProxySettingsHelper.TryValidateManualProxy("[fe80::1%12]", "1080", out _, out _));
        Assert.Null(UpdateCheckStore.TryBuildManualProxyUri(bracketedScopedIpv6));

        var dnsProxy = httpProxy with { ProxyHost = "proxy.internal.example" };
        var dnsUri = UpdateCheckStore.TryBuildManualProxyUri(dnsProxy);
        Assert.NotNull(dnsUri);
        Assert.Equal("http://proxy.internal.example:7890/", dnsUri!.ToString());
        Assert.Equal(7890, dnsUri.Port);

        var fqdnProxy = httpProxy with { ProxyHost = "proxy.example.com." };
        Assert.Equal(ManualProxyResolutionStatus.Valid, UpdateCheckStore.ResolveManualProxy(fqdnProxy).Status);
        var fqdnUri = UpdateCheckStore.TryBuildManualProxyUri(fqdnProxy);
        Assert.NotNull(fqdnUri);
        Assert.Equal(7890, fqdnUri!.Port);

        var idnProxy = httpProxy with { ProxyHost = "bücher.example" };
        Assert.Equal(ManualProxyResolutionStatus.Valid, UpdateCheckStore.ResolveManualProxy(idnProxy).Status);
        var idnUri = UpdateCheckStore.TryBuildManualProxyUri(idnProxy);
        Assert.NotNull(idnUri);
        Assert.Equal(7890, idnUri!.Port);

        Assert.Equal(ManualProxyResolutionStatus.Disabled, UpdateCheckStore.ResolveManualProxy(baseSettings).Status);
        Assert.Equal(ManualProxyResolutionStatus.Valid, UpdateCheckStore.ResolveManualProxy(httpProxy).Status);

        var invalidPort = httpProxy with { ProxyPort = "99999" };
        Assert.Null(UpdateCheckStore.TryBuildManualProxyUri(invalidPort));
        Assert.Equal(ManualProxyResolutionStatus.Invalid, UpdateCheckStore.ResolveManualProxy(invalidPort).Status);

        string[] malformedHosts =
        [
            "127.0.0.1/admin",
            "http://127.0.0.1",
            "127.0.0.1:8080",
            "[::1]:1080",
            "user@127.0.0.1",
            "127.0.0.1?a=1",
            "127.0.0.1#frag",
            "127.0.0.1 extra",
            "[::1",
            "fe80::1%eth0",
            "fe80::1%",
            "fe80::1%12%3",
            "127.0.0.1%12",
        ];
        foreach (var badHost in malformedHosts)
        {
            Assert.False(
                ProxySettingsHelper.TryValidateManualProxy(badHost, "7890", out _, out _),
                $"Expected malformed host '{badHost}' to be rejected.");
            var badSettings = httpProxy with { ProxyHost = badHost };
            Assert.Null(UpdateCheckStore.TryBuildManualProxyUri(badSettings));
            Assert.Equal(ManualProxyResolutionStatus.Invalid, UpdateCheckStore.ResolveManualProxy(badSettings).Status);
        }
    }

    [Fact]
    public async Task UpdateCheckStore_InvalidSavedManualProxyAbortsWithoutNetworkRequest()
    {
        var dispatcher = new ManualUiDispatcher();
        var fetchCalls = 0;
        var openedUrls = new List<string>();
        var userErrors = new List<string>();
        var endpoints = new UpdateEndpoints(
            MetadataPropertiesUrl: "https://example.test/metadata.properties",
            VersionApiUrl: "https://example.test/desktop.json",
            ReleasesUrl: "https://example.test/releases",
            MacosAppcastUrl: "https://example.test/appcast-macos.xml",
            WindowsAppcastUrl: "https://example.test/appcast-windows.xml",
            MicrosoftStoreUri: "ms-windows-store://pdp?productId=9P6X7D7DMCCR");

        using var sparkleDriver = new ManualFallbackSparkleDriver();
        var store = new UpdateCheckStore(
            dispatcher,
            url => openedUrls.Add(url),
            getEndpoints: () => endpoints,
            fetchTextAsync: (_, _, _) =>
            {
                Interlocked.Increment(ref fetchCalls);
                return Task.FromResult<string?>("app.version=9.9.9\napp.revision=1");
            },
            evalMetadataProperties: (_, _) =>
                new UpdateCheckEvaluation(true, "3.0.0", "9.9.9", "9.9.9.1", endpoints.ReleasesUrl),
            evalVersionJson: (_, _) => null,
            sparkleDriver: sparkleDriver);
        store.OnUserCheckError = msg => userErrors.Add(msg);

        using var localeStore = new LocaleStore(dispatcher);
        using var notificationStore = new NotificationStore(
            dispatcher,
            delayAsync: (_, ct) => Task.Delay(Timeout.InfiniteTimeSpan, ct));
        var badProxySettings = SettingsStore.DefaultSnapshot(appVersion: "3.0.0") with
        {
            UseManualProxy = true,
            ProxyType = "HTTP",
            ProxyHost = "127.0.0.1/admin",
            ProxyPort = "7890",
        };

        // User-initiated check aborts before any request, surfaces an error toast, and notifies error hook.
        await store.CheckForUpdatesAsync(badProxySettings, localeStore, notificationStore, userInitiated: true);
        dispatcher.DrainAll();
        Assert.Equal(0, Volatile.Read(ref fetchCalls));
        Assert.Empty(openedUrls);
        Assert.False(store.IsChecking);
        Assert.False(store.ShowUpdateDialog);
        Assert.Single(userErrors);
        Assert.Single(notificationStore.ActiveToasts);
        Assert.Equal(NotificationMessageType.Error, notificationStore.ActiveToasts[0].MessageType);

        // Background check also aborts silently without bypassing the manual proxy.
        await store.CheckForUpdatesAsync(badProxySettings, localeStore, notificationStore, userInitiated: false);
        dispatcher.DrainAll();
        Assert.Equal(0, Volatile.Read(ref fetchCalls));
        Assert.Single(userErrors);
    }

    [Fact]
    public async Task UpdateCheckStore_StalledResponseBodyTimesOutFallsBackAndUnblocksNextCheck()
    {
        var listener = new System.Net.Sockets.TcpListener(System.Net.IPAddress.Loopback, 0);
        listener.Start();
        var port = ((System.Net.IPEndPoint)listener.LocalEndpoint).Port;
        using var serverCts = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        var stalledHits = 0;
        var fallbackHits = 0;

        static async Task<string?> ReadHttpRequestHeadersAsync(
            System.Net.Sockets.NetworkStream stream,
            CancellationToken ct)
        {
            var reqBuf = new byte[4096];
            var total = 0;
            while (total < reqBuf.Length)
            {
                var n = await stream.ReadAsync(reqBuf.AsMemory(total, reqBuf.Length - total), ct);
                if (n == 0)
                {
                    break;
                }
                total += n;
                var text = System.Text.Encoding.ASCII.GetString(reqBuf, 0, total);
                if (text.Contains("\r\n\r\n", StringComparison.Ordinal))
                {
                    return text;
                }
            }

            return total == 0 ? null : System.Text.Encoding.ASCII.GetString(reqBuf, 0, total);
        }

        var serverTask = Task.Run(async () =>
        {
            var stalledClients = new List<System.Net.Sockets.TcpClient>();
            try
            {
                while (!serverCts.IsCancellationRequested)
                {
                    var client = await listener.AcceptTcpClientAsync(serverCts.Token);
                    _ = Task.Run(async () =>
                    {
                        try
                        {
                            var stream = client.GetStream();
                            var reqText = await ReadHttpRequestHeadersAsync(stream, serverCts.Token);
                            if (string.IsNullOrEmpty(reqText))
                            {
                                // Ignore connections closed before any HTTP request bytes were sent
                                // (e.g. client-side cancellation racing TCP accept).
                                client.Dispose();
                                return;
                            }

                            var firstLineEnd = reqText.IndexOf("\r\n", StringComparison.Ordinal);
                            var requestLine = firstLineEnd >= 0 ? reqText[..firstLineEnd] : reqText;
                            var parts = requestLine.Split(' ', StringSplitOptions.RemoveEmptyEntries);
                            var path = parts.Length >= 2 ? parts[1] : string.Empty;

                            if (string.Equals(path, "/stalled", StringComparison.Ordinal))
                            {
                                Interlocked.Increment(ref stalledHits);
                                // Send response headers + partial body, then stall open until test teardown.
                                var partial = System.Text.Encoding.ASCII.GetBytes(
                                    "HTTP/1.1 200 OK\r\nContent-Length: 100\r\nContent-Type: text/plain\r\n\r\npartial");
                                await stream.WriteAsync(partial, serverCts.Token);
                                await stream.FlushAsync(serverCts.Token);
                                lock (stalledClients)
                                {
                                    stalledClients.Add(client);
                                }
                                try
                                {
                                    await Task.Delay(Timeout.InfiniteTimeSpan, serverCts.Token);
                                }
                                catch (OperationCanceledException)
                                {
                                }
                                client.Dispose();
                                return;
                            }

                            if (string.Equals(path, "/fallback", StringComparison.Ordinal))
                            {
                                Interlocked.Increment(ref fallbackHits);
                                const string body = "{\"version\":\"3.2.0\",\"revision\":\"1\"}";
                                var response = System.Text.Encoding.ASCII.GetBytes(
                                    $"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {body.Length}\r\nConnection: close\r\n\r\n{body}");
                                await stream.WriteAsync(response, serverCts.Token);
                                await stream.FlushAsync(serverCts.Token);
                                client.Dispose();
                                return;
                            }

                            var notFound = System.Text.Encoding.ASCII.GetBytes(
                                "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                            await stream.WriteAsync(notFound, serverCts.Token);
                            await stream.FlushAsync(serverCts.Token);
                            client.Dispose();
                        }
                        catch
                        {
                            client.Dispose();
                        }
                    });
                }
            }
            catch (OperationCanceledException)
            {
            }
            catch (ObjectDisposedException)
            {
            }
            catch (System.Net.Sockets.SocketException) when (serverCts.IsCancellationRequested)
            {
            }
            finally
            {
                lock (stalledClients)
                {
                    foreach (var c in stalledClients)
                    {
                        c.Dispose();
                    }
                }
            }
        });

        try
        {
            var dispatcher = new ManualUiDispatcher();
            var endpoints = new UpdateEndpoints(
                MetadataPropertiesUrl: $"http://127.0.0.1:{port}/stalled",
                VersionApiUrl: $"http://127.0.0.1:{port}/fallback",
                ReleasesUrl: "https://example.test/releases",
                MacosAppcastUrl: "https://example.test/appcast-macos.xml",
                WindowsAppcastUrl: "https://example.test/appcast-windows.xml",
                MicrosoftStoreUri: "ms-windows-store://pdp?productId=9P6X7D7DMCCR");
            using var sparkleDriver = new ManualFallbackSparkleDriver();
            using var store = new UpdateCheckStore(
                dispatcher,
                _ => { },
                getEndpoints: () => endpoints,
                evalMetadataProperties: (_, _) => null,
                evalVersionJson: (current, body) =>
                    body.Contains("3.2.0", StringComparison.Ordinal)
                        ? new UpdateCheckEvaluation(true, current, "3.2.0", "3.2.0.1", "https://example.test/releases/3.2.0.1")
                        : null,
                // Allow ample headroom for cold SocketsHttpHandler/WinHTTP proxy initialization
                // on Windows CI runners so /stalled always receives headers + partial body before timing out.
                requestTimeout: TimeSpan.FromSeconds(1),
                sparkleDriver: sparkleDriver);

            using var localeStore = new LocaleStore(dispatcher);
            using var notificationStore = new NotificationStore(
                dispatcher,
                delayAsync: (_, ct) => Task.Delay(Timeout.InfiniteTimeSpan, ct));
            var settings = SettingsStore.DefaultSnapshot(appVersion: "3.0.0");

            await store.CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated: true)
                .WaitAsync(TimeSpan.FromSeconds(10));
            dispatcher.DrainAll();

            Assert.False(store.IsChecking);
            Assert.True(store.ShowUpdateDialog);
            Assert.Equal("3.2.0", store.LatestEvaluation?.LatestVersion);
            Assert.Equal(1, Volatile.Read(ref stalledHits));
            Assert.Equal(1, Volatile.Read(ref fallbackHits));

            // Subsequent check must not be blocked by a stuck _isChecking flag.
            store.DismissDialog();
            await store.CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated: true)
                .WaitAsync(TimeSpan.FromSeconds(10));
            dispatcher.DrainAll();

            Assert.False(store.IsChecking);
            Assert.True(store.ShowUpdateDialog);
            Assert.Equal(2, Volatile.Read(ref stalledHits));
            Assert.Equal(2, Volatile.Read(ref fallbackHits));
        }
        finally
        {
            serverCts.Cancel();
            listener.Stop();
            await serverTask;
        }
    }

    [Fact]
    public async Task SettingsStore_UpdateAsyncSeedChangelogAndPluginsDirectoryWork()
    {
        var dispatcher = new ManualUiDispatcher();
        var host = new FakeHost
        {
            StoredSettings = SettingsStore.DefaultSnapshot("3.0.0") with
            {
                ShowChangelogBadge = true,
                LastSeenChangelogVersion = "2.3.1",
            },
            StoredPluginsDirectory = @"C:\Users\dev\.crosspaste\plugins",
        };

        using var store = new SettingsStore(dispatcher);
        store.Attach(host);
        Assert.True(store.Snapshot.ShowChangelogBadge);
        Assert.Equal(@"C:\Users\dev\.crosspaste\plugins", store.PluginsDirectory());

        store.SeedChangelogVersionIfNeeded();
        Assert.False(store.Snapshot.ShowChangelogBadge);

        var okTask = store.UpdateAsync(new SettingsPatch(EnableMcpServer: true, McpServerPort: 14000));
        await WaitUntilAsync(dispatcher, () => okTask.IsCompleted);
        Assert.True(await okTask);
        Assert.True(store.Snapshot.EnableMcpServer);
        Assert.Equal((ushort)14000, store.Snapshot.McpServerPort);

        host.OnUpdateSettings = _ => throw new InvalidOperationException("port in use");
        var failTask = store.UpdateAsync(new SettingsPatch(McpServerPort: 14001));
        await WaitUntilAsync(dispatcher, () => failTask.IsCompleted);
        Assert.False(await failTask);
        Assert.Equal("port in use", store.LastErrorMessage);
    }

    [Fact]
    public void ExtensionHelpers_ValidateMcpProxyAndCliPresentation()
    {
        Assert.Equal((ushort)13130, McpExtensionConfig.ResolvePort(0));
        Assert.Equal((ushort)13130, McpExtensionConfig.ResolvePort(80));
        Assert.Equal((ushort)14140, McpExtensionConfig.ResolvePort(14140));
        Assert.Equal("http://127.0.0.1:13130/mcp", McpExtensionConfig.EndpointUrl(0));
        Assert.Equal(
            "claude mcp add --transport http crosspaste http://127.0.0.1:14140/mcp",
            McpExtensionConfig.ClaudeCommand(14140));
        Assert.True(McpExtensionConfig.TryParseValidPort(" 13130 ", out var parsedPort));
        Assert.Equal((ushort)13130, parsedPort);
        Assert.False(McpExtensionConfig.TryParseValidPort("1023", out _));
        Assert.False(McpExtensionConfig.TryParseValidPort("70000", out _));

        Assert.Equal("HTTP", ProxySettingsHelper.NormalizeProtocol("http"));
        Assert.Equal("SOCKS", ProxySettingsHelper.NormalizeProtocol("socks"));
        Assert.True(ProxySettingsHelper.TryValidateManualProxy(" 127.0.0.1 ", " 7890 ", out var host, out var port));
        Assert.Equal("127.0.0.1", host);
        Assert.Equal("7890", port);
        Assert.False(ProxySettingsHelper.TryValidateManualProxy("", "7890", out _, out _));
        Assert.False(ProxySettingsHelper.TryValidateManualProxy("127.0.0.1", "0", out _, out _));

        Assert.Equal("command_line", CliToolPresentation.TitleKey(CliSymlinkState.NotInstalled));
        Assert.Equal("cli_tool_windows_path_desc", CliToolPresentation.SubtitleKey(CliSymlinkState.NotInstalled, isDebugBuild: false));
        Assert.Equal("cli_tool_windows_shadowed_desc", CliToolPresentation.SubtitleKey(CliSymlinkState.NeedsRepair, isDebugBuild: false));
        Assert.Equal("add_to_path", CliToolPresentation.ActionKey(CliSymlinkState.NotInstalled));
        Assert.Equal("repair", CliToolPresentation.ActionKey(CliSymlinkState.NeedsRepair));
        Assert.True(CliToolPresentation.IsActionable(CliSymlinkState.NotInstalled));
        Assert.True(CliToolPresentation.IsActionable(CliSymlinkState.NeedsRepair));
        Assert.False(CliToolPresentation.IsActionable(CliSymlinkState.Installed));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void SearchImeCompositionGuard_BlocksNavigationShortcutsAndDefersQueryUntilCommit()
    {
        var guard = new SearchImeCompositionGuard();

        // Not composing: queries submit immediately and shortcuts pass through.
        Assert.False(guard.IsComposing);
        Assert.True(guard.ShouldSubmitOnTextChanged());
        Assert.False(guard.OnPreviewKeyDown(isSearchBoxFocused: true, virtualKey: 0x0D, originalVirtualKey: 0x0D));
        Assert.False(guard.ShouldSuppressBubbleKeyDown());

        // VK_PROCESSKEY while SearchBox focused guards even before TextCompositionStarted fires.
        Assert.True(guard.OnPreviewKeyDown(
            isSearchBoxFocused: true,
            virtualKey: SearchImeCompositionGuard.VkProcessKey,
            originalVirtualKey: 0x41));
        Assert.True(guard.ShouldSuppressBubbleKeyDown());

        // During composition: SearchWindowKeyRouter returns null and TextChanged defers submission.
        guard.OnCompositionStarted();
        Assert.True(guard.IsComposing);
        Assert.False(guard.ShouldSubmitOnTextChanged());
        Assert.True(guard.HasDeferredQuery);

        var composingState = new SearchKeyState(
            Zone: SearchFocusZone.SearchInput,
            IsSearchCaretAtEnd: true,
            IsSearchEmpty: false,
            IsComposing: true);
        Assert.Null(SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, composingState, new SearchKeyStroke(SearchKeyCode.Tab)));
        Assert.Null(SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, composingState, new SearchKeyStroke(SearchKeyCode.Down)));
        Assert.Null(SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, composingState, new SearchKeyStroke(SearchKeyCode.Right)));
        Assert.Null(SearchWindowKeyRouter.Resolve(SearchKeyPhase.Bubble, composingState, new SearchKeyStroke(SearchKeyCode.Enter)));

        // Commit Enter: Preview guards, TextCompositionEnded flushes deferred query, Bubble stays suppressed.
        Assert.True(guard.OnPreviewKeyDown(isSearchBoxFocused: true, virtualKey: 0x0D, originalVirtualKey: 0x0D));
        Assert.True(guard.OnCompositionEnded());
        Assert.False(guard.IsComposing);
        Assert.False(guard.HasDeferredQuery);
        Assert.True(guard.ShouldSuppressBubbleKeyDown());

        // Subsequent Enter after commit is not suppressed.
        Assert.False(guard.OnPreviewKeyDown(isSearchBoxFocused: true, virtualKey: 0x0D, originalVirtualKey: 0x0D));
        Assert.False(guard.ShouldSuppressBubbleKeyDown());
        Assert.Equal(
            SearchWindowKeyAction.Paste,
            SearchWindowKeyRouter.Resolve(
                SearchKeyPhase.Bubble,
                composingState with { IsComposing = false },
                new SearchKeyStroke(SearchKeyCode.Enter)));
    }

    [Fact]
    public void SettingsStore_UpdatesLegacySoftwareCompatibilityAndStripsUnresolvedLegacyInterfaces()
    {
        var dispatcher = new ManualUiDispatcher();
        var initial = SettingsStore.DefaultSnapshot() with
        {
            EnableDiscovery = true,
            UseNetworkInterfaces = new[] { "eth1" },
            UnresolvedLegacyNetworkInterfaces = new[] { "eth1" },
            LegacySoftwareCompatibility = false,
        };
        using var store = new SettingsStore(dispatcher, initial, allowOfflineMutations: true);

        Assert.True(store.Update(new SettingsPatch(LegacySoftwareCompatibility: true)));
        Assert.True(store.Snapshot.LegacySoftwareCompatibility);

        // Re-selecting a Win32 adapter removes the unresolved legacy JDK entry cleanly.
        Assert.True(store.ToggleNetworkInterface("以太网 2", isChecked: true));
        Assert.Equal(new[] { "以太网 2" }, store.Snapshot.UseNetworkInterfaces);
        Assert.Empty(store.Snapshot.UnresolvedLegacyNetworkInterfaces);
        Assert.True(store.Snapshot.EnableDiscovery);
    }

    [Fact]
    public async Task HistoryStore_TogglePasteTagAsync_SerializesConcurrentTogglesForSamePaste()
    {
        var dispatcher = new ManualUiDispatcher();
        var host = new FakeHost();
        var firstEntered = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var releaseFirst = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var activeCalls = 0;
        var maxConcurrentCalls = 0;
        var committed = new HashSet<long>();

        host.OnTogglePasteTag = (pasteId, tagId) =>
        {
            var current = Interlocked.Increment(ref activeCalls);
            while (true)
            {
                var prev = maxConcurrentCalls;
                if (current <= prev || Interlocked.CompareExchange(ref maxConcurrentCalls, current, prev) == prev)
                {
                    break;
                }
            }
            try
            {
                if (tagId == 1)
                {
                    firstEntered.TrySetResult();
                    releaseFirst.Task.GetAwaiter().GetResult();
                }
                if (!committed.Remove(tagId))
                {
                    committed.Add(tagId);
                }
                return committed.ToArray();
            }
            finally
            {
                Interlocked.Decrement(ref activeCalls);
            }
        };

        using var store = new HistoryStore(dispatcher);
        store.Attach(host);

        var firstTask = store.TogglePasteTagAsync(42, 1);
        await firstEntered.Task;
        var secondTask = store.TogglePasteTagAsync(42, 2);

        // While the first toggle is blocked, the second toggle must wait rather than overlap.
        await Task.Delay(30);
        Assert.Equal(1, maxConcurrentCalls);

        releaseFirst.SetResult();
        var firstResult = await firstTask;
        var secondResult = await secondTask;

        Assert.Equal(1, maxConcurrentCalls);
        Assert.NotNull(firstResult);
        Assert.NotNull(secondResult);
        Assert.True(secondResult!.SetEquals(new long[] { 1, 2 }));
        Assert.True(store.GetCachedPasteTags(42)!.SetEquals(new long[] { 1, 2 }));
    }

    [Fact]
    public void SearchWindowSlideInStepper_LagsRegionRevealByOneTickAndHoldsFinalClear()
    {
        const long freq = 1000; // 1 tick = 1 ms
        var stepper = new SearchWindowSlideInStepper(durationSeconds: 0.15, firstTickLeadSeconds: 0.016);
        stepper.Start(startOffsetY: 332.0, pixelHeight: 664);
        Assert.True(stepper.IsActive);

        // Tick 1: clock anchors at first rendering tick (regardless of arbitrary initial delay),
        // keeping RegionTopPx at full height while queueing the first eased XAML transform.
        var tick1 = stepper.Step(nowTimestamp: 5000, timestampFrequency: freq);
        Assert.False(tick1.IsCompleted);
        Assert.Equal(664, tick1.RegionTopPx);
        var expectedRem1 = Math.Pow(1.0 - (16.0 / 150.0), 3);
        Assert.InRange(tick1.TransformY, 332.0 * expectedRem1 - 0.01, 332.0 * expectedRem1 + 0.01);

        // Tick 2 (+16 ms -> 32 ms effective): RegionTopPx matches Tick 1's committed TransformY.
        var tick2 = stepper.Step(nowTimestamp: 5016, timestampFrequency: freq);
        Assert.False(tick2.IsCompleted);
        Assert.Equal((int)Math.Round(664 * expectedRem1), tick2.RegionTopPx);
        var expectedRem2 = Math.Pow(1.0 - (32.0 / 150.0), 3);
        Assert.InRange(tick2.TransformY, 332.0 * expectedRem2 - 0.01, 332.0 * expectedRem2 + 0.01);

        // Tick 3 (+134 ms from tick 1 -> 150 ms effective): lands TransformY at 0 while still applying
        // Tick 2's region so acrylic does not jump ahead of the final XAML commit.
        var tick3 = stepper.Step(nowTimestamp: 5134, timestampFrequency: freq);
        Assert.False(tick3.IsCompleted);
        Assert.Equal(0.0, tick3.TransformY);
        Assert.Equal((int)Math.Round(664 * expectedRem2), tick3.RegionTopPx);
        Assert.True(stepper.IsActive);

        // Tick 4: one frame after TransformY = 0 committed, signals completion so caller clears region.
        var tick4 = stepper.Step(nowTimestamp: 5150, timestampFrequency: freq);
        Assert.True(tick4.IsCompleted);
        Assert.Equal(0.0, tick4.TransformY);
        Assert.Equal(0, tick4.RegionTopPx);
        Assert.False(stepper.IsActive);
    }

    [Fact]
    public void SearchWindowSlideInStepper_ResetAndInvalidInputsCompleteImmediately()
    {
        var stepper = new SearchWindowSlideInStepper();
        stepper.Start(startOffsetY: 0.0, pixelHeight: 664);
        Assert.False(stepper.IsActive);

        stepper.Start(startOffsetY: 332.0, pixelHeight: 0);
        Assert.False(stepper.IsActive);

        stepper.Start(startOffsetY: 332.0, pixelHeight: 664);
        Assert.True(stepper.IsActive);
        stepper.Reset();
        Assert.False(stepper.IsActive);

        var afterReset = stepper.Step(nowTimestamp: 1000, timestampFrequency: 1000);
        Assert.True(afterReset.IsCompleted);
        Assert.Equal(0.0, afterReset.TransformY);
        Assert.Equal(0, afterReset.RegionTopPx);
    }

    [Fact]
    public async Task AccountStore_HandlesSnapshotsTwoStepSignInAndRouterSidebarRoot()
    {
        var dispatcher = new ManualUiDispatcher();
        var host = new FakeHost
        {
            StoredAccountSnapshot = AccountStore.DefaultSnapshot() with
            {
                Revision = 2,
                SignedIn = false,
            },
            OnAccountStartEmailCode = _ => new EmailCodeStartOutcome("chg-win-1", 45, null),
            OnAccountVerifyEmailCode = (_, _, code) => code == "123456"
                ? new AccountActionOutcome(false, false, "Invalid code")
                : new AccountActionOutcome(true, false, null),
        };

        using var store = new AccountStore(dispatcher);
        store.Attach(host);
        Assert.True(store.IsAttached);
        Assert.Equal(2UL, store.Snapshot.Revision);

        // Stale revision 1 is ignored.
        host.LastAccountListener!.OnAccountChanged(AccountStore.DefaultSnapshot() with
        {
            Revision = 1,
            SignedIn = true,
        });
        dispatcher.DrainAll();
        Assert.False(store.Snapshot.SignedIn);
        Assert.Equal(2UL, store.Snapshot.Revision);

        // Two-step email sign-in: invalid rejected locally, valid normalized & auto-submitted.
        store.OpenSignInModal();
        store.UpdateEmailInput("bad-email");
        store.SendEmailCode();
        Assert.NotNull(store.SignInError);
        Assert.Empty(host.AccountStartEmailCalls);

        store.UpdateEmailInput("  Alice@Example.COM ");
        store.SendEmailCode();
        await WaitUntilAsync(dispatcher, () => store.EmailStep == AccountEmailSignInStep.CodeInput && !store.SignInBusy);
        Assert.Equal(["alice@example.com"], host.AccountStartEmailCalls);
        Assert.Equal("chg-win-1", store.ChallengeId);
        Assert.True(store.ResendRemainingSeconds > 0);

        store.UpdateCodeInput("１２３-４５６");
        Assert.Equal("123456", store.CodeInput);
        await WaitUntilAsync(dispatcher, () => !store.SignInBusy && host.AccountVerifyEmailCalls.Count == 1);
        Assert.Equal("Invalid code", store.SignInError);

        // Re-feeding the same failed code does not re-trigger verify.
        store.UpdateCodeInput("123456");
        Assert.Single(host.AccountVerifyEmailCalls);

        store.UpdateCodeInput("65432");
        store.UpdateCodeInput("654321");
        await WaitUntilAsync(dispatcher, () => !store.IsSignInModalVisible && !store.SignInBusy);
        Assert.Equal(2, host.AccountVerifyEmailCalls.Count);
        Assert.Equal("654321", host.AccountVerifyEmailCalls[1].Code);

        // Router preserves previous sidebar root when navigating to Account.
        var router = new MainWindowRouter(MainWindowRoute.Settings);
        router.Navigate(MainWindowRoute.Account);
        Assert.Equal(MainWindowRoute.Account, router.CurrentRoute);
        Assert.Equal("account", MainWindowRouteMetadata.TitleKey(MainWindowRoute.Account));
        Assert.Equal(MainWindowRoute.Settings, router.SidebarRoot);
        Assert.True(router.CanNavigateBack);

        store.Detach();
        Assert.True(host.LastAccountSubscription!.Cancelled);
    }

    [Fact]
    public async Task AccountStore_NonBlockingActionsRunSynchronouslyInStrictUiOrder()
    {
        var dispatcher = new ManualUiDispatcher();
        var host = new FakeHost
        {
            OnAccountStartEmailCode = _ => new EmailCodeStartOutcome("chg-order", 30, null),
            OnAccountVerifyEmailCode = (_, _, _) => new AccountActionOutcome(true, false, null),
        };

        using var store = new AccountStore(dispatcher);
        store.Attach(host);

        store.OnAccountPageAppear();
        store.OnAccountPageDisappear();
        store.OnAccountPageAppear();
        store.RefreshAccountPage();
        store.SignOut();
        Assert.Equal(
            ["reset", "refresh", "reset", "reset", "refresh", "refresh", "signOut"],
            host.AccountEventLog);

        store.OpenSignInModal();
        store.UpdateEmailInput("alice@example.com");
        store.SendEmailCode();
        await WaitUntilAsync(
            dispatcher,
            () => store.EmailStep == AccountEmailSignInStep.CodeInput && !store.SignInBusy);

        store.BackToEmailInput();
        Assert.Equal("cancel", host.SnapshotAccountEventLog()[^1]);

        store.SendEmailCode();
        await WaitUntilAsync(
            dispatcher,
            () => store.EmailStep == AccountEmailSignInStep.CodeInput && !store.SignInBusy);
        store.UpdateCodeInput("654321");
        // Attempt reservation must already have executed synchronously on the UI thread before
        // UpdateCodeInput returns, ahead of the background verify worker.
        Assert.Contains("beginAttempt:2", host.SnapshotAccountEventLog());
        await WaitUntilAsync(dispatcher, () => !store.IsSignInModalVisible && !store.SignInBusy);

        var events = host.SnapshotAccountEventLog();
        var cancelIdx = Array.LastIndexOf(events, "cancel");
        var beginIdx = Array.LastIndexOf(events, "beginAttempt:2");
        var verifyIdx = Array.LastIndexOf(events, "verify:654321");
        Assert.True(cancelIdx >= 0 && beginIdx > cancelIdx && verifyIdx > beginIdx);
    }

    private sealed class ManualFallbackSparkleDriver : INetSparkleUpdateDriver
    {
        public WindowsUpdateChannel Channel => WindowsUpdateChannel.ManualFallback;
        public bool IsSparkleActive => false;

        public Task<SparkleCheckOutcome> CheckForUpdatesAsync(
            SettingsSnapshot settings,
            string appcastUrl,
            string releasesFallbackUrl,
            CancellationToken cancellationToken) =>
            Task.FromResult(new SparkleCheckOutcome(Succeeded: false, HasUpdate: false, Candidate: null));

        public Task<SparkleDownloadOutcome> DownloadUpdateAsync(
            SettingsSnapshot settings,
            SparkleUpdateCandidate candidate,
            Action<int>? onProgressPercent,
            CancellationToken cancellationToken) =>
            Task.FromResult(new SparkleDownloadOutcome(false, false, false, null, "Not supported on ManualFallback"));

        public Task<SparkleInstallResult> InstallUpdateAsync(
            SparkleUpdateCandidate candidate,
            string downloadedFilePath,
            Func<Task<bool>> tryBeginExitForUpdateAsync,
            Action? onAbortExitForUpdate,
            Func<Task> closeApplicationAsync,
            CancellationToken cancellationToken,
            SettingsSnapshot? currentSettings = null) =>
            Task.FromResult(SparkleInstallResult.Failed);

        public void CancelDownload() { }
        public void Dispose() { }
    }

    private static async Task WaitUntilAsync(ManualUiDispatcher dispatcher, Func<bool> condition, int timeoutMs = 3000)
    {
        var deadline = DateTime.UtcNow.AddMilliseconds(timeoutMs);
        while (true)
        {
            dispatcher.DrainAll();
            if (condition())
            {
                return;
            }
            if (DateTime.UtcNow >= deadline)
            {
                throw new TimeoutException("Timed out waiting for test condition.");
            }
            await Task.Delay(15);
        }
    }
}
