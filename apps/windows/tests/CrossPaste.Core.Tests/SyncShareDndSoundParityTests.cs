using System.Text;
using CrossPaste.Core;
using CrossPaste.FFI;
using Xunit;

namespace CrossPaste.Core.Tests;

/// <summary>
/// Unit tests covering Windows parity for:
/// <list type="bullet">
///   <item><description><see cref="SyncSettingsSpec"/>, <see cref="SettingsStore"/> network interface selection/discovery, and <see cref="NetworkStateMonitorCoordinator"/></description></item>
///   <item><description><see cref="ShareService"/> &amp; <see cref="ShareActionCoordinator"/></description></item>
///   <item><description><see cref="MainWindowDropHelper"/> (Import routing + multi-format paste ingestion + CF_HTML unwrapping)</description></item>
///   <item><description><see cref="NotificationStore"/> sound playback &amp; background OS alert routing</description></item>
/// </list>
/// </summary>
public sealed class SyncShareDndSoundParityTests
{
    private sealed class ImmediateDispatcher : IUiDispatcher
    {
        public bool TryEnqueue(Action action)
        {
            action();
            return true;
        }
    }

    // -------------------------------------------------------------------------
    // SyncSettingsSpec & Counter Validation
    // -------------------------------------------------------------------------

    [Fact]
    public void SyncSettingsSpec_FormatPort_ReturnsUnknownForZeroAndDecimalOtherwise()
    {
        Assert.Equal("Unknown", SyncSettingsSpec.FormatPort(0, "Unknown"));
        Assert.Equal("13129", SyncSettingsSpec.FormatPort(13129, "Unknown"));
        Assert.Equal("65535", SyncSettingsSpec.FormatPort(65535, "Unknown"));
    }

    [Fact]
    public void SyncSettingsSpec_ContentTypeItems_MatchesKotlinOrderAndPatches()
    {
        var keys = SyncSettingsSpec.ContentTypeItems.Select(i => i.LocalizationKey).ToArray();
        Assert.Equal(
            ["sync_text", "sync_url", "sync_html", "sync_rtf", "sync_image", "sync_file", "sync_color"],
            keys);

        var snapshot = SettingsStore.DefaultSnapshot() with
        {
            EnableSyncText = true,
            EnableSyncUrl = false,
            EnableSyncHtml = true,
            EnableSyncRtf = false,
            EnableSyncImage = true,
            EnableSyncFile = false,
            EnableSyncColor = true,
        };

        Assert.True(SyncSettingsSpec.IsEnabled(SyncContentTypeKind.Text, snapshot));
        Assert.False(SyncSettingsSpec.IsEnabled(SyncContentTypeKind.Url, snapshot));
        Assert.True(SyncSettingsSpec.IsEnabled(SyncContentTypeKind.Html, snapshot));
        Assert.False(SyncSettingsSpec.IsEnabled(SyncContentTypeKind.Rtf, snapshot));
        Assert.True(SyncSettingsSpec.IsEnabled(SyncContentTypeKind.Image, snapshot));
        Assert.False(SyncSettingsSpec.IsEnabled(SyncContentTypeKind.File, snapshot));
        Assert.True(SyncSettingsSpec.IsEnabled(SyncContentTypeKind.Color, snapshot));

        Assert.Equal(false, SyncSettingsSpec.CreatePatch(SyncContentTypeKind.Rtf, false).EnableSyncRtf);
        Assert.Equal(true, SyncSettingsSpec.CreatePatch(SyncContentTypeKind.File, true).EnableSyncFile);

        var recordSnapshot = SettingsStore.DefaultSnapshot() with
        {
            EnableRecordText = false,
            EnableRecordUrl = true,
            EnableRecordHtml = false,
            EnableRecordRtf = true,
            EnableRecordImage = false,
            EnableRecordFile = true,
            EnableRecordColor = false,
        };

        Assert.False(SyncSettingsSpec.IsRecordEnabled(SyncContentTypeKind.Text, recordSnapshot));
        Assert.True(SyncSettingsSpec.IsRecordEnabled(SyncContentTypeKind.Url, recordSnapshot));
        Assert.False(SyncSettingsSpec.IsRecordEnabled(SyncContentTypeKind.Html, recordSnapshot));
        Assert.True(SyncSettingsSpec.IsRecordEnabled(SyncContentTypeKind.Rtf, recordSnapshot));
        Assert.False(SyncSettingsSpec.IsRecordEnabled(SyncContentTypeKind.Image, recordSnapshot));
        Assert.True(SyncSettingsSpec.IsRecordEnabled(SyncContentTypeKind.File, recordSnapshot));
        Assert.False(SyncSettingsSpec.IsRecordEnabled(SyncContentTypeKind.Color, recordSnapshot));

        Assert.Equal(false, SyncSettingsSpec.CreateRecordPatch(SyncContentTypeKind.Html, false).EnableRecordHtml);
        Assert.Equal(true, SyncSettingsSpec.CreateRecordPatch(SyncContentTypeKind.Image, true).EnableRecordImage);
    }

