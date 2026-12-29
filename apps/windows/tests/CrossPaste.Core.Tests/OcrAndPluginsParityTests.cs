using CrossPaste.Core;
using CrossPaste.FFI;
using Xunit;

namespace CrossPaste.Core.Tests;

/// <summary>
/// Unit tests for PR 3 Windows parity:
/// <list type="bullet">
///   <item><description><see cref="PluginsStore"/> &amp; <see cref="PluginApprovalMatcher"/> (contributed menus, reload, approval-gated enable, openUrl execution)</description></item>
///   <item><description><see cref="WindowsOcrLanguageCatalog"/>, <see cref="WindowsOcrPreferencesStore"/>, and <see cref="WindowsOcrTextFormatter"/></description></item>
///   <item><description><see cref="MainWindowRoute.OcrSettings"/> metadata and <see cref="HistoryStore.RecordExtractedTextAsync"/></description></item>
/// </list>
/// </summary>
public sealed class OcrAndPluginsParityTests
{
    private sealed class ImmediateDispatcher : IUiDispatcher
    {
        public bool TryEnqueue(Action action)
        {
            action();
            return true;
        }
    }

    private static PluginItemViewModel MakePlugin(
        string dirName,
        string displayName,
        PasteKind[] supportedKinds,
        PluginActionViewModel[]? actions = null,
        bool enabled = true,
        bool toggleable = true,
        bool runnable = true,
        bool hasErrorStatus = false,
        string statusText = "1.0.0 · text",
        string[]? hosts = null,
        string runtime = "process",
        bool isService = false,
        string[]? pasteTypes = null,
        string[]? capabilities = null,
        string[]? capabilityLabels = null,
        ServicePluginStatus? serviceStatus = null,
        bool hasSettingsUi = false,
        bool canRestart = false)
    {
        return new PluginItemViewModel(
            DirectoryPath: $@"C:\plugins\{dirName}",
            DirectoryName: dirName,
            IsAppBundled: false,
            Id: $"com.example.{dirName}",
            Version: "1.0.0",
            Runtime: runtime,
            IsService: isService,
            DisplayName: displayName,
            StatusText: statusText,
            HasErrorStatus: hasErrorStatus,
            PasteTypes: pasteTypes ?? ["text"],
            SupportedKinds: supportedKinds,
            Hosts: hosts ?? ["api.example.com"],
            Capabilities: capabilities ?? Array.Empty<string>(),
            CapabilityLabels: capabilityLabels ?? Array.Empty<string>(),
            LicenseNotice: null,
            Actions: actions ?? Array.Empty<PluginActionViewModel>(),
            Enabled: enabled,
            Toggleable: toggleable,
            Runnable: runnable,
            ServiceStatus: serviceStatus,
            HasSettingsUi: hasSettingsUi,
            CanRestart: canRestart);
    }

    // -------------------------------------------------------------------------
    // PluginsStore & PluginApprovalMatcher
    // -------------------------------------------------------------------------

    [Fact]
    public void PluginsStore_ContributedMenuItems_FiltersRunnableAndMatchingPasteKinds()
    {
        var translateActions = new[]
        {
            new PluginActionViewModel("en", "English"),
            new PluginActionViewModel("zh-CN", "简体中文"),
        };
        var snapshot = new PluginListSnapshot(
            Revision: 1,
            PluginsDirectory: @"C:\plugins",
            Plugins:
            [
                MakePlugin("translate", "翻译", [PasteKind.Text, PasteKind.Html], actions: translateActions),
                MakePlugin("image-opt", "Optimize", [PasteKind.Image]),
                MakePlugin("disabled", "Disabled", [PasteKind.Text], enabled: false, runnable: false),
                MakePlugin(
                    "missing-deps",
                    "Needs jq",
                    [PasteKind.Text],
                    enabled: true,
                    runnable: false,
                    hasErrorStatus: true,
                    statusText: "Missing: jq"),
            ]);

        using var store = new PluginsStore(new ImmediateDispatcher(), initialSnapshot: snapshot);

        var textItems = store.ContributedMenuItems(PasteKind.Text);
        Assert.Single(textItems);
        Assert.Equal(@"C:\plugins\translate", textItems[0].DirectoryPath);
        Assert.Equal("翻译", textItems[0].Label);
        Assert.Equal(["en", "zh-CN"], textItems[0].Actions.Select(a => a.Id));

        var htmlItems = store.ContributedMenuItems(PasteKind.Html);
        Assert.Equal(["翻译"], htmlItems.Select(i => i.Label));

        var imageItems = store.ContributedMenuItems(PasteKind.Image);
        Assert.Single(imageItems);
        Assert.Equal("Optimize", imageItems[0].Label);
        Assert.Empty(imageItems[0].Actions);

        Assert.Empty(store.ContributedMenuItems(PasteKind.Url));
    }

