using CrossPaste.Core;
using CrossPaste.FFI;
using Xunit;

namespace CrossPaste.Core.Tests;

public sealed class NetworkProfileDiagnosisTests
{
    private static NetworkProfileSnapshot BlockingSnapshot(
        ulong revision,
        NetworkProfile profile = NetworkProfile.Public,
        bool dismissed = false,
        bool dialogVisible = true) => new(
            Revision: revision,
            Profile: profile,
            MdnsAllowed: false,
            IsLikelyBlocking: true,
            IsWarningDismissed: dismissed,
            IsWarningDialogVisible: dialogVisible);

    [Fact]
    public void Store_AttachSubscribesAndDeliversBlockingUpdates()
    {
        var dispatcher = new ImmediateUiDispatcher();
        var host = new FakeHost
        {
            StoredNetworkProfile = NetworkProfileStore.DefaultSnapshot(),
        };
        using var store = new NetworkProfileStore(dispatcher);

        var received = new List<NetworkProfileSnapshot>();
        store.StateChanged += snap => received.Add(snap);

        store.Attach(host);
        Assert.True(store.IsAttached);
        Assert.False(store.IsLikelyBlocking);
        Assert.False(store.IsWarningDialogVisible);
        Assert.NotNull(host.LastNetworkProfileListener);

        var blocking = BlockingSnapshot(revision: 2, dialogVisible: true);
        host.LastNetworkProfileListener!.OnSnapshot(blocking);
        Assert.Single(received);
        Assert.True(store.IsLikelyBlocking);
        Assert.True(store.IsWarningDialogVisible);
        Assert.Equal(NetworkProfile.Public, store.Snapshot.Profile);
        Assert.False(store.Snapshot.MdnsAllowed);

        // Stale revision must be ignored.
        host.LastNetworkProfileListener.OnSnapshot(BlockingSnapshot(revision: 1, dialogVisible: false));
        Assert.Single(received);
        Assert.True(store.IsWarningDialogVisible);

        // Non-blocking snapshot forces dialog visibility off even if raw flag were true.
        var fixedSnap = new NetworkProfileSnapshot(
            Revision: 3,
            Profile: NetworkProfile.Private,
            MdnsAllowed: true,
            IsLikelyBlocking: false,
            IsWarningDismissed: false,
            IsWarningDialogVisible: true);
        host.LastNetworkProfileListener.OnSnapshot(fixedSnap);
        Assert.Equal(2, received.Count);
        Assert.False(store.IsLikelyBlocking);
        Assert.False(store.IsWarningDialogVisible);

        store.Detach();
        Assert.True(host.LastNetworkProfileSubscription!.Cancelled);
        Assert.True(host.LastNetworkProfileSubscription.Disposed);

        // Post-detach callbacks are dropped by the invalidated bridge.
        host.LastNetworkProfileListener.OnSnapshot(BlockingSnapshot(revision: 4));
        Assert.Equal(2, received.Count);
    }

    [Fact]
    public void Store_ForwardsMainWindowVisibilityAcrossAttachAndDetach()
    {
        var dispatcher = new ImmediateUiDispatcher();
        var host = new FakeHost();
        using var store = new NetworkProfileStore(dispatcher);

        // Visibility set before Attach is replayed once host attaches.
        store.SetMainWindowVisible(true);
        store.SetMainWindowVisible(true); // deduplicated
        Assert.Empty(host.RecordedMainWindowVisibility);

        store.Attach(host);
        Assert.Equal([true], host.RecordedMainWindowVisibility);

        store.SetMainWindowVisible(false);
        store.SetMainWindowVisible(false); // deduplicated
        Assert.Equal([true, false], host.RecordedMainWindowVisibility);

        store.SetMainWindowVisible(true);
        Assert.Equal([true, false, true], host.RecordedMainWindowVisibility);

        // Detaching while visible sends false so host polling pauses cleanly.
        store.Detach();
        Assert.Equal([true, false, true, false], host.RecordedMainWindowVisibility);
    }

    [Fact]
    public void Store_ForwardsCommandsAndOpenSettingsThenDismissOrder()
    {
        var dispatcher = new ImmediateUiDispatcher();
        var host = new FakeHost();
        using var store = new NetworkProfileStore(dispatcher);
        store.Attach(host);

        store.Refresh();
        store.ShowWarning();
        store.OpenNetworkSettings();
        store.DismissWarning();
        store.OpenNetworkSettingsAndDismiss();

        Assert.Equal(
            ["refresh", "show", "open_settings", "dismiss", "open_settings", "dismiss"],
            host.RecordedNetworkProfileCommands);
    }

    [Fact]
    public void Store_OfflineShowAndDismissUpdateLocalSnapshot()
    {
        var dispatcher = new ImmediateUiDispatcher();
        var initial = BlockingSnapshot(revision: 1, dismissed: false, dialogVisible: true);
        using var store = new NetworkProfileStore(dispatcher, initial);

        Assert.True(store.IsWarningDialogVisible);
        store.DismissWarning();
        Assert.False(store.IsWarningDialogVisible);
        Assert.True(store.IsWarningDismissed);

        store.ShowWarning();
        Assert.True(store.IsWarningDialogVisible);
    }

    [Fact]
    public void ThemePaletteHelper_FallbackWarningColorsMatchKotlinThemeExt()
    {
        var light = ThemePaletteHelper.CreateFallbackPalette(isDark: false);
        Assert.Equal(0xFFD9_7706u, light.Warning.Color);
        Assert.Equal(0xFFFF_FFFFu, light.Warning.OnColor);
        Assert.Equal(0xFFFE_F3C7u, light.Warning.Container);
        Assert.Equal(0xFF78_350Fu, light.Warning.OnContainer);
        Assert.Equal(0xFFFF_FBEBu, light.Warning.Surface);

        var dark = ThemePaletteHelper.CreateFallbackPalette(isDark: true);
        Assert.Equal(0xFFFB_BF24u, dark.Warning.Color);
        Assert.Equal(0xFF78_350Fu, dark.Warning.OnColor);
        Assert.Equal(0xFF78_350Fu, dark.Warning.Container);
        Assert.Equal(0xFFFE_F3C7u, dark.Warning.OnContainer);
        Assert.Equal(0xFF45_1A03u, dark.Warning.Surface);
    }

    [Fact]
    public void LocaleStore_ProvidesOfflineFallbackStringsForNetworkWarning()
    {
        var dispatcher = new ImmediateUiDispatcher();
        using var locale = new LocaleStore(dispatcher);

        Assert.Equal("Network warning", locale.T("network_warning"));
        Assert.Equal("Hide", locale.T("network_warning_dismiss"));
        Assert.Equal("Open network settings", locale.T("open_network_settings"));
        Assert.Contains("Network Discovery", locale.T("windows_network_discovery_blocked_warning"));
        Assert.Equal("Couldn't open browser", locale.T("failed_to_open_browser"));
    }
}