    [Fact]
    public void SyncSettingsSpec_CounterValidationAndStepping_AllowsZeroAndGuardsOverflow()
    {
        Assert.True(SyncSettingsSpec.TryParseCounterValue(
            "0",
            SyncSettingsSpec.MinSyncFileSizeMib,
            SyncSettingsSpec.MaxSyncFileSizeMib,
            out var zero));
        Assert.Equal(0, zero);

        Assert.True(SyncSettingsSpec.TryParseCounterValue(
            int.MaxValue.ToString(),
            SyncSettingsSpec.MinSyncFileSizeMib,
            SyncSettingsSpec.MaxSyncFileSizeMib,
            out var maxSafe));
        Assert.Equal(int.MaxValue, maxSafe);

        // Values above MaxSyncFileSizeMib (2_147_483_648 / Int64.MaxValue) must be rejected so
        // Rust's MiB->bytes multiplication and Export's 32-bit default limit never overflow.
        Assert.False(SyncSettingsSpec.TryParseCounterValue(
            "2147483648",
            SyncSettingsSpec.MinSyncFileSizeMib,
            SyncSettingsSpec.MaxSyncFileSizeMib,
            out _));
        Assert.False(SyncSettingsSpec.TryParseCounterValue(
            long.MaxValue.ToString(),
            SyncSettingsSpec.MinSyncFileSizeMib,
            SyncSettingsSpec.MaxSyncFileSizeMib,
            out _));

        Assert.False(SyncSettingsSpec.TryParseCounterValue("-1", 0, SyncSettingsSpec.MaxSyncFileSizeMib, out _));
        Assert.False(SyncSettingsSpec.TryParseCounterValue(" 42", 0, SyncSettingsSpec.MaxSyncFileSizeMib, out _));
        Assert.False(SyncSettingsSpec.TryParseCounterValue("42MB", 0, SyncSettingsSpec.MaxSyncFileSizeMib, out _));
        Assert.False(SyncSettingsSpec.TryParseCounterValue("99999999999999999999999", 0, SyncSettingsSpec.MaxSyncFileSizeMib, out _));

        Assert.Equal(SyncSettingsSpec.ExportMaxFileSizeLimitMib, SyncSettingsSpec.ClampExportLimitMib(2_147_483_648L));
        Assert.Equal(SyncSettingsSpec.ExportMaxFileSizeLimitMib, SyncSettingsSpec.ClampExportLimitMib(long.MaxValue));
        Assert.Equal(SyncSettingsSpec.ExportMaxFileSizeLimitMib, SyncSettingsSpec.ClampExportLimitMib(150_000L));
        Assert.Equal(0, SyncSettingsSpec.ClampExportLimitMib(-10L));
        Assert.Equal(512, SyncSettingsSpec.ClampExportLimitMib(512L));

        Assert.Equal(SyncSettingsSpec.MaxSyncFileSizeMib, SyncSettingsSpec.StepCounterValue(SyncSettingsSpec.MaxSyncFileSizeMib, 1, 0, SyncSettingsSpec.MaxSyncFileSizeMib));
        Assert.Equal(long.MaxValue, SyncSettingsSpec.StepCounterValue(long.MaxValue, 1, 0, null));
        Assert.Equal(0, SyncSettingsSpec.StepCounterValue(0, -1, 0, SyncSettingsSpec.MaxSyncFileSizeMib));
        Assert.Equal(513, SyncSettingsSpec.StepCounterValue(512, 1, 0, SyncSettingsSpec.MaxSyncFileSizeMib));
        Assert.False(SyncSettingsSpec.CanDecrement(0, 0));
        Assert.True(SyncSettingsSpec.CanDecrement(1, 0));
        Assert.False(SyncSettingsSpec.CanIncrement(SyncSettingsSpec.MaxSyncFileSizeMib, SyncSettingsSpec.MaxSyncFileSizeMib));
        Assert.False(SyncSettingsSpec.CanIncrement(long.MaxValue, null));
    }

