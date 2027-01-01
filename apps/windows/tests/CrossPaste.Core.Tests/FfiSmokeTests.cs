using CrossPaste.FFI;
using Xunit;

namespace CrossPaste.Core.Tests;

/// <summary>
/// End-to-end FFI smoke test against the real compiled <c>crosspaste_ffi.dll</c>.
/// Verifies DLL loading, AppHost startup/shutdown, history queries, foreign HistoryListener
/// callback delivery and cancellation, and single-instance lock release on restart.
/// </summary>
public sealed class FfiSmokeTests
{
    private sealed class RecordingListener : HistoryListener
    {
        private readonly TaskCompletionSource<HistorySnapshot> _firstSnapshot =
            new(TaskCreationOptions.RunContinuationsAsynchronously);
        private readonly TaskCompletionSource<HistorySnapshot> _secondGenerationSnapshot =
            new(TaskCreationOptions.RunContinuationsAsynchronously);

        public Task<HistorySnapshot> FirstSnapshot => _firstSnapshot.Task;
        public Task<HistorySnapshot> SecondGenerationSnapshot => _secondGenerationSnapshot.Task;

        public void OnSnapshot(HistorySnapshot snapshot)
        {
            _firstSnapshot.TrySetResult(snapshot);
            if (snapshot.QueryGeneration >= 2)
            {
                _secondGenerationSnapshot.TrySetResult(snapshot);
            }
        }
    }