    [Fact]
    public async Task PluginsStore_AttachReloadToggleWithApprovalAndRunOpenUrl()
    {
        var host = new FakeHost();
        var translateDisabled = MakePlugin("translate", "Translate", [PasteKind.Text], enabled: false, runnable: false);
        var openDoc = MakePlugin("open-doc", "Open Docs", [PasteKind.Text], enabled: true, runnable: true);
        var translateEnabled = MakePlugin("translate", "Translate", [PasteKind.Text], enabled: true, runnable: true);

        host.OnCurrentPlugins = () => new PluginListSnapshot(1, @"C:\plugins", [translateDisabled]);
        host.OnReloadPlugins = () => new PluginListSnapshot(2, @"C:\plugins", [translateDisabled, openDoc]);

        string? capturedDir = null;
        bool? capturedEnabled = null;
        PluginEnableApproval? capturedApproval = null;
        host.OnSetPluginEnabled = (dir, enabled, approval) =>
        {
            capturedDir = dir;
            capturedEnabled = enabled;
            capturedApproval = approval;
            return new PluginListSnapshot(3, @"C:\plugins", [translateEnabled]);
        };

        string? capturedRunDir = null;
        long? capturedRunPasteId = null;
        string? capturedRunAction = null;
        host.OnRunPluginOnPaste = (dir, pasteId, actionId) =>
        {
            capturedRunDir = dir;
            capturedRunPasteId = pasteId;
            capturedRunAction = actionId;
            return new PluginRunResult(OpenedUrl: "https://crosspaste.com/docs");
        };

        var openedUrlTcs = new TaskCompletionSource<string>(TaskCreationOptions.RunContinuationsAsynchronously);
        using var store = new PluginsStore(
            new ImmediateDispatcher(),
            urlOpener: url => openedUrlTcs.TrySetResult(url));

        var reloadedTcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        var enabledTcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        store.PluginsChanged += () =>
        {
            if (store.Plugins.Count == 2 && !store.IsReloading)
            {
                reloadedTcs.TrySetResult(true);
            }
            if (store.Plugins.Count == 1 && store.Plugins[0].Enabled)
            {
                enabledTcs.TrySetResult(true);
            }
        };

        store.Attach(host);
        Assert.Equal(@"C:\plugins", store.PluginsDirectory);
        Assert.Single(store.Plugins);

        store.Reload();
        Assert.True(await reloadedTcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));

        var approval = PluginApprovalMatcher.CreateApproval(translateDisabled);
        Assert.NotNull(approval);
        store.SetEnabled(translateDisabled.DirectoryPath, enabled: true, approval: approval);
        Assert.True(await enabledTcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.Equal(translateDisabled.DirectoryPath, capturedDir);
        Assert.True(capturedEnabled);
        Assert.Equal(approval!.Id, capturedApproval!.Id);
        Assert.Equal(approval.Version, capturedApproval.Version);

        store.RunPlugin(translateEnabled.DirectoryPath, 42, "zh-CN");
        var openedUrl = await openedUrlTcs.Task.WaitAsync(TimeSpan.FromSeconds(5));
        Assert.Equal("https://crosspaste.com/docs", openedUrl);
        Assert.Equal(translateEnabled.DirectoryPath, capturedRunDir);
        Assert.Equal(42L, capturedRunPasteId);
        Assert.Equal("zh-CN", capturedRunAction);

        store.Detach();
        Assert.True(host.LastPluginsSubscription!.Cancelled);
    }

    [Fact]
    public void PluginsStore_RejectsStaleRevisionFromListener()
    {
        var host = new FakeHost();
        var v2 = MakePlugin("v2", "V2", [PasteKind.Text]);
        var v1 = MakePlugin("v1", "V1", [PasteKind.Text]);
        host.OnCurrentPlugins = () => new PluginListSnapshot(5, @"C:\plugins", [v2]);

        using var store = new PluginsStore(new ImmediateDispatcher());
        store.Attach(host);
        Assert.Equal("V2", store.Plugins[0].DisplayName);

        host.LastPluginsListener!.OnPluginsChanged(new PluginListSnapshot(3, @"C:\plugins", [v1]));
        Assert.Equal("V2", store.Plugins[0].DisplayName);

        host.LastPluginsListener.OnPluginsChanged(new PluginListSnapshot(6, @"C:\plugins", [v1]));
        Assert.Equal("V1", store.Plugins[0].DisplayName);
    }