    // -------------------------------------------------------------------------
    // SettingsStore Network Interfaces & Discovery
    // -------------------------------------------------------------------------

    [Fact]
    public void SettingsStore_NetworkInterfaces_SubscribesAppliesMonotonicSnapshotsAndToggles()
    {
        var host = new FakeHost();
        using var store = new SettingsStore(new ImmediateDispatcher());
        var interfaceChangeEvents = 0;
        store.NetworkInterfacesChanged += () => interfaceChangeEvents++;

        store.Attach(host);

        Assert.True(store.IsLoadingNetworkInterfaces);
        Assert.NotNull(host.LastNetworkInterfacesListener);
        Assert.NotNull(host.LastNetworkInterfacesSubscription);

        var eth0 = new NetworkInterfaceViewModel("Ethernet", "192.168.1.10", 24, IsLikelyVirtual: false);
        var veth = new NetworkInterfaceViewModel("vEthernet (WSL)", "172.24.0.1", 20, IsLikelyVirtual: true);
        host.LastNetworkInterfacesListener!.OnSnapshot(new NetworkInterfacesSnapshot(2, [eth0, veth]));

        Assert.False(store.IsLoadingNetworkInterfaces);
        Assert.Equal(2, store.NetworkInterfaces.Count);
        Assert.Equal("192.168.1.10/24", SyncSettingsSpec.FormatCidr(store.NetworkInterfaces[0]));
        Assert.Equal(1, interfaceChangeEvents);

        // Stale revision must be ignored
        host.LastNetworkInterfacesListener.OnSnapshot(new NetworkInterfacesSnapshot(1, [eth0]));
        Assert.Equal(2, store.NetworkInterfaces.Count);
        Assert.Equal(1, interfaceChangeEvents);

        // Enabling discovery picks preferred first interface
        Assert.True(store.SetDiscoveryEnabled(true));
        Assert.True(store.Snapshot.EnableDiscovery);
        Assert.Equal(["Ethernet"], store.Snapshot.UseNetworkInterfaces);

        // Toggling second interface appends and keeps discovery enabled
        Assert.True(store.ToggleNetworkInterface("vEthernet (WSL)", isChecked: true));
        Assert.True(store.Snapshot.EnableDiscovery);
        Assert.Equal(["Ethernet", "vEthernet (WSL)"], store.Snapshot.UseNetworkInterfaces);

        // Unchecking all interfaces disables discovery
        Assert.True(store.ToggleNetworkInterface("Ethernet", isChecked: false));
        Assert.True(store.Snapshot.EnableDiscovery);
        Assert.True(store.ToggleNetworkInterface("vEthernet (WSL)", isChecked: false));
        Assert.False(store.Snapshot.EnableDiscovery);
        Assert.Empty(store.Snapshot.UseNetworkInterfaces);

        // Disabling discovery explicitly clears selection
        Assert.True(store.SetDiscoveryEnabled(true));
        Assert.True(store.SetDiscoveryEnabled(false));
        Assert.False(store.Snapshot.EnableDiscovery);
        Assert.Empty(store.Snapshot.UseNetworkInterfaces);

        store.Detach();
        Assert.True(host.LastNetworkInterfacesSubscription!.Cancelled);
        Assert.True(store.IsLoadingNetworkInterfaces);
        Assert.Empty(store.NetworkInterfaces);
    }

    [Fact]
    public void SettingsStore_SetDiscoveryEnabled_WhenOfflinePersistsIntentWithEmptySelection()
    {
        var host = new FakeHost();
        using var store = new SettingsStore(new ImmediateDispatcher());
        store.Attach(host);
        host.LastNetworkInterfacesListener!.OnSnapshot(
            new NetworkInterfacesSnapshot(1, Array.Empty<NetworkInterfaceViewModel>()));

        Assert.True(store.SetDiscoveryEnabled(true));
        Assert.True(store.Snapshot.EnableDiscovery);
        Assert.Empty(store.Snapshot.UseNetworkInterfaces);
    }