    [Fact]
    [Trait("Category", "FfiSmoke")]
    public async Task RealRustDll_StartsQueriesSubscribesCancelsAndRestarts()
    {
        if (!OperatingSystem.IsWindows())
        {
            return;
        }

        var dllPath = Path.Combine(AppContext.BaseDirectory, "crosspaste_ffi.dll");
        Assert.True(File.Exists(dllPath), $"Expected native library at {dllPath}");

        // Isolate USERPROFILE so Release smoke tests never collide with a live CrossPaste instance's
        // app.lock or touch the developer's production %USERPROFILE%\.crosspaste directory, and disable
        // OS launch-at-login sync so Release FFI startup never touches HKCU\...\Run\CrossPaste.
        var tempHome = Path.Combine(Path.GetTempPath(), $"crosspaste-ffi-smoke-{Guid.NewGuid():N}");
        Directory.CreateDirectory(tempHome);
        var originalUserProfile = Environment.GetEnvironmentVariable("USERPROFILE");
        var originalDisableAutoStartSync = Environment.GetEnvironmentVariable("CROSSPASTE_DISABLE_AUTO_START_SYNC");
        var originalDisableNativeMessaging = Environment.GetEnvironmentVariable("CROSSPASTE_DISABLE_NATIVE_MESSAGING_HOST_REGISTRATION");
        Environment.SetEnvironmentVariable("USERPROFILE", tempHome);
        Environment.SetEnvironmentVariable("CROSSPASTE_DISABLE_AUTO_START_SYNC", "1");
        Environment.SetEnvironmentVariable("CROSSPASTE_DISABLE_NATIVE_MESSAGING_HOST_REGISTRATION", "1");

        try
        {
            using (var host = FfiCrossPasteHost.Start())
            {
                Assert.True(host.IsRunning());
                Assert.True(host.IsFirstLaunch());
                Assert.False(string.IsNullOrWhiteSpace(host.AppInstanceId()));

                var syncStatus = host.SyncStatus();
                Assert.True(syncStatus is SyncStatus.Running or SyncStatus.Unavailable);
                host.ReleaseIdleMemory();

                // Verify live Devices & Pairing QR FFI round-trip.
                var devices = host.CurrentDevices();
                Assert.Equal(host.AppInstanceId(), devices.LocalDevice.AppInstanceId);
                host.PairingQrStart();
                host.PairingQrStop();

                // Verify live Global Shortcuts FFI round-trip (catalog, validation, update, clear).
                var catalog = host.ShortcutKeyCatalog();
                Assert.Equal(81, catalog.Length);
                var shortcuts = host.CurrentShortcuts();
                Assert.Contains(shortcuts.Bindings, b => b.Action == ShortcutAction.ShowSearch && b.Keys.Length > 0);
                var reserved = host.UpdateShortcut(
                    ShortcutAction.PastePlainText,
                    [WindowsShortcutKeyMapper.VcControl, WindowsShortcutKeyMapper.VcV]);
                Assert.IsType<ShortcutUpdateResult.ReservedForPaste>(reserved);
                var updated = host.UpdateShortcut(
                    ShortcutAction.PastePlainText,
                    [WindowsShortcutKeyMapper.VcControl, WindowsShortcutKeyMapper.VcShift, 20]);
                var updatedOk = Assert.IsType<ShortcutUpdateResult.Updated>(updated);
                Assert.Contains(
                    updatedOk.Snapshot.Bindings,
                    b => b.Action == ShortcutAction.PastePlainText
                        && b.Keys.Select(k => k.Label).SequenceEqual(["Ctrl", "Shift", "T"]));
                var cleared = host.UpdateShortcut(ShortcutAction.PastePlainText, Array.Empty<int>());
                Assert.IsType<ShortcutUpdateResult.Updated>(cleared);

                // Verify live Storage Management & Import/Export FFI round-trip.
                var cleanOptions = CrosspasteFfiMethods.CleanTimeOptions();
                Assert.Equal(16, cleanOptions.Length);
                Assert.Equal("1.5 KB", CrosspasteFfiMethods.FormatStorageBytes(1536));

                var allStats = host.GetStorageStatistics(taggedOnly: false);
                var taggedStats = host.GetStorageStatistics(taggedOnly: true);
                Assert.Equal(6L, allStats.PasteCount);
                Assert.True(allStats.PasteCount >= taggedStats.PasteCount);
                Assert.Equal(6UL, host.ClearUntaggedPastes());

                var validLargeFileDir = Path.Combine(tempHome, "large-files");
                Directory.CreateDirectory(validLargeFileDir);
                Assert.Null(host.ValidateLargeFileDestination(validLargeFileDir));
                Assert.Equal("directory_not_exist", host.ValidateLargeFileDestination(Path.Combine(tempHome, "missing-dir")));

                var exportDir = Path.Combine(tempHome, "exports");
                Directory.CreateDirectory(exportDir);
                var exportResult = host.ExportPastes(
                    new ExportRequest(
                        Kinds: StorageStore.ExportableKinds,
                        OnlyTagged: false,
                        MaxFileSizeMib: null,
                        ExportDir: exportDir),
                    listener: null);
                Assert.IsType<ExportResult.Empty>(exportResult);

                var importMissing = host.ImportPastes(
                    Path.Combine(tempHome, "nonexistent.data"),
                    listener: null);
                Assert.IsType<ImportResult.Failed>(importMissing);

                // Verify live Notification Center, Changelog, Update Check, Plugins dir & CLI tool FFI.
                var initialNotices = host.LoadSavedNotifications();
                Assert.True(initialNotices.Loaded);
                Assert.True(host.SaveNotification(
                    "update_available",
                    null,
                    NotificationMessageType.Info,
                    "ffi-smoke-once",
                    Array.Empty<string>()));
                var afterSave = host.CurrentSavedNotifications();
                Assert.True(afterSave.HasSavedNotifications);
                var afterClear = host.ClearSavedNotifications();
                Assert.False(afterClear.HasSavedNotifications);

                var seededSettings = host.SeedChangelogVersionIfNeeded();
                Assert.False(string.IsNullOrWhiteSpace(seededSettings.AppVersion));
                var changelogEntries = host.LoadChangelogEntries();
                Assert.NotEmpty(changelogEntries);
                var pluginsDir = host.PluginsDirectory();
                Assert.False(string.IsNullOrWhiteSpace(pluginsDir));

                // Verify live Plugins runtime & OCR RecordExtractedText FFI round-trip.
                var reloadedPlugins = host.ReloadPlugins();
                Assert.Equal(pluginsDir, reloadedPlugins.PluginsDirectory);
                Assert.Contains(
                    reloadedPlugins.Plugins,
                    p => string.Equals(p.Id, "com.crosspaste.sample.translate", StringComparison.Ordinal)
                        && !p.Enabled
                        && p.Toggleable);

                Assert.Null(host.RecordExtractedText("   "));
                var ocrOutcome = host.RecordExtractedText("Windows OCR smoke text");
                Assert.NotNull(ocrOutcome);
                Assert.True(ocrOutcome!.PasteId > 0);

                var endpoints = CrosspasteFfiMethods.UpdateEndpoints();
                Assert.Contains("metadata.properties", endpoints.MetadataPropertiesUrl, StringComparison.Ordinal);
                var eval = CrosspasteFfiMethods.EvaluateUpdateMetadataProperties(
                    "1.0.0",
                    "app.version=9.9.9\napp.revision=1\n");
                Assert.NotNull(eval);
                Assert.True(eval!.HasUpdate);
                var cliStatus = CrosspasteFfiMethods.InspectCliTool(probeShells: false);
                Assert.Equal("crosspaste-cli", cliStatus.CommandName);

                // Verify live RichTextDocument conversion and Bubble Editor FFI contracts.
                var richHtml = "<p><span style=\"color: #1A73E8;\"><b>免费核心功能</b></span>：🎉👨‍👩‍👧‍👦 <i><u>日本語</u></i></p><p><br></p><p>Use &lt;b&gt;literal&lt;/b&gt;</p>";
                var parsedDoc = CrosspasteFfiMethods.ParseHtmlToRichText(richHtml);
                var normalizedDoc = CrosspasteFfiMethods.NormalizeRichTextDocument(parsedDoc);
                Assert.True(RichTextDocumentComparer.Instance.Equals(parsedDoc, normalizedDoc));
                Assert.Equal(
                    "免费核心功能：🎉👨‍👩‍👧‍👦 日本語\n\nUse <b>literal</b>",
                    CrosspasteFfiMethods.RichTextToPlainText(normalizedDoc));
                var flattened = RichTextDocumentHelpers.FlattenForRichEdit(normalizedDoc);
                var rebuilt = RichTextDocumentHelpers.BuildFromStyledSegments(
                    ReconstructSegmentsWithTrailingEop(flattened),
                    stripTrailingRichEditEop: true);
                Assert.True(RichTextDocumentComparer.Instance.Equals(normalizedDoc, rebuilt));
                Assert.Equal(
                    CrosspasteFfiMethods.RichTextToHtml(normalizedDoc),
                    CrosspasteFfiMethods.RichTextToHtml(rebuilt));
                Assert.Throws<CrossPasteException.PasteNotFound>(() => host.LoadPasteForEdit(999_999));

                var page = host.QueryHistoryPage(new HistoryQuery(
                    Generation: 1,
                    SearchText: string.Empty,
                    KindFilter: Array.Empty<PasteKind>(),
                    LocalOnly: null,
                    TagId: null,
                    Limit: 20,
                    After: null));
                Assert.Equal(1UL, page.QueryGeneration);

                var listener = new RecordingListener();
                var subscription = host.SubscribeHistory(
                    new HistoryQuery(
                        Generation: 1,
                        SearchText: string.Empty,
                        KindFilter: Array.Empty<PasteKind>(),
                        LocalOnly: null,
                        TagId: null,
                        Limit: 20,
                        After: null),
                    listener);

                try
                {
                    var first = await listener.FirstSnapshot.WaitAsync(TimeSpan.FromSeconds(5));
                    Assert.Equal(1UL, first.QueryGeneration);

                    subscription.SetQuery(new HistoryQuery(
                        Generation: 2,
                        SearchText: "crosspaste",
                        KindFilter: Array.Empty<PasteKind>(),
                        LocalOnly: null,
                        TagId: null,
                        Limit: 20,
                        After: null));

                    var second = await listener.SecondGenerationSnapshot.WaitAsync(TimeSpan.FromSeconds(5));
                    Assert.Equal(2UL, second.QueryGeneration);

                    subscription.Cancel();
                    Assert.True(subscription.IsCancelled());
                }
                finally
                {
                    if (subscription is IDisposable disposable)
                    {
                        disposable.Dispose();
                    }
                }

                host.Shutdown();
                Assert.False(host.IsRunning());
            }

            // Verify app.lock was released by starting and shutting down a second host cleanly.
            using (var relaunched = FfiCrossPasteHost.Start())
            {
                Assert.True(relaunched.IsRunning());
                Assert.False(relaunched.IsFirstLaunch());
                relaunched.Shutdown();
            }
        }
        finally
        {
            Environment.SetEnvironmentVariable("CROSSPASTE_DISABLE_NATIVE_MESSAGING_HOST_REGISTRATION", originalDisableNativeMessaging);
            Environment.SetEnvironmentVariable("CROSSPASTE_DISABLE_AUTO_START_SYNC", originalDisableAutoStartSync);
            Environment.SetEnvironmentVariable("USERPROFILE", originalUserProfile);
            try
            {
                Directory.Delete(tempHome, recursive: true);
            }
            catch
            {
                // Best-effort cleanup of isolated temp home.
            }
        }
    }

    private static List<StyledTextSegment> ReconstructSegmentsWithTrailingEop(FlattenedRichTextDocument flattened)
    {
        var segments = new List<StyledTextSegment>();
        var cursor = 0;
        foreach (var span in flattened.Spans)
        {
            if (span.Start > cursor)
            {
                segments.Add(new StyledTextSegment(
                    flattened.TextWithCr.Substring(cursor, span.Start - cursor),
                    RichTextDocumentHelpers.PlainStyle));
            }
            segments.Add(new StyledTextSegment(
                flattened.TextWithCr.Substring(span.Start, span.Length),
                span.Style));
            cursor = span.Start + span.Length;
        }
        if (cursor < flattened.TextWithCr.Length)
        {
            segments.Add(new StyledTextSegment(
                flattened.TextWithCr.Substring(cursor),
                RichTextDocumentHelpers.PlainStyle));
        }
        segments.Add(new StyledTextSegment("\r", RichTextDocumentHelpers.PlainStyle));
        return segments;
    }
}