    [Fact]
    public void PluginApprovalMatcher_DetectsManifestDriftAndFormatsMetadata()
    {
        var pending = MakePlugin("translate", "Translate", [PasteKind.Text], hosts: ["translate.googleapis.com"]);
        Assert.True(PluginApprovalMatcher.StillValid(pending, pending));
        Assert.False(PluginApprovalMatcher.StillValid(pending, pending with { Version = "2.0.0" }));
        Assert.False(PluginApprovalMatcher.StillValid(pending, pending with { Hosts = ["evil.example.com"] }));
        Assert.False(PluginApprovalMatcher.StillValid(pending, pending with { Toggleable = false }));
        Assert.False(PluginApprovalMatcher.StillValid(pending, null));

        Assert.Equal("com.example.translate 1.0.0 · text", PluginApprovalMatcher.FormatMetadataLine(pending));

        var service = MakePlugin(
            "daemon",
            "Daemon",
            [PasteKind.Text],
            runtime: "service",
            isService: true,
            pasteTypes: Array.Empty<string>(),
            capabilities: ["devices.read"],
            capabilityLabels: ["Read paired devices and online status"],
            serviceStatus: ServicePluginStatus.Running,
            hasSettingsUi: true,
            canRestart: false);
        Assert.Equal("com.example.daemon 1.0.0", PluginApprovalMatcher.FormatMetadataLine(service));
        Assert.False(PluginApprovalMatcher.StillValid(service, service with { Runtime = "process" }));
        Assert.False(PluginApprovalMatcher.StillValid(service, service with { Capabilities = ["devices.read", "peer.psk"] }));
        var serviceApproval = PluginApprovalMatcher.CreateApproval(service);
        Assert.NotNull(serviceApproval);
        Assert.Equal("service", serviceApproval!.Runtime);
        Assert.Equal(["devices.read"], serviceApproval.Capabilities);
    }

    [Fact]
    public async Task PluginsStore_ServicePluginsExcludedFromMenusAndSupportSettingsAndRestart()
    {
        var host = new FakeHost();
        var crashed = MakePlugin(
            "daemon",
            "Daemon",
            [PasteKind.Text],
            runtime: "service",
            isService: true,
            pasteTypes: Array.Empty<string>(),
            capabilities: ["devices.read"],
            capabilityLabels: ["Read paired devices and online status"],
            enabled: true,
            runnable: true,
            hasErrorStatus: true,
            statusText: "1.0.0 · Crashed",
            serviceStatus: ServicePluginStatus.Crashed,
            hasSettingsUi: false,
            canRestart: true);
        var running = crashed with
        {
            Runnable = false,
            HasErrorStatus = false,
            StatusText = "1.0.0 · Running",
            ServiceStatus = ServicePluginStatus.Running,
            HasSettingsUi = true,
            CanRestart = false,
        };
        host.OnCurrentPlugins = () => new PluginListSnapshot(1, @"C:\plugins", [crashed]);
        var restartedPathTcs = new TaskCompletionSource<string>(TaskCreationOptions.RunContinuationsAsynchronously);
        host.OnRestartServicePlugin = dir =>
        {
            restartedPathTcs.TrySetResult(dir);
            return new PluginListSnapshot(2, @"C:\plugins", [running]);
        };
        var settingsPathTcs = new TaskCompletionSource<string>(TaskCreationOptions.RunContinuationsAsynchronously);
        host.OnOpenServicePluginSettings = dir => settingsPathTcs.TrySetResult(dir);

        using var store = new PluginsStore(new ImmediateDispatcher());
        store.Attach(host);

        Assert.Empty(store.ContributedMenuItems(PasteKind.Text));

        store.RestartServicePlugin(crashed.DirectoryPath);
        Assert.Equal(crashed.DirectoryPath, await restartedPathTcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.Equal(ServicePluginStatus.Running, store.Plugins[0].ServiceStatus);
        Assert.True(store.Plugins[0].HasSettingsUi);

        store.OpenSettings(crashed.DirectoryPath);
        Assert.Equal(crashed.DirectoryPath, await settingsPathTcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));
    }