    // -------------------------------------------------------------------------
    // NetworkStateMonitorCoordinator (Network Change + WM_POWERBROADCAST Wake)
    // -------------------------------------------------------------------------

    [Fact]
    public void NetworkStateMonitorCoordinator_CoalescesPairedWakeEventsAndStopsCleanly()
    {
        var clockMs = 10_000L;
        var networkCalls = 0;
        var wakeCalls = 0;

        using var coordinator = new NetworkStateMonitorCoordinator(
            nowMs: () => clockMs,
            dispatchBackground: work => work(),
            wakeDedupeWindowMs: 1_500);

        // Inactive monitor ignores events
        Assert.False(coordinator.HandleNetworkChanged());
        Assert.False(coordinator.HandlePowerBroadcast(NetworkStateMonitorCoordinator.PbtApmResumeAutomatic));

        coordinator.Start(
            onNetworkChanged: () => networkCalls++,
            onSystemWake: () => wakeCalls++);

        // Network change triggers immediately
        Assert.True(coordinator.HandleNetworkChanged());
        Assert.Equal(1, networkCalls);

        // Non-wake power events (e.g. PBT_APMSUSPEND = 0x0004) are ignored
        Assert.False(NetworkStateMonitorCoordinator.IsSystemWakePowerEvent(0x0004));
        Assert.False(coordinator.HandlePowerBroadcast(0x0004));
        Assert.Equal(0, wakeCalls);

        // Paired PBT_APMRESUMEAUTOMATIC + PBT_APMRESUMESUSPEND within dedupe window fire once
        Assert.True(coordinator.HandlePowerBroadcast(NetworkStateMonitorCoordinator.PbtApmResumeAutomatic));
        clockMs += 200;
        Assert.False(coordinator.HandlePowerBroadcast(NetworkStateMonitorCoordinator.PbtApmResumeSuspend));
        Assert.Equal(1, wakeCalls);

        // Subsequent wake after dedupe window fires again
        clockMs += 2_000;
        Assert.True(coordinator.HandlePowerBroadcast(NetworkStateMonitorCoordinator.PbtApmResumeSuspend));
        Assert.Equal(2, wakeCalls);

        // Stopping suppresses further dispatches
        coordinator.Stop();
        Assert.False(coordinator.HandleNetworkChanged());
        Assert.False(coordinator.HandlePowerBroadcast(NetworkStateMonitorCoordinator.PbtApmResumeAutomatic));
        Assert.Equal(1, networkCalls);
        Assert.Equal(2, wakeCalls);
    }