    [Fact]
    public async Task PluginsStore_CrossMousePromoSubscribesBadgeNoticeDismissAndOwnedPrompt()
    {
        var host = new FakeHost();
        var initial = new CrossMousePromoSnapshot(
            Revision: 2,
            CrossmouseInstalled: false,
            CrossmouseBundled: true,
            HasCrossmouseEntitlement: false,
            OnlineDesktopCount: 2,
            ShowExtensionsBadge: true,
            ShowMainWindowNotice: true,
            NoticeKind: CrossMousePromoKind.TrialDiscovery,
            DevicesBannerKind: CrossMousePromoKind.TrialDiscovery,
            PluginsCardKind: CrossMousePromoKind.TrialDiscovery,
            InstallUrl: "https://crosspaste.com/crossmouse");
        var viewed = initial with
        {
            Revision = 3,
            ShowExtensionsBadge = false,
        };
        var completedAction = viewed with
        {
            Revision = 4,
            ShowMainWindowNotice = false,
            NoticeKind = CrossMousePromoKind.None,
        };
        var dismissed = completedAction with
        {
            Revision = 5,
            DevicesBannerKind = CrossMousePromoKind.None,
        };
        var ownedDismissed = dismissed with
        {
            Revision = 6,
            HasCrossmouseEntitlement = true,
            DevicesBannerKind = CrossMousePromoKind.None,
            PluginsCardKind = CrossMousePromoKind.OwnedInstall,
        };
        host.OnCurrentCrossmousePromo = () => initial;
        var markViewedTcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        host.OnMarkCrossmousePluginsPageViewed = () =>
        {
            markViewedTcs.TrySetResult(true);
            return viewed;
        };
        var completeActionTcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        host.OnCompleteCrossmouseNoticeAction = () =>
        {
            completeActionTcs.TrySetResult(true);
            return completedAction;
        };
        var dismissTcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        host.OnDismissCrossmouseNotice = () =>
        {
            dismissTcs.TrySetResult(true);
            return dismissed;
        };
        var ownedDismissTcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        host.OnDismissCrossmouseOwnedPrompt = () =>
        {
            ownedDismissTcs.TrySetResult(true);
            return ownedDismissed;
        };

        var openedUrls = new List<string>();
        using var store = new PluginsStore(new ImmediateDispatcher(), url => openedUrls.Add(url));
        var promoChangeCount = 0;
        var rev3Tcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        var rev4Tcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        var rev5Tcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        var rev6Tcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        store.CrossMousePromoChanged += () =>
        {
            Interlocked.Increment(ref promoChangeCount);
            if (store.CrossMousePromo.Revision == 3)
            {
                rev3Tcs.TrySetResult(true);
            }
            else if (store.CrossMousePromo.Revision == 4)
            {
                rev4Tcs.TrySetResult(true);
            }
            else if (store.CrossMousePromo.Revision == 5)
            {
                rev5Tcs.TrySetResult(true);
            }
            else if (store.CrossMousePromo.Revision == 6)
            {
                rev6Tcs.TrySetResult(true);
            }
        };
        store.Attach(host);
        Assert.Equal(1, Volatile.Read(ref promoChangeCount));

        Assert.True(store.CrossMousePromo.ShowExtensionsBadge);
        Assert.True(store.CrossMousePromo.ShowMainWindowNotice);
        Assert.Equal(CrossMousePromoKind.TrialDiscovery, store.CrossMousePromo.NoticeKind);
        Assert.Equal(CrossMousePromoKind.TrialDiscovery, store.CrossMousePromo.DevicesBannerKind);
        Assert.Equal(CrossMousePromoKind.TrialDiscovery, store.CrossMousePromo.PluginsCardKind);

        store.OpenCrossMouseInstallUrl();
        Assert.Equal(["https://crosspaste.com/crossmouse"], openedUrls);

        // Redelivering an identical same-revision snapshot must not re-fire CrossMousePromoChanged.
        host.LastCrossMousePromoListener!.OnCrossmousePromoChanged(initial with { });
        Assert.Equal(1, Volatile.Read(ref promoChangeCount));

        // Stale revision is ignored.
        host.LastCrossMousePromoListener!.OnCrossmousePromoChanged(initial with { Revision = 1, ShowMainWindowNotice = false });
        Assert.True(store.CrossMousePromo.ShowMainWindowNotice);
        Assert.Equal(1, Volatile.Read(ref promoChangeCount));

        store.MarkCrossMousePluginsPageViewed();
        Assert.True(await markViewedTcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.True(await rev3Tcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.False(store.CrossMousePromo.ShowExtensionsBadge);
        Assert.True(store.CrossMousePromo.ShowMainWindowNotice);

        store.CompleteCrossMouseNoticeAction();
        Assert.True(await completeActionTcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.True(await rev4Tcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.False(store.CrossMousePromo.ShowMainWindowNotice);
        Assert.Equal(CrossMousePromoKind.None, store.CrossMousePromo.NoticeKind);

        store.DismissCrossMouseNotice();
        Assert.True(await dismissTcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.True(await rev5Tcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.False(store.CrossMousePromo.ShowMainWindowNotice);
        Assert.Equal(CrossMousePromoKind.None, store.CrossMousePromo.DevicesBannerKind);

        store.DismissCrossMouseOwnedPrompt();
        Assert.True(await ownedDismissTcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.True(await rev6Tcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));
        Assert.Equal(CrossMousePromoKind.OwnedInstall, store.CrossMousePromo.PluginsCardKind);

        var sub = host.LastCrossMousePromoSubscription;
        store.Detach();
        Assert.True(sub!.Cancelled);
    }

    [Fact]
    public async Task PluginsStore_OfficialPluginsInstallConsentCancelUninstallAndDispatch()
    {
        var host = new FakeHost();
        var consentPlugin = MakePlugin(
            dirName: PluginsStore.CrossMousePluginId,
            displayName: "CrossMouse",
            supportedKinds: Array.Empty<PasteKind>(),
            enabled: false,
            toggleable: true,
            runnable: false,
            hasErrorStatus: false,
            statusText: "Disabled",
            hosts: Array.Empty<string>(),
            runtime: "service",
            isService: true,
            pasteTypes: Array.Empty<string>(),
            capabilities: new[] { "devices.read" },
            capabilityLabels: new[] { "Read devices" },
            serviceStatus: ServicePluginStatus.Stopped,
            hasSettingsUi: false,
            canRestart: false) with
        {
            Id = PluginsStore.CrossMousePluginId,
            Version = "0.1.0",
        };

        var initialOfficial = new OfficialPluginsSnapshot(
            Revision: 2,
            CheckingUpdates: false,
            Plugins: new[]
            {
                new OfficialPluginViewModel(
                    PluginId: PluginsStore.CrossMousePluginId,
                    DisplayName: "CrossMouse",
                    Description: "Share mouse and keyboard across devices",
                    Installed: false,
                    IsAppBundled: false,
                    StoreManaged: false,
                    InstalledDirectory: null,
                    InstalledVersion: null,
                    LatestVersion: "0.1.0",
                    HasUpdate: false,
                    Action: OfficialPluginAction.Install,
                    PrimaryActionLabel: "Install",
                    SecondaryStatusText: "v0.1.0",
                    InstallPhase: OfficialPluginInstallPhase.Idle,
                    ProgressPercent: null,
                    DownloadedBytes: 0,
                    TotalBytes: 0,
                    ProgressText: null,
                    ErrorMessage: null,
                    CanCancel: false,
                    CanUninstall: false,
                    LearnMoreUrl: "https://crosspaste.com/en/crossmouse"),
            });

        host.OnCurrentOfficialPlugins = () => initialOfficial;
        var installGate = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
        var cancelCalledTcs = new TaskCompletionSource<string>(TaskCreationOptions.RunContinuationsAsynchronously);
        var uninstallCalledTcs = new TaskCompletionSource<string>(TaskCreationOptions.RunContinuationsAsynchronously);

        host.OnInstallOrUpdateOfficialPlugin = pluginId =>
        {
            installGate.Task.GetAwaiter().GetResult();
            return new OfficialPluginInstallOutcome(
                PluginId: pluginId,
                Version: "0.1.0",
                DirectoryPath: consentPlugin.DirectoryPath,
                WasUpgrade: false,
                AutoEnabled: false,
                RequiresEnableConsent: true,
                PluginForConsent: consentPlugin);
        };
        host.OnCancelOfficialPluginInstall = pluginId => cancelCalledTcs.TrySetResult(pluginId);
        host.OnUninstallOfficialPlugin = (pluginId, _) =>
        {
            uninstallCalledTcs.TrySetResult(pluginId);
            return new PluginListSnapshot(5, host.StoredPluginsDirectory, Array.Empty<PluginItemViewModel>());
        };

        using var store = new PluginsStore(new ImmediateDispatcher());
        var consentRequestedTcs = new TaskCompletionSource<PluginItemViewModel>(TaskCreationOptions.RunContinuationsAsynchronously);
        store.EnableConsentRequested += p => consentRequestedTcs.TrySetResult(p);

        store.Attach(host);
        Assert.NotNull(store.CrossMouseOfficialPlugin);
        Assert.Equal(OfficialPluginAction.Install, store.CrossMouseOfficialPlugin!.Action);

        // Starting install must NOT block CancelOfficialPluginInstall.
        store.PerformOfficialPluginPrimaryAction(store.CrossMouseOfficialPlugin!);
        store.CancelOfficialPluginInstall(PluginsStore.CrossMousePluginId);
        Assert.Equal(
            PluginsStore.CrossMousePluginId,
            await cancelCalledTcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));

        // Completing install with RequiresEnableConsent triggers EnableConsentRequested.
        installGate.TrySetResult(true);
        var requested = await consentRequestedTcs.Task.WaitAsync(TimeSpan.FromSeconds(5));
        Assert.Equal(consentPlugin.DirectoryPath, requested.DirectoryPath);

        // Stale official revision is dropped; newer revision updates the view model.
        host.LastOfficialPluginsListener!.OnOfficialPluginsChanged(initialOfficial with { Revision = 1 });
        Assert.Equal(2UL, store.OfficialPlugins.Revision);
        host.LastOfficialPluginsListener!.OnOfficialPluginsChanged(initialOfficial with { Revision = 3 });
        Assert.Equal(3UL, store.OfficialPlugins.Revision);

        // Uninstall forwards plugin ID and applies returned plugin list snapshot.
        store.UninstallOfficialPlugin(PluginsStore.CrossMousePluginId);
        Assert.Equal(
            PluginsStore.CrossMousePluginId,
            await uninstallCalledTcs.Task.WaitAsync(TimeSpan.FromSeconds(5)));

        var officialSub = host.LastOfficialPluginsSubscription;
        store.Detach();
        Assert.True(officialSub!.Cancelled);
    }

    [Fact]
    public void PluginsStore_ActivateOrInstallCrossMouse_OpensConsentWithoutDownloadingWhenBundled()
    {
        var host = new FakeHost();
        var bundledPlugin = MakePlugin(
            dirName: PluginsStore.CrossMousePluginId,
            displayName: "CrossMouse",
            supportedKinds: Array.Empty<PasteKind>(),
            enabled: false,
            toggleable: true,
            runnable: false,
            hasErrorStatus: false,
            statusText: "0.1.0 · Background service",
            hosts: Array.Empty<string>(),
            runtime: "service",
            isService: true,
            pasteTypes: Array.Empty<string>(),
            capabilities: new[] { "devices.read" },
            capabilityLabels: new[] { "Read devices" },
            serviceStatus: ServicePluginStatus.Stopped,
            hasSettingsUi: false,
            canRestart: false) with
        {
            DirectoryPath = @"C:\Program Files\CrossPaste\plugins\com.crosspaste.mouse",
            IsAppBundled = true,
            Id = PluginsStore.CrossMousePluginId,
            Version = "0.1.0",
            LicenseNotice = "CrossMouse is a separate commercial plugin.",
        };

        var installTriggered = false;
        host.OnCurrentPlugins = () => new PluginListSnapshot(1, host.StoredPluginsDirectory, [bundledPlugin]);
        host.OnCurrentOfficialPlugins = () => new OfficialPluginsSnapshot(
            Revision: 2,
            CheckingUpdates: false,
            Plugins:
            [
                new OfficialPluginViewModel(
                    PluginId: PluginsStore.CrossMousePluginId,
                    DisplayName: "CrossMouse",
                    Description: "Share mouse and keyboard across devices",
                    Installed: true,
                    IsAppBundled: true,
                    StoreManaged: true,
                    InstalledDirectory: bundledPlugin.DirectoryPath,
                    InstalledVersion: "0.1.0",
                    LatestVersion: null,
                    HasUpdate: false,
                    Action: OfficialPluginAction.Enable,
                    PrimaryActionLabel: "Start 7-day free trial",
                    SecondaryStatusText: "v0.1.0 · Built-in",
                    InstallPhase: OfficialPluginInstallPhase.Idle,
                    ProgressPercent: null,
                    DownloadedBytes: 0,
                    TotalBytes: 0,
                    ProgressText: null,
                    ErrorMessage: null,
                    CanCancel: false,
                    CanUninstall: false,
                    LearnMoreUrl: "https://crosspaste.com/en/crossmouse"),
            ]);
        host.OnInstallOrUpdateOfficialPlugin = _ =>
        {
            installTriggered = true;
            throw new InvalidOperationException("must not download bundled plugin");
        };

        using var store = new PluginsStore(new ImmediateDispatcher());
        PluginItemViewModel? requestedConsent = null;
        store.EnableConsentRequested += p => requestedConsent = p;

        store.Attach(host);
        store.ActivateOrInstallCrossMouse();

        Assert.False(installTriggered);
        Assert.NotNull(requestedConsent);
        Assert.Equal(bundledPlugin.DirectoryPath, requestedConsent!.DirectoryPath);
        Assert.True(requestedConsent.IsAppBundled);
        Assert.False(store.CrossMouseOfficialPlugin!.CanUninstall);
    }

    // -------------------------------------------------------------------------
    // Windows OCR Language Catalog, Preferences Store & Text Formatter
    // -------------------------------------------------------------------------

    [Fact]
    public void WindowsOcrLanguageCatalog_ResolvesExactPrefixLegacyAndScriptSafeTags()
    {
        var installed = new[] { "en-US", "zh-Hans-CN", "ja", "de-DE" };

        Assert.Equal("zh-Hans-CN", WindowsOcrLanguageCatalog.ResolveInstalledLanguageTag("zh-hans-cn", installed));
        Assert.Equal("zh-Hans-CN", WindowsOcrLanguageCatalog.ResolveInstalledLanguageTag("chi_sim", installed));
        Assert.Equal("en-US", WindowsOcrLanguageCatalog.ResolveInstalledLanguageTag("eng", installed));
        Assert.Equal("ja", WindowsOcrLanguageCatalog.ResolveInstalledLanguageTag("ja-JP", installed));
        Assert.Equal("ja", WindowsOcrLanguageCatalog.ResolveInstalledLanguageTag("jpn", installed));
        Assert.Equal("de-DE", WindowsOcrLanguageCatalog.ResolveInstalledLanguageTag("deu", installed));

        // Script safety: chi_tra (zh-Hant) must NOT silently map onto zh-Hans-CN.
        Assert.Null(WindowsOcrLanguageCatalog.ResolveInstalledLanguageTag("chi_tra", installed));
        Assert.Null(WindowsOcrLanguageCatalog.ResolveInstalledLanguageTag("zh-Hant", installed));
    }

    [Fact]
    public void WindowsOcrLanguageCatalog_LegacyMigrationPrefersNonLatinOverEnglish()
    {
        var installed = new[] { "en-US", "zh-Hans-CN", "ja" };

        // Windows zh-Hans-CN OCR engine also recognizes English/ASCII, whereas en-US drops Chinese.
        Assert.Equal("zh-Hans-CN", WindowsOcrLanguageCatalog.MigrateLegacyOcrLanguage("eng+chi_sim", installed));
        Assert.Equal("ja", WindowsOcrLanguageCatalog.MigrateLegacyOcrLanguage("eng+jpn", installed));
        Assert.Equal("en-US", WindowsOcrLanguageCatalog.MigrateLegacyOcrLanguage("eng", installed));
        Assert.Null(WindowsOcrLanguageCatalog.MigrateLegacyOcrLanguage("kor+fra", installed));
    }

    [Fact]
    public void WindowsOcrLanguageCatalog_ResolveEffectiveFallsBackToAutoWhenUninstalled()
    {
        var installed = new[] { "en-US", "zh-Hans-CN" };

        Assert.Null(WindowsOcrLanguageCatalog.ResolveEffectiveLanguageTag(
            WindowsOcrConfig.DefaultAuto,
            installed));
        Assert.Equal("zh-Hans-CN", WindowsOcrLanguageCatalog.ResolveEffectiveLanguageTag(
            new WindowsOcrConfig(WindowsOcrLanguageMode.Custom, "zh-Hans-CN"),
            installed));
        Assert.Null(WindowsOcrLanguageCatalog.ResolveEffectiveLanguageTag(
            new WindowsOcrConfig(WindowsOcrLanguageMode.Custom, "ja"),
            installed));
    }

    [Fact]
    public void WindowsOcrPreferencesStore_PersistsIsolatedPrefsAndMigratesLegacyReadOnly()
    {
        var tempDir = Path.Combine(Path.GetTempPath(), $"crosspaste-win-ocr-test-{Guid.NewGuid():N}");
        Directory.CreateDirectory(tempDir);
        try
        {
            var prefsFile = Path.Combine(tempDir, "windows_ocr_prefs.json");
            var store = new WindowsOcrPreferencesStore(prefsFile);
            var installed = new[] { "en-US", "zh-Hans-CN" };

            Assert.False(store.HasExplicitPreference());

            // Read-only legacy migration before user saves Windows prefs.
            var migrated = store.Load("eng+chi_sim", installed);
            Assert.Equal(WindowsOcrLanguageMode.Custom, migrated.Mode);
            Assert.Equal("zh-Hans-CN", migrated.SelectedLanguageTag);
            Assert.False(store.HasExplicitPreference());

            // Explicit Auto overrides legacy config.
            store.SaveAuto("zh-Hans-CN");
            Assert.True(store.HasExplicitPreference());
            var afterAuto = store.Load("eng+chi_sim", installed);
            Assert.Equal(WindowsOcrLanguageMode.Auto, afterAuto.Mode);
            Assert.Equal("zh-Hans-CN", afterAuto.SelectedLanguageTag);

            // Explicit Custom persists selected language tag.
            store.SaveCustomLanguage("en-US");
            var afterCustom = store.Load("chi_sim", installed);
            Assert.Equal(WindowsOcrLanguageMode.Custom, afterCustom.Mode);
            Assert.Equal("en-US", afterCustom.SelectedLanguageTag);
            Assert.Null(afterCustom.MissingLanguageTag);

            // When a previously saved custom language pack is uninstalled, Load preserves it in MissingLanguageTag.
            store.SaveCustomLanguage("ja-JP");
            var afterUninstall = store.Load("chi_sim", installed);
            Assert.Equal(WindowsOcrLanguageMode.Custom, afterUninstall.Mode);
            Assert.Null(afterUninstall.SelectedLanguageTag);
            Assert.Equal("ja-JP", afterUninstall.MissingLanguageTag);
        }
        finally
        {
            try
            {
                Directory.Delete(tempDir, recursive: true);
            }
            catch
            {
                // Ignore temp cleanup failure.
            }
        }
    }

    [Fact]
    public void WindowsOcrPreferencesStore_TrySaveReturnsFalseWithoutThrowingWhenTargetIsUnwritable()
    {
        var tempDir = Path.Combine(Path.GetTempPath(), $"crosspaste-win-ocr-unwritable-{Guid.NewGuid():N}");
        // Create a directory at the target file path so File.Move/overwrite deterministically fails.
        Directory.CreateDirectory(tempDir);
        try
        {
            var store = new WindowsOcrPreferencesStore(tempDir);
            Assert.False(store.TrySaveAuto("en-US", out var autoError));
            Assert.False(string.IsNullOrWhiteSpace(autoError));

            Assert.False(store.TrySaveCustomLanguage("zh-Hans-CN", out var customError));
            Assert.False(string.IsNullOrWhiteSpace(customError));
        }
        finally
        {
            try
            {
                Directory.Delete(tempDir, recursive: true);
            }
            catch
            {
                // Ignore temp cleanup failure.
            }
        }
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public void WindowsOcrEligibility_ExcludesSingleSvgCardsAndAllowsRasterAndMultiImageCards()
    {
        static PasteCardViewModel MakeImageCard(
            string? thumb,
            string? primaryPath,
            string? primaryName,
            uint? fileCount,
            bool isLoading = false,
            PasteKind kind = PasteKind.Image) => new(
            Id: 1,
            CreatedAtMs: 0,
            Kind: kind,
            Preview: string.Empty,
            Title: null,
            SourceApp: null,
            SourceIconPath: null,
            ThumbnailPath: thumb,
            ColorArgb: null,
            FileCount: fileCount,
            CharCount: null,
            UrlTitle: null,
            UrlRaw: null,
            PrimaryFileName: primaryName,
            PrimaryFilePath: primaryPath,
            ExternalFolderName: null,
            IsRefFiles: false,
            ImageWidth: null,
            ImageHeight: null,
            RichBackgroundArgb: null,
            RichPreviewHtml: null,
            RichPreviewRtf: null,
            SizeBytes: 128,
            Favorite: false,
            IsRemote: false,
            IsLoading: isLoading);

        Assert.False(WindowsOcrEligibility.CanExtractText(MakeImageCard(@"C:\img\logo.svg", @"C:\img\logo.svg", "logo.svg", 1)));
        Assert.False(WindowsOcrEligibility.CanExtractText(MakeImageCard(null, @"C:\img\vector.SVG", "vector.SVG", null)));
        Assert.False(WindowsOcrEligibility.CanExtractText(MakeImageCard(@"C:\img\photo.png", @"C:\img\photo.png", "photo.png", 1, isLoading: true)));
        Assert.False(WindowsOcrEligibility.CanExtractText(MakeImageCard(@"C:\img\photo.png", @"C:\img\photo.png", "photo.png", 1, kind: PasteKind.File)));

        Assert.True(WindowsOcrEligibility.CanExtractText(MakeImageCard(@"C:\img\photo.png", @"C:\img\photo.png", "photo.png", 1)));
        Assert.True(WindowsOcrEligibility.CanExtractText(MakeImageCard(@"C:\img\logo.svg", @"C:\img\logo.svg", "logo.svg", 2)));

        // Multi-image batch inspection: pure SVG batches are hidden, mixed raster+SVG batches remain eligible.
        var multiSvgCard = MakeImageCard(@"C:\img\a.svg", @"C:\img\a.svg", "a.svg", 2);
        Assert.False(WindowsOcrEligibility.CanExtractText(multiSvgCard, [@"C:\img\a.svg", @"C:\img\b.SVG"]));
        Assert.True(WindowsOcrEligibility.CanExtractText(multiSvgCard, [@"C:\img\a.svg", @"C:\img\b.png"]));
        Assert.True(WindowsOcrEligibility.CanExtractText(multiSvgCard, [@"C:\img\a.png", @"C:\img\b.jpg"]));
    }

    [Fact]
    public void WindowsOcrTextFormatter_RemovesCjkSpuriousSpacesAndPreservesLatinAndKoreanSpaces()
    {
        Assert.Equal(
            "你好世界",
            WindowsOcrTextFormatter.FormatLine(["你", "好", "世", "界"]));

        Assert.Equal(
            "Hello World 123",
            WindowsOcrTextFormatter.FormatLine(["Hello", "World", "123"]));

        Assert.Equal(
            "使用Windows OCR功能，非常快！",
            WindowsOcrTextFormatter.FormatLine(["使", "用", "Windows", "OCR", "功", "能", "，", "非", "常", "快", "！"]));

        Assert.Equal(
            "こんにちは世界",
            WindowsOcrTextFormatter.FormatLine(["こ", "ん", "に", "ち", "は", "世", "界"]));

        // Korean uses real word spaces and must keep them.
        Assert.Equal(
            "안녕하세요 세계",
            WindowsOcrTextFormatter.FormatLine(["안녕하세요", "세계"]));

        Assert.Equal(
            "Line 1\nLine 2",
            WindowsOcrTextFormatter.JoinImageResults(["  Line 1  ", "", "   ", "Line 2\n"]));
    }

    [Fact]
    public void WindowsOcrTextFormatter_ComputeScaledDimensionsClampsOversizedImages()
    {
        Assert.Equal((1920u, 1080u), WindowsOcrTextFormatter.ComputeScaledDimensions(1920, 1080, 10000));
        Assert.Equal((10000u, 5000u), WindowsOcrTextFormatter.ComputeScaledDimensions(20000, 10000, 10000));
        Assert.Equal((2500u, 10000u), WindowsOcrTextFormatter.ComputeScaledDimensions(5000, 20000, 10000));
        Assert.Equal((10000u, 1u), WindowsOcrTextFormatter.ComputeScaledDimensions(100000, 2, 10000));
    }

    [Fact]
    public void MainWindowRouteMetadata_RoutesOcrSettingsUnderExtension()
    {
        Assert.Equal("ocr_settings", MainWindowRouteMetadata.TitleKey(MainWindowRoute.OcrSettings));
        Assert.Equal(MainWindowRoute.Extension, MainWindowRouteMetadata.SidebarRoot(MainWindowRoute.OcrSettings));
    }

    [Fact]
    public async Task HistoryStore_RecordExtractedTextAsync_WorksWhenDetachedWithHostOverride()
    {
        var host = new FakeHost();
        using var store = new HistoryStore(new ImmediateDispatcher());

        // Blank text is a no-op.
        Assert.Null(await store.RecordExtractedTextAsync("   ", hostOverride: host));
        Assert.Empty(host.RecordedExtractedTexts);

        // Detached HistoryStore still succeeds when given the active host override.
        var outcome = await store.RecordExtractedTextAsync("Extracted OCR text", hostOverride: host);
        Assert.NotNull(outcome);
        Assert.True(outcome!.WrittenToClipboard);
        Assert.Equal(["Extracted OCR text"], host.RecordedExtractedTexts);
    }
}