    // -------------------------------------------------------------------------
    // ShareService & ShareActionCoordinator
    // -------------------------------------------------------------------------

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void ShareService_CatalogAndRows_MatchKotlinOrderAndDimensions()
    {
        Assert.Equal(8, ShareService.AllPlatforms.Count);
        Assert.Equal(
            [
                SharePlatform.X,
                SharePlatform.Weibo,
                SharePlatform.Facebook,
                SharePlatform.Reddit,
                SharePlatform.LinkedIn,
                SharePlatform.Telegram,
                SharePlatform.Mail,
                SharePlatform.Clipboard,
            ],
            ShareService.AllPlatforms.Select(p => p.Platform).ToArray());

        var rows = ShareService.PlatformRows();
        Assert.Equal(2, rows.Count);
        Assert.Equal(4, rows[0].Count);
        Assert.Equal(4, rows[1].Count);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void ShareService_EncodeQueryValueAndUrls_FollowRfc3986AndKotlinSpecs()
    {
        Assert.Equal("hello%20world%26a%3Db%2Bc%3Fd%23e-._~", ShareService.EncodeQueryValue("hello world&a=b+c?d#e-._~"));
        Assert.Equal("%E4%B8%AD%E6%96%87%F0%9F%9A%80", ShareService.EncodeQueryValue("中文🚀"));

        // Simplified Chinese (`zh`) maps to root `/` per Kotlin `CrossPasteWebService.resolveLocalePath`.
        var payload = ShareService.BuildPayload("zh", "Try CrossPaste", "Fast & private");
        Assert.Equal("https://crosspaste.com/download", payload.ShareUrl);
        Assert.Equal("Fast & private\nhttps://crosspaste.com/download", payload.ShareText);
        Assert.Equal("https://crosspaste.com/ja/download", ShareService.BuildPayload("ja", "T", "C").ShareUrl);
        Assert.Equal("https://crosspaste.com/en/download", ShareService.BuildPayload("en", "T", "C").ShareUrl);

        var xUrl = ShareService.BuildShareUrl(SharePlatform.X, payload);
        Assert.Equal(
            $"https://x.com/intent/post?text={ShareService.EncodeQueryValue(payload.ShareText)}",
            xUrl);

        var weiboUrl = ShareService.BuildShareUrl(SharePlatform.Weibo, payload);
        Assert.Equal(
            $"https://service.weibo.com/share/share.php?title={ShareService.EncodeQueryValue(payload.ShareText)}",
            weiboUrl);

        var fbUrl = ShareService.BuildShareUrl(SharePlatform.Facebook, payload);
        Assert.Equal(
            $"https://www.facebook.com/sharer/sharer.php?u={ShareService.EncodeQueryValue(payload.ShareUrl)}",
            fbUrl);

        var redditUrl = ShareService.BuildShareUrl(SharePlatform.Reddit, payload);
        Assert.Equal(
            $"https://www.reddit.com/submit?title={ShareService.EncodeQueryValue(payload.Title)}&url={ShareService.EncodeQueryValue(payload.ShareUrl)}",
            redditUrl);

        var linkedInUrl = ShareService.BuildShareUrl(SharePlatform.LinkedIn, payload);
        Assert.Equal(
            $"https://www.linkedin.com/sharing/share-offsite/?mini=true&url={ShareService.EncodeQueryValue(payload.ShareUrl)}",
            linkedInUrl);

        var tgUrl = ShareService.BuildShareUrl(SharePlatform.Telegram, payload);
        Assert.Equal(
            $"https://t.me/share/url?url={ShareService.EncodeQueryValue(payload.ShareUrl)}&text={ShareService.EncodeQueryValue(payload.Content)}",
            tgUrl);

        Assert.Equal("mailto:", ShareService.BuildShareUrl(SharePlatform.Mail, payload));
        Assert.Null(ShareService.BuildShareUrl(SharePlatform.Clipboard, payload));
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public async Task ShareActionCoordinator_CancelsPendingDelayedOpenOnRouteLeaveOrReclick()
    {
        using var coordinator = new ShareActionCoordinator(new ImmediateDispatcher());
        var payload = ShareService.BuildPayload("en", "Try CrossPaste", "Share body");
        var copiedTexts = new List<string>();
        var openedUrls = new List<string>();
        var notifications = new List<(string Title, string? Message, NotificationMessageType Type)>();
        var delayGate = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);

        var task = coordinator.StartAsync(
            platform: SharePlatform.Facebook,
            payload: payload,
            copySuccessfulTitle: "Copied",
            failedToOpenLinkTitle: "Couldn't open link",
            failedToOpenEmailTitle: "Couldn't open email client",
            copyLocalOnlyText: text =>
            {
                copiedTexts.Add(text);
                return true;
            },
            notify: (title, message, type) => notifications.Add((title, message, type)),
            openUrl: url =>
            {
                openedUrls.Add(url);
                return true;
            },
            delayOverride: TimeSpan.FromSeconds(2),
            delayAsync: async (_, ct) =>
            {
                ct.Register(() => delayGate.TrySetCanceled(ct));
                await delayGate.Task.ConfigureAwait(false);
            });

        Assert.Single(copiedTexts);
        Assert.Equal(payload.ShareText, copiedTexts[0]);
        Assert.Single(notifications);
        Assert.Equal(NotificationMessageType.Success, notifications[0].Type);
        Assert.True(coordinator.HasPendingAction);

        // Cancel pending before delay elapses (simulates leaving Share route or hiding Main Window)
        coordinator.CancelPending();
        await task;

        Assert.False(coordinator.HasPendingAction);
        Assert.Empty(openedUrls);
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public async Task ShareService_PerformAction_ReportsDistinctErrorForMailVsLinkFailure()
    {
        var payload = ShareService.BuildPayload("en", "Title", "Body");
        var notifications = new List<(string Title, string? Message, NotificationMessageType Type)>();

        await ShareService.PerformActionAsync(
            platform: SharePlatform.Mail,
            payload: payload,
            copySuccessfulTitle: "Copied",
            failedToOpenLinkTitle: "Link failed",
            failedToOpenEmailTitle: "Email failed",
            copyLocalOnlyText: _ => true,
            notify: (t, m, ty) => notifications.Add((t, m, ty)),
            openUrl: _ => false,
            delayOverride: TimeSpan.Zero);

        Assert.Equal(2, notifications.Count);
        Assert.Equal(("Copied", (string?)null, NotificationMessageType.Success), notifications[0]);
        Assert.Equal(("Email failed", (string?)null, NotificationMessageType.Error), notifications[1]);

        notifications.Clear();
        await ShareService.PerformActionAsync(
            platform: SharePlatform.X,
            payload: payload,
            copySuccessfulTitle: "Copied",
            failedToOpenLinkTitle: "Link failed",
            failedToOpenEmailTitle: "Email failed",
            copyLocalOnlyText: _ => true,
            notify: (t, m, ty) => notifications.Add((t, m, ty)),
            openUrl: _ => false,
            delayOverride: TimeSpan.Zero);

        Assert.Single(notifications);
        Assert.Equal("Link failed", notifications[0].Title);
        Assert.StartsWith("https://x.com/intent/post?text=", notifications[0].Message);
        Assert.Equal(NotificationMessageType.Error, notifications[0].Type);
    }

    // -------------------------------------------------------------------------
    // MainWindowDropHelper (Import Routing + CF_HTML Unwrap + URL Normalization)
    // -------------------------------------------------------------------------

    [Fact]
    public void MainWindowDropHelper_DecideDropAction_MatchesKotlinImportVsClipboardRules()
    {
        var singleArchive = new DroppedPastePayload(
            Source: "Explorer",
            FilePaths: [@"C:\Exports\backup.data"],
            Text: null,
            Html: null,
            Rtf: null,
            Url: null,
            ImageBytes: null);

        // On Import page + regular .data file -> select import archive
        var importAction = MainWindowDropHelper.DecideDropAction(
            singleArchive,
            onImportPage: true,
            isRegularFile: _ => true);
        Assert.Equal(MainWindowDropActionKind.SelectImportArchive, importAction.Kind);
        Assert.Equal(@"C:\Exports\backup.data", importAction.ImportArchivePath);

        // On Import page + multiple .data archives -> reject instead of accidentally syncing backups
        var multiArchive = new DroppedPastePayload(
            Source: "Explorer",
            FilePaths: [@"C:\Exports\backup1.data", @"C:\Exports\backup2.data"],
            Text: null,
            Html: null,
            Rtf: null,
            Url: null,
            ImageBytes: null);
        var multiArchiveAction = MainWindowDropHelper.DecideDropAction(
            multiArchive,
            onImportPage: true,
            isRegularFile: _ => true);
        Assert.Equal(MainWindowDropActionKind.RejectImportDrop, multiArchiveAction.Kind);

        // On Import page + directory named .data -> reject instead of syncing
        var dirAction = MainWindowDropHelper.DecideDropAction(
            singleArchive,
            onImportPage: true,
            isRegularFile: _ => false);
        Assert.Equal(MainWindowDropActionKind.RejectImportDrop, dirAction.Kind);

        // Off Import page -> ingests into clipboard & syncs even for .data files without calling isRegularFile
        var probeCount = 0;
        var otherRouteAction = MainWindowDropHelper.DecideDropAction(
            singleArchive,
            onImportPage: false,
            isRegularFile: _ =>
            {
                probeCount++;
                return true;
            });
        Assert.Equal(MainWindowDropActionKind.ConsumePaste, otherRouteAction.Kind);
        Assert.Equal(0, probeCount);

        // On Import page + non-.data single file -> rejects without probing filesystem
        var nonArchivePayload = new DroppedPastePayload(
            Source: "Explorer",
            FilePaths: [@"\\nas\share\photo.png"],
            Text: null,
            Html: null,
            Rtf: null,
            Url: null,
            ImageBytes: null);
        var nonArchiveAction = MainWindowDropHelper.DecideDropAction(
            nonArchivePayload,
            onImportPage: true,
            isRegularFile: _ =>
            {
                probeCount++;
                return true;
            });
        Assert.Equal(MainWindowDropActionKind.RejectImportDrop, nonArchiveAction.Kind);
        Assert.Equal(0, probeCount);

        // Empty payload -> None (both on and off Import page)
        var emptyPayload = new DroppedPastePayload(null, Array.Empty<string>(), null, null, null, null, null);
        Assert.Equal(
            MainWindowDropActionKind.None,
            MainWindowDropHelper.DecideDropAction(emptyPayload, onImportPage: false).Kind);
        Assert.Equal(
            MainWindowDropActionKind.None,
            MainWindowDropHelper.DecideDropAction(emptyPayload, onImportPage: true).Kind);
    }

    [Fact]
    public void MainWindowDropHelper_UnwrapCfHtml_HandlesUtf8OffsetsAndMissingMarkers()
    {
        // Plain HTML passthrough
        Assert.Equal("<p>Hello</p>", MainWindowDropHelper.UnwrapCfHtml("<p>Hello</p>"));

        // Standard CF_HTML without embedded markers (e.g. LibreOffice) with UTF-8 multibyte text
        var htmlDoc = "<html><body><p>你好世界</p></body></html>";
        var prefix = "<html><body>";
        var frag = "<p>你好世界</p>";
        var headerTemplate = "Version:0.9\r\nStartHTML:{0:D10}\r\nEndHTML:{1:D10}\r\nStartFragment:{2:D10}\r\nEndFragment:{3:D10}\r\n";
        var headerLen = Encoding.UTF8.GetByteCount(string.Format(headerTemplate, 0, 0, 0, 0));
        var startHtml = headerLen;
        var endHtml = startHtml + Encoding.UTF8.GetByteCount(htmlDoc);
        var startFrag = startHtml + Encoding.UTF8.GetByteCount(prefix);
        var endFrag = startFrag + Encoding.UTF8.GetByteCount(frag);
        var cfHtml = string.Format(headerTemplate, startHtml, endHtml, startFrag, endFrag) + htmlDoc;

        var unwrapped = MainWindowDropHelper.UnwrapCfHtml(cfHtml);
        Assert.Equal("<html><body><!--StartFragment--><p>你好世界</p><!--EndFragment--></body></html>", unwrapped);

        // URL normalization ignores file:// URIs
        Assert.Null(MainWindowDropHelper.NormalizeDroppedUrl(new Uri("file:///C:/test.txt")));
        Assert.Equal("https://crosspaste.com/", MainWindowDropHelper.NormalizeDroppedUrl(new Uri("https://crosspaste.com/")));
    }

    // -------------------------------------------------------------------------
    // NotificationStore Sound Effects & Background System Alert Routing
    // -------------------------------------------------------------------------

    [Fact]
    public void NotificationStore_PlaysSoundsWhenEnabledAndRoutesHiddenAlertsToSystemNotifier()
    {
        var soundEnabled = true;
        var overlayVisible = true;
        var playedSounds = new List<NotificationMessageType>();
        var systemAlerts = new List<UiNotification>();
        var systemDeliverResult = true;

        using var store = new NotificationStore(new ImmediateDispatcher())
        {
            IsSoundEnabled = () => soundEnabled,
            SoundPlayer = type => playedSounds.Add(type),
            IsInAppOverlayVisible = () => overlayVisible,
            SystemNotifier = n =>
            {
                systemAlerts.Add(n);
                return systemDeliverResult;
            },
        };

        // Visible overlay: plays sound and enqueues in-app toast
        store.PushLocal("Copied", messageType: NotificationMessageType.Success);
        Assert.Equal([NotificationMessageType.Success], playedSounds);
        Assert.Single(store.ActiveToasts);
        Assert.Empty(systemAlerts);

        // Sound disabled: no sound played
        soundEnabled = false;
        store.PushLocal("Failed", messageType: NotificationMessageType.Error);
        Assert.Single(playedSounds);
        Assert.Equal(2, store.ActiveToasts.Count);

        // Hidden overlay + Error: delivered via SystemNotifier without queueing unseen in-app toast
        soundEnabled = true;
        overlayVisible = false;
        store.PushLocal("Oversized", "Too large", NotificationMessageType.Warning);
        Assert.Equal([NotificationMessageType.Success, NotificationMessageType.Warning], playedSounds);
        Assert.Single(systemAlerts);
        Assert.Equal("Oversized", systemAlerts[0].Title);
        Assert.Equal(2, store.ActiveToasts.Count);

        // Hidden overlay + SystemNotifier returns false: falls back to in-app toast
        systemDeliverResult = false;
        store.PushLocal("Fallback error", messageType: NotificationMessageType.Error);
        Assert.Equal(2, systemAlerts.Count);
        Assert.Equal(3, store.ActiveToasts.Count);
    }
}
