using System.IO.Compression;
using System.Net;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Text;
using Chaos.NaCl;
using CrossPaste.Core;
using CrossPaste.FFI;
using NetSparkleUpdater;
using NetSparkleUpdater.AppCastHandlers;
using NetSparkleUpdater.Enums;
using Xunit;

namespace CrossPaste.Core.Tests;

public sealed class NetSparkleUpdateTests
{
    private sealed class ImmediateDispatcher : IUiDispatcher
    {
        public bool HasThreadAccess => true;
        public bool TryEnqueue(Action action)
        {
            action();
            return true;
        }
    }

    private sealed class FakeSparkleDriver : INetSparkleUpdateDriver
    {
        public WindowsUpdateChannel Channel { get; init; } = WindowsUpdateChannel.Sparkle;
        public bool IsSparkleActive => Channel is WindowsUpdateChannel.Sparkle or WindowsUpdateChannel.PortableZip;
        public string? PendingApplyFailure { get; set; }

        public string? ConsumePreviousApplyFailure()
        {
            var detail = PendingApplyFailure;
            PendingApplyFailure = null;
            return detail;
        }

        public SparkleCheckOutcome NextCheckOutcome { get; set; } =
            new(Succeeded: true, HasUpdate: false, Candidate: null);

        public Func<SparkleUpdateCandidate, Action<int>?, SparkleDownloadOutcome>? OnDownload { get; set; }
        public Func<SparkleUpdateCandidate, string, Func<Task<bool>>, Action?, Func<Task>, Task<SparkleInstallResult>>? OnInstall { get; set; }

        public int CheckCalls { get; private set; }
        public int DownloadCalls { get; private set; }
        public int InstallCalls { get; private set; }
        public int CancelCalls { get; private set; }

        public Task<SparkleCheckOutcome> CheckForUpdatesAsync(
            SettingsSnapshot settings,
            string appcastUrl,
            string releasesFallbackUrl,
            CancellationToken cancellationToken)
        {
            CheckCalls++;
            return Task.FromResult(NextCheckOutcome);
        }

        public Task<SparkleDownloadOutcome> DownloadUpdateAsync(
            SettingsSnapshot settings,
            SparkleUpdateCandidate candidate,
            Action<int>? onProgressPercent,
            CancellationToken cancellationToken)
        {
            DownloadCalls++;
            if (OnDownload is not null)
            {
                return Task.FromResult(OnDownload(candidate, onProgressPercent));
            }

            onProgressPercent?.Invoke(50);
            onProgressPercent?.Invoke(100);
            return Task.FromResult(new SparkleDownloadOutcome(
                Succeeded: true,
                Canceled: false,
                SignatureInvalid: false,
                DownloadedFilePath: Path.GetTempFileName(),
                ErrorMessage: null));
        }

        public async Task<SparkleInstallResult> InstallUpdateAsync(
            SparkleUpdateCandidate candidate,
            string downloadedFilePath,
            Func<Task<bool>> tryBeginExitForUpdateAsync,
            Action? onAbortExitForUpdate,
            Func<Task> closeApplicationAsync,
            CancellationToken cancellationToken,
            SettingsSnapshot? currentSettings = null)
        {
            InstallCalls++;
            if (OnInstall is not null)
            {
                return await OnInstall(
                    candidate,
                    downloadedFilePath,
                    tryBeginExitForUpdateAsync,
                    onAbortExitForUpdate,
                    closeApplicationAsync).ConfigureAwait(false);
            }

            if (!await tryBeginExitForUpdateAsync().ConfigureAwait(false))
            {
                return SparkleInstallResult.DeferredByApp;
            }

            await closeApplicationAsync().ConfigureAwait(false);
            return SparkleInstallResult.Launched;
        }

        public void CancelDownload() => CancelCalls++;
        public void Dispose() { }
    }

    private static (string PublicKeyBase64, byte[] ExpandedPrivateKey) GenerateEd25519KeyPair()
    {
        var seed = new byte[32];
        for (var i = 0; i < seed.Length; i++)
        {
            seed[i] = (byte)(i * 7 + 13);
        }

        Ed25519.KeyPairFromSeed(out var publicKey, out var expandedPrivateKey, seed);
        return (Convert.ToBase64String(publicKey), expandedPrivateKey);
    }

    private static UpdateEndpoints TestEndpoints(string appcastUrl = "https://example.test/appcast-windows.xml") => new(
        MetadataPropertiesUrl: "https://example.test/metadata.properties",
        VersionApiUrl: "https://example.test/desktop.json",
        ReleasesUrl: "https://example.test/releases",
        MacosAppcastUrl: "https://example.test/appcast-macos.xml",
        WindowsAppcastUrl: appcastUrl,
        MicrosoftStoreUri: "ms-windows-store://pdp?productId=9P6X7D7DMCCR");

    [Fact]
    public void StrictEd25519Verifier_AcceptsValidSignatureAndRejectsMissingTamperedOrKeyless()
    {
        var (publicKey, expandedPrivateKey) = GenerateEd25519KeyPair();
        var verifier = new StrictEd25519SoftwareDownloadVerifier(publicKey);

        Assert.Equal(SecurityMode.OnlyVerifySoftwareDownloads, verifier.SecurityMode);
        Assert.True(verifier.HasValidKeyInformation());

        var tempFile = Path.GetTempFileName();
        try
        {
            var payload = Encoding.UTF8.GetBytes("CrossPaste signed Windows installer payload v3.2.0");
            File.WriteAllBytes(tempFile, payload);
            var validSignature = Convert.ToBase64String(Ed25519.Sign(payload, expandedPrivateKey));

            Assert.Equal(ValidationResult.Valid, verifier.VerifySignatureOfFile(validSignature, tempFile));

            // Missing signature MUST be Invalid (never Unchecked).
            Assert.Equal(ValidationResult.Invalid, verifier.VerifySignatureOfFile(string.Empty, tempFile));
            Assert.Equal(ValidationResult.Invalid, verifier.VerifySignatureOfFile("   ", tempFile));

            // Tampered binary MUST be Invalid.
            File.WriteAllBytes(tempFile, Encoding.UTF8.GetBytes("CrossPaste TAMPERED payload"));
            Assert.Equal(ValidationResult.Invalid, verifier.VerifySignatureOfFile(validSignature, tempFile));

            // Verifier without valid key MUST reject even non-empty signatures (never Unchecked).
            var keyless = new StrictEd25519SoftwareDownloadVerifier(null);
            Assert.False(keyless.HasValidKeyInformation());
            Assert.Equal(ValidationResult.Invalid, keyless.VerifySignatureOfFile(validSignature, tempFile));
        }
        finally
        {
            if (File.Exists(tempFile))
            {
                File.Delete(tempFile);
            }
        }
    }

    [Fact]
    public void CrossPasteWindowsAppCastFilter_FiltersByOsArchitectureSignatureAndSemVer()
    {
        var items = new List<AppCastItem>
        {
            new()
            {
                Version = "3.4.0.1",
                ShortVersion = "3.4.0",
                OperatingSystem = "macos",
                DownloadLink = "https://oss.crosspaste.com/site/CrossPaste-3.4.0.dmg",
                DownloadSignature = "sig-mac",
            },
            new()
            {
                Version = "3.3.0.1",
                ShortVersion = "3.3.0",
                OperatingSystem = "windows-arm64",
                DownloadLink = "https://oss.crosspaste.com/site/CrossPaste-3.3.0-arm64.exe",
                DownloadSignature = "sig-arm64",
            },
            new()
            {
                Version = "3.2.0.1",
                ShortVersion = "3.2.0",
                OperatingSystem = "windows-x64",
                DownloadLink = "https://oss.crosspaste.com/site/CrossPaste-3.2.0-x64.exe",
                DownloadSignature = "", // unsigned -> must be rejected
            },
            new()
            {
                Version = "3.1.0.5",
                ShortVersion = "3.1.0",
                OperatingSystem = "windows-x64",
                DownloadLink = "https://oss.crosspaste.com/site/CrossPaste-3.1.0-x64.exe",
                DownloadSignature = "sig-x64",
            },
            new()
            {
                Version = "3.0.0.1",
                ShortVersion = "3.0.0",
                OperatingSystem = "windows",
                DownloadLink = "https://oss.crosspaste.com/site/CrossPaste-3.0.0.exe",
                DownloadSignature = "sig-old",
            },
        };

        var x64Filter = new CrossPasteWindowsAppCastFilter(targetArch: Architecture.X64, requireSignature: true);
        var x64Result = x64Filter.GetFilteredAppCastItems(SemVerLike.Parse("3.0.0.1"), items);
        var x64Item = Assert.Single(x64Result);
        Assert.Equal("3.1.0", x64Item.ShortVersion);

        var arm64Filter = new CrossPasteWindowsAppCastFilter(targetArch: Architecture.Arm64, requireSignature: true);
        var arm64Result = arm64Filter.GetFilteredAppCastItems(SemVerLike.Parse("3.0.0.1"), items);
        var arm64Item = Assert.Single(arm64Result);
        Assert.Equal("3.3.0", arm64Item.ShortVersion);
    }

    [Fact]
    public void CrossPasteWindowsAppCastFilter_AcceptsNewerRevisionAndRejectsEqualOrOlderRevisions()
    {
        var items = new List<AppCastItem>
        {
            new()
            {
                Version = "3.0.0.1",
                ShortVersion = "3.0.0",
                OperatingSystem = "windows-x64",
                DownloadLink = "https://oss.crosspaste.com/native-releases/3.0.0.1/CrossPaste-3.0.0-windows-x64-setup.exe",
                DownloadSignature = "sig-r1",
            },
            new()
            {
                Version = "3.0.0.2",
                ShortVersion = "3.0.0",
                OperatingSystem = "windows-x64",
                DownloadLink = "https://oss.crosspaste.com/native-releases/3.0.0.2/CrossPaste-3.0.0-windows-x64-setup.exe",
                DownloadSignature = "sig-r2",
            },
            new()
            {
                Version = "3.0.0.3",
                ShortVersion = "3.0.0",
                OperatingSystem = "windows-x64",
                DownloadLink = "https://oss.crosspaste.com/native-releases/3.0.0.3/CrossPaste-3.0.0-windows-x64-setup.exe",
                DownloadSignature = "sig-r3",
            },
        };

        var filter = new CrossPasteWindowsAppCastFilter(targetArch: Architecture.X64, requireSignature: true);

        var fromRev1 = filter.GetFilteredAppCastItems(SemVerLike.Parse("3.0.0.1"), items).ToList();
        Assert.Equal(["3.0.0.3", "3.0.0.2"], fromRev1.Select(i => i.Version).ToList());

        var fromRev2 = filter.GetFilteredAppCastItems(SemVerLike.Parse("3.0.0.2"), items).ToList();
        var newest = Assert.Single(fromRev2);
        Assert.Equal("3.0.0.3", newest.Version);

        var fromRev3 = filter.GetFilteredAppCastItems(SemVerLike.Parse("3.0.0.3"), items).ToList();
        Assert.Empty(fromRev3);
    }

    [Fact]
    public void NetSparkleUpdateDriver_ResolveInstalledVersion_PrefersMatchingFourPartFileVersion()
    {
        Assert.Equal("3.0.0.2", NetSparkleUpdateDriver.ResolveInstalledVersion("3.0.0", null, "3.0.0.2"));
        Assert.Equal("3.0.0.2", NetSparkleUpdateDriver.ResolveInstalledVersion("v3.0.0", null, "3.0.0.2"));
        Assert.Equal("3.0.0.9", NetSparkleUpdateDriver.ResolveInstalledVersion("3.0.0", "3.0.0.9", "3.0.0.2"));
        Assert.Equal("3.0.0.4", NetSparkleUpdateDriver.ResolveInstalledVersion("3.0.0.4", null, "3.0.0.2"));
        // Mismatched host process version (e.g. testhost.exe 17.x) must fall back to settings.AppVersion.
        Assert.Equal("3.0.0", NetSparkleUpdateDriver.ResolveInstalledVersion("3.0.0", null, "17.10.0.1"));
        Assert.Equal("3.1.0", NetSparkleUpdateDriver.ResolveInstalledVersion("3.1.0", null, "3.0.0.2"));
    }

    [Fact]
    public async Task NetSparkleUpdateDriver_RevisionOnlyAppcastDetectsUpgradeAndAvoidsReinstallLoop()
    {
        var (publicKey, expandedPrivateKey) = GenerateEd25519KeyPair();
        var payload = Encoding.UTF8.GetBytes("CrossPaste-Portable-3.0.0.3-bytes");
        var signature = Convert.ToBase64String(Ed25519.Sign(payload, expandedPrivateKey));

        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var port = ((IPEndPoint)listener.LocalEndpoint).Port;
        var baseUrl = $"http://127.0.0.1:{port}";

        var appcastXml = $"""
            <?xml version="1.0" encoding="utf-8"?>
            <rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle">
              <channel>
                <title>CrossPaste Windows Updates</title>
                <item>
                  <title>Version 3.0.0 (x64)</title>
                  <sparkle:releaseNotesLink>https://github.com/CrossPaste/crosspaste-desktop/releases/tag/3.0.0.3</sparkle:releaseNotesLink>
                  <enclosure
                    url="{baseUrl}/CrossPaste-3.0.0-windows-x64-setup.exe"
                    sparkle:version="3.0.0.3"
                    sparkle:shortVersionString="3.0.0"
                    sparkle:os="windows-x64"
                    sparkle:edSignature="{signature}"
                    length="{payload.Length}"
                    type="application/octet-stream" />
                </item>
              </channel>
            </rss>
            """;

        using var serverCts = new CancellationTokenSource(TimeSpan.FromSeconds(15));
        var serverTask = Task.Run(async () =>
        {
            while (!serverCts.IsCancellationRequested)
            {
                TcpClient client;
                try
                {
                    client = await listener.AcceptTcpClientAsync(serverCts.Token).ConfigureAwait(false);
                }
                catch (OperationCanceledException)
                {
                    break;
                }
                catch (ObjectDisposedException)
                {
                    break;
                }

                using (client)
                {
                    await using var stream = client.GetStream();
                    using var reader = new StreamReader(stream, Encoding.ASCII, leaveOpen: true);
                    var requestLine = await reader.ReadLineAsync().ConfigureAwait(false) ?? string.Empty;
                    while (true)
                    {
                        var header = await reader.ReadLineAsync().ConfigureAwait(false);
                        if (string.IsNullOrEmpty(header))
                        {
                            break;
                        }
                    }

                    var bodyBytes = Encoding.UTF8.GetBytes(appcastXml);
                    var responseHeader =
                        $"HTTP/1.1 200 OK\r\nContent-Type: application/xml; charset=utf-8\r\nContent-Length: {bodyBytes.Length}\r\nConnection: close\r\n\r\n";
                    var headerBytes = Encoding.ASCII.GetBytes(responseHeader);
                    await stream.WriteAsync(headerBytes, serverCts.Token).ConfigureAwait(false);
                    await stream.WriteAsync(bodyBytes, serverCts.Token).ConfigureAwait(false);
                }
            }
        }, serverCts.Token);

        try
        {
            var settings = SettingsStore.DefaultSnapshot(appVersion: "3.0.0");

            // Running 3.0.0.2 must detect 3.0.0.3 even though ShortVersion is still 3.0.0.
            var rev2Driver = new NetSparkleUpdateDriver(
                isPackagedStoreAppOverride: false,
                publicEd25519KeyOverride: publicKey,
                appcastUrlOverride: $"{baseUrl}/appcast-windows.xml",
                targetArchitecture: Architecture.X64,
                allowEnvironmentOverrides: false,
                installedVersionOverride: "3.0.0.2");
            var rev2Outcome = await rev2Driver.CheckForUpdatesAsync(
                settings,
                $"{baseUrl}/appcast-windows.xml",
                "https://github.com/CrossPaste/crosspaste-desktop/releases",
                CancellationToken.None);
            Assert.True(rev2Outcome.Succeeded);
            Assert.True(rev2Outcome.HasUpdate);
            Assert.NotNull(rev2Outcome.Candidate);
            Assert.Equal("3.0.0.3", rev2Outcome.Candidate!.Version);
            Assert.Equal("3.0.0.3", rev2Outcome.Candidate.Tag);

            // Running 3.0.0.3 must report up-to-date and never loop-reinstall.
            var rev3Driver = new NetSparkleUpdateDriver(
                isPackagedStoreAppOverride: false,
                publicEd25519KeyOverride: publicKey,
                appcastUrlOverride: $"{baseUrl}/appcast-windows.xml",
                targetArchitecture: Architecture.X64,
                allowEnvironmentOverrides: false,
                installedVersionOverride: "3.0.0.3");
            var rev3Outcome = await rev3Driver.CheckForUpdatesAsync(
                settings,
                $"{baseUrl}/appcast-windows.xml",
                "https://github.com/CrossPaste/crosspaste-desktop/releases",
                CancellationToken.None);
            Assert.True(rev3Outcome.Succeeded);
            Assert.False(rev3Outcome.HasUpdate);
            Assert.Null(rev3Outcome.Candidate);
        }
        finally
        {
            serverCts.Cancel();
            listener.Stop();
            await serverTask;
        }
    }

    [Fact]
    public async Task NetSparkleUpdateDriver_LiveAppCastCheckDownloadAndTamperDetection()
    {
        var (publicKey, expandedPrivateKey) = GenerateEd25519KeyPair();
        var goodPayload = Encoding.UTF8.GetBytes("CrossPaste-Setup-3.5.0-x64-binary-bytes");
        var goodSignature = Convert.ToBase64String(Ed25519.Sign(goodPayload, expandedPrivateKey));
        var badPayload = Encoding.UTF8.GetBytes("Corrupted-or-tampered-installer-bytes");

        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var port = ((IPEndPoint)listener.LocalEndpoint).Port;
        var baseUrl = $"http://127.0.0.1:{port}";

        var appcastXml = $"""
            <?xml version="1.0" encoding="utf-8"?>
            <rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle">
              <channel>
                <title>CrossPaste Windows Updates</title>
                <item>
                  <title>Version 3.5.0</title>
                  <sparkle:releaseNotesLink>https://github.com/CrossPaste/crosspaste-desktop/releases/tag/3.5.0.12</sparkle:releaseNotesLink>
                  <enclosure
                    url="{baseUrl}/CrossPaste-3.5.0-x64.exe"
                    sparkle:version="3.5.0.12"
                    sparkle:shortVersionString="3.5.0"
                    sparkle:os="windows-x64"
                    sparkle:edSignature="{goodSignature}"
                    length="{goodPayload.Length}"
                    type="application/octet-stream" />
                </item>
              </channel>
            </rss>
            """;

        var serveTampered = false;
        using var serverCts = new CancellationTokenSource(TimeSpan.FromSeconds(15));
        var serverTask = Task.Run(async () =>
        {
            while (!serverCts.IsCancellationRequested)
            {
                TcpClient client;
                try
                {
                    client = await listener.AcceptTcpClientAsync(serverCts.Token).ConfigureAwait(false);
                }
                catch
                {
                    break;
                }

                _ = Task.Run(async () =>
                {
                    using (client)
                    await using (var stream = client.GetStream())
                    {
                        var reqBuf = new byte[2048];
                        var read = await stream.ReadAsync(reqBuf, serverCts.Token).ConfigureAwait(false);
                        var reqText = Encoding.ASCII.GetString(reqBuf, 0, read);
                        var firstLine = reqText.Split("\r\n")[0];
                        var path = firstLine.Split(' ').Length > 1 ? firstLine.Split(' ')[1] : "/";

                        byte[] body;
                        string contentType;
                        if (path.EndsWith("appcast-windows.xml", StringComparison.Ordinal))
                        {
                            body = Encoding.UTF8.GetBytes(appcastXml);
                            contentType = "application/xml; charset=utf-8";
                        }
                        else
                        {
                            body = serveTampered ? badPayload : goodPayload;
                            contentType = "application/octet-stream";
                        }

                        var header = $"HTTP/1.1 200 OK\r\nContent-Type: {contentType}\r\nContent-Length: {body.Length}\r\nConnection: close\r\n\r\n";
                        var headerBytes = Encoding.ASCII.GetBytes(header);
                        await stream.WriteAsync(headerBytes, serverCts.Token).ConfigureAwait(false);
                        await stream.WriteAsync(body, serverCts.Token).ConfigureAwait(false);
                    }
                }, serverCts.Token);
            }
        });

        var tempDir = Path.Combine(Path.GetTempPath(), "crosspaste-netsparkle-test-" + Guid.NewGuid().ToString("N"));
        try
        {
            using var driver = new NetSparkleUpdateDriver(
                isPackagedStoreAppOverride: false,
                publicEd25519KeyOverride: publicKey,
                appcastUrlOverride: $"{baseUrl}/appcast-windows.xml",
                targetArchitecture: Architecture.X64,
                downloadDirectory: tempDir,
                checkTimeout: TimeSpan.FromSeconds(5),
                allowEnvironmentOverrides: false);

            Assert.Equal(WindowsUpdateChannel.Sparkle, driver.Channel);
            Assert.True(driver.IsSparkleActive);

            var settings = SettingsStore.DefaultSnapshot(appVersion: "3.0.0");
            var check = await driver.CheckForUpdatesAsync(
                settings,
                $"{baseUrl}/appcast-windows.xml",
                "https://example.test/releases",
                CancellationToken.None);

            Assert.True(check.Succeeded);
            Assert.True(check.HasUpdate);
            Assert.NotNull(check.Candidate);
            Assert.Equal("3.5.0", check.Candidate!.Version);
            Assert.Equal("3.5.0.12", check.Candidate.Tag);

            // 1. Valid signed download succeeds and verifies Ed25519 signature.
            var progressValues = new List<int>();
            var dl = await driver.DownloadUpdateAsync(
                settings,
                check.Candidate,
                pct => progressValues.Add(pct),
                CancellationToken.None);

            Assert.True(dl.Succeeded);
            Assert.False(dl.SignatureInvalid);
            Assert.NotNull(dl.DownloadedFilePath);
            Assert.True(File.Exists(dl.DownloadedFilePath));
            Assert.Contains(100, progressValues);

            // 2. Tampered download fails Ed25519 signature verification.
            File.Delete(dl.DownloadedFilePath!);
            serveTampered = true;
            var tampered = await driver.DownloadUpdateAsync(
                settings,
                check.Candidate,
                null,
                CancellationToken.None);

            Assert.False(tampered.Succeeded);
            Assert.True(tampered.SignatureInvalid);
            Assert.False(
                File.Exists(dl.DownloadedFilePath!),
                "Tampered download failing Ed25519 verification must be deleted from disk.");
        }
        finally
        {
            serverCts.Cancel();
            listener.Stop();
            try
            {
                await serverTask;
            }
            catch
            {
                // Ignore server shutdown cancellation.
            }

            if (Directory.Exists(tempDir))
            {
                Directory.Delete(tempDir, recursive: true);
            }
        }
    }

    [Fact]
    public async Task UpdateCheckStore_SparkleAutoDownloadTransitionsToReadyAndTriggersInstall()
    {
        var dispatcher = new ImmediateDispatcher();
        var downloadedPath = Path.GetTempFileName();
        var exitCalled = false;
        var showWindowCalls = 0;

        try
        {
            var candidate = new SparkleUpdateCandidate(
                Version: "3.6.0",
                Tag: "3.6.0.1",
                DownloadUrl: "https://oss.crosspaste.com/site/CrossPaste-3.6.0-x64.exe",
                ReleaseUrl: "https://example.test/releases/tag/3.6.0.1",
                Signature: "valid-sig");

            var fakeDriver = new FakeSparkleDriver
            {
                Channel = WindowsUpdateChannel.Sparkle,
                NextCheckOutcome = new SparkleCheckOutcome(true, true, candidate),
                OnDownload = (_, onProgress) =>
                {
                    onProgress?.Invoke(40);
                    onProgress?.Invoke(100);
                    return new SparkleDownloadOutcome(true, false, false, downloadedPath, null);
                },
            };

            using var store = new UpdateCheckStore(
                dispatcher,
                _ => { },
                getEndpoints: () => TestEndpoints(),
                sparkleDriver: fakeDriver);
            store.OnRequestShowMainWindowForUpdate = () => showWindowCalls++;
            store.OnRequestExitApplicationForUpdate = () =>
            {
                exitCalled = true;
                return Task.CompletedTask;
            };

            using var localeStore = new LocaleStore(dispatcher);
            using var notificationStore = new NotificationStore(dispatcher);
            var settings = SettingsStore.DefaultSnapshot(appVersion: "3.0.0") with
            {
                AutoDownloadUpdate = true,
            };

            // Background check with AutoDownloadUpdate=true downloads silently and surfaces ReadyToInstall modal.
            await store.CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated: false);

            Assert.Equal(1, fakeDriver.CheckCalls);
            Assert.Equal(1, fakeDriver.DownloadCalls);
            Assert.Equal(UpdateInstallPhase.ReadyToInstall, store.InstallPhase);
            Assert.True(store.HasReadyInstaller);
            Assert.True(store.ShowUpdateDialog);
            Assert.Equal(1, showWindowCalls);

            // Clicking primary button ("Restart and update") installs and requests clean app exit.
            await store.TriggerPrimaryUpdateActionAsync(settings, localeStore, notificationStore);
            Assert.Equal(1, fakeDriver.InstallCalls);
            Assert.True(exitCalled);
        }
        finally
        {
            if (File.Exists(downloadedPath))
            {
                File.Delete(downloadedPath);
            }
        }
    }

    [Fact]
    public async Task UpdateCheckStore_StoreChannelDisablesAutoDownloadAndDeepLinksToStore()
    {
        var dispatcher = new ImmediateDispatcher();
        var openedUrls = new List<string>();
        var fakeDriver = new FakeSparkleDriver
        {
            Channel = WindowsUpdateChannel.Store,
        };

        using var store = new UpdateCheckStore(
            dispatcher,
            url => openedUrls.Add(url),
            getEndpoints: () => TestEndpoints(),
            fetchTextAsync: (_, _, _) => Task.FromResult<string?>("app.version=3.7.0\napp.revision=1"),
            evalMetadataProperties: (current, _) =>
                new UpdateCheckEvaluation(true, current, "3.7.0", "3.7.0.1", "https://example.test/releases/tag/3.7.0.1"),
            sparkleDriver: fakeDriver);

        Assert.Equal(WindowsUpdateChannel.Store, store.Channel);
        Assert.False(store.SupportsAutoDownloadSetting);

        using var localeStore = new LocaleStore(dispatcher);
        using var notificationStore = new NotificationStore(dispatcher);
        var settings = SettingsStore.DefaultSnapshot(appVersion: "3.0.0");

        await store.CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated: true);
        Assert.Equal(0, fakeDriver.CheckCalls);
        Assert.Equal(0, fakeDriver.DownloadCalls);
        Assert.True(store.ShowUpdateDialog);

        await store.TriggerPrimaryUpdateActionAsync(settings, localeStore, notificationStore);
        Assert.Single(openedUrls);
        Assert.Equal("ms-windows-store://pdp?productId=9P6X7D7DMCCR", openedUrls[0]);
        Assert.False(store.ShowUpdateDialog);
    }

    [Fact]
    public async Task UpdateCheckStore_SignatureMismatchSetsChecksumFailureKey()
    {
        var dispatcher = new ImmediateDispatcher();
        var candidate = new SparkleUpdateCandidate(
            Version: "3.8.0",
            Tag: "3.8.0.1",
            DownloadUrl: "https://oss.crosspaste.com/site/CrossPaste-3.8.0-x64.exe",
            ReleaseUrl: "https://example.test/releases/tag/3.8.0.1",
            Signature: "bad-sig");

        var fakeDriver = new FakeSparkleDriver
        {
            Channel = WindowsUpdateChannel.Sparkle,
            NextCheckOutcome = new SparkleCheckOutcome(true, true, candidate),
            OnDownload = (_, _) => new SparkleDownloadOutcome(false, false, SignatureInvalid: true, null, "bad sig"),
        };

        using var store = new UpdateCheckStore(
            dispatcher,
            _ => { },
            getEndpoints: () => TestEndpoints(),
            sparkleDriver: fakeDriver);

        using var localeStore = new LocaleStore(dispatcher);
        using var notificationStore = new NotificationStore(dispatcher);
        var settings = SettingsStore.DefaultSnapshot(appVersion: "3.0.0") with
        {
            AutoDownloadUpdate = false,
        };

        await store.CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated: true);
        Assert.Equal(UpdateInstallPhase.Available, store.InstallPhase);
        Assert.Equal(0, fakeDriver.DownloadCalls);

        await store.TriggerPrimaryUpdateActionAsync(settings, localeStore, notificationStore);
        Assert.Equal(1, fakeDriver.DownloadCalls);
        Assert.Equal(UpdateInstallPhase.Failed, store.InstallPhase);
        Assert.Equal("update_checksum_mismatch", store.FailureReasonKey);
        Assert.True(store.ShowUpdateDialog);
    }

    [Fact]
    public void WindowsInstallerLaunchSafety_AllowlistsExtensionsGeneratesSafeFilenameAndAvoidsInterpolation()
    {
        Assert.Equal(".exe", WindowsInstallerLaunchSafety.TryResolveSupportedInstallerExtension("https://oss.crosspaste.com/site/CrossPaste-3.5.0-x64.exe"));
        Assert.Equal(".msi", WindowsInstallerLaunchSafety.TryResolveSupportedInstallerExtension("https://oss.crosspaste.com/site/CrossPaste-3.5.0-x64.MSI"));

        // Reject trailing-slash URLs and non-installer / script extensions.
        Assert.Null(WindowsInstallerLaunchSafety.TryResolveSupportedInstallerExtension("https://oss.crosspaste.com/site/download/"));
        Assert.Null(WindowsInstallerLaunchSafety.TryResolveSupportedInstallerExtension("https://oss.crosspaste.com/site/update.cmd"));
        Assert.Null(WindowsInstallerLaunchSafety.TryResolveSupportedInstallerExtension("https://oss.crosspaste.com/site/update.bat"));
        Assert.Null(WindowsInstallerLaunchSafety.TryResolveSupportedInstallerExtension("https://oss.crosspaste.com/site/update.ps1"));
        Assert.Null(WindowsInstallerLaunchSafety.TryResolveSupportedInstallerExtension("https://oss.crosspaste.com/site/update.zip"));
        Assert.Null(WindowsInstallerLaunchSafety.TryResolveSupportedInstallerExtension("file:///C:/temp/setup.exe"));

        // Untrusted metacharacters in the URL filename never leak into the local file name.
        var maliciousUrl = "https://oss.crosspaste.com/site/CrossPaste%26calc%7Cevil.exe";
        var safeName = WindowsInstallerLaunchSafety.BuildSafeInstallerFileName("3.5.0&calc", maliciousUrl, "sig123");
        Assert.NotNull(safeName);
        Assert.Matches(@"^CrossPaste-update-[A-Za-z0-9._-]+\.exe$", safeName!);
        Assert.DoesNotContain("&", safeName);
        Assert.DoesNotContain("|", safeName);
        Assert.DoesNotContain("calc", safeName);

        var allowedDir = Path.Combine(Path.GetTempPath(), "CrossPaste Safety Test With Spaces");
        var validPath = Path.Combine(allowedDir, safeName);
        var fakeRelaunch = Path.Combine(allowedDir, "CrossPaste.exe");
        var psi = WindowsInstallerLaunchSafety.BuildInstallerLaunchStartInfo(
            validPath,
            allowedDir,
            parentProcessId: 4242,
            relaunchExecutablePath: fakeRelaunch,
            waitTimeoutSeconds: 45);
        Assert.NotNull(psi);
        Assert.False(psi!.UseShellExecute);
        Assert.Equal("powershell.exe", psi.FileName);
        Assert.Equal("4242", psi.Environment["CROSSPASTE_UPDATE_PARENT_PID"]);
        Assert.Equal("45", psi.Environment["CROSSPASTE_UPDATE_WAIT_TIMEOUT_SECONDS"]);
        Assert.Equal(Path.GetFullPath(validPath), psi.Environment["CROSSPASTE_UPDATE_INSTALLER_PATH"]);
        Assert.Equal("exe", psi.Environment["CROSSPASTE_UPDATE_INSTALLER_KIND"]);
        Assert.Equal(fakeRelaunch, psi.Environment["CROSSPASTE_UPDATE_RELAUNCH_PATH"]);
        // Command argument must be the static script constant, never containing the file path.
        Assert.Contains(WindowsInstallerLaunchSafety.StaticInstallerLauncherScript, psi.ArgumentList);
        Assert.DoesNotContain(psi.ArgumentList, arg => arg.Contains(safeName, StringComparison.Ordinal));
        // MSI launch must explicitly quote $path so spaces in %TEMP% do not break msiexec /i.
        Assert.Contains("$quotedPath", WindowsInstallerLaunchSafety.StaticInstallerLauncherScript, StringComparison.Ordinal);
        Assert.Contains("CROSSPASTE_UPDATE_RELAUNCH_PATH", WindowsInstallerLaunchSafety.StaticInstallerLauncherScript, StringComparison.Ordinal);

        // Reject traversal, unsafe filenames, and paths outside allowedDir.
        Assert.Null(WindowsInstallerLaunchSafety.BuildInstallerLaunchStartInfo(
            Path.Combine(allowedDir, "..", "other.exe"), allowedDir, 4242));
        Assert.Null(WindowsInstallerLaunchSafety.BuildInstallerLaunchStartInfo(
            Path.Combine(allowedDir, "sub", safeName), allowedDir, 4242));
        Assert.Null(WindowsInstallerLaunchSafety.BuildInstallerLaunchStartInfo(
            Path.Combine(allowedDir, "bad&name.exe"), allowedDir, 4242));
    }

    [Fact]
    public async Task NetSparkleUpdateDriver_RejectsUnsupportedUrlWithoutHanging()
    {
        var (publicKey, _) = GenerateEd25519KeyPair();
        using var driver = new NetSparkleUpdateDriver(
            isPackagedStoreAppOverride: false,
            publicEd25519KeyOverride: publicKey,
            targetArchitecture: Architecture.X64,
            allowEnvironmentOverrides: false);

        var trailingSlashCandidate = new SparkleUpdateCandidate(
            Version: "3.9.0",
            Tag: "3.9.0.1",
            DownloadUrl: "https://example.test/download/",
            ReleaseUrl: "https://example.test/releases",
            Signature: "sig");

        var settings = SettingsStore.DefaultSnapshot(appVersion: "3.0.0");
        var outcome = await driver.DownloadUpdateAsync(
            settings,
            trailingSlashCandidate,
            null,
            CancellationToken.None).WaitAsync(TimeSpan.FromSeconds(3));

        Assert.False(outcome.Succeeded);
        Assert.False(outcome.Canceled);
    }

    [Fact]
    public async Task UpdateCheckStore_PeriodicCheckDispatchesOnUiThreadAndRespectsReadyGate()
    {
        var dispatcher = new ManualUiDispatcher();
        var fakeDriver = new FakeSparkleDriver
        {
            Channel = WindowsUpdateChannel.Sparkle,
            NextCheckOutcome = new SparkleCheckOutcome(true, false, null),
        };

        using var store = new UpdateCheckStore(
            dispatcher,
            _ => { },
            getEndpoints: () => TestEndpoints(),
            sparkleDriver: fakeDriver);

        var stateChangedDuringBackground = false;
        var draining = false;
        store.StateChanged += () =>
        {
            if (!draining)
            {
                stateChangedDuringBackground = true;
            }
        };

        using var localeStore = new LocaleStore(dispatcher);
        using var notificationStore = new NotificationStore(dispatcher);
        var settings = SettingsStore.DefaultSnapshot(appVersion: "3.0.0");

        var ready = false;
        store.StartPeriodicChecks(
            settingsProvider: () => settings,
            localeStore: localeStore,
            notificationStore: notificationStore,
            interval: TimeSpan.FromSeconds(30),
            isReadyProvider: () => ready);

        // Wait for the background timer to enqueue its initial tick onto ManualUiDispatcher.
        var deadline = DateTime.UtcNow.AddSeconds(3);
        while (dispatcher.PendingCount == 0 && DateTime.UtcNow < deadline)
        {
            await Task.Delay(20);
        }

        Assert.True(dispatcher.PendingCount > 0);
        Assert.False(stateChangedDuringBackground);
        Assert.Equal(0, fakeDriver.CheckCalls);

        // Drain while not ready -> check must be skipped.
        draining = true;
        dispatcher.DrainAll();
        draining = false;
        Assert.Equal(0, fakeDriver.CheckCalls);

        // Now mark ready and restart periodic checks -> tick executes on UI dispatcher.
        ready = true;
        store.StartPeriodicChecks(
            settingsProvider: () => settings,
            localeStore: localeStore,
            notificationStore: notificationStore,
            interval: TimeSpan.FromSeconds(30),
            isReadyProvider: () => ready);

        deadline = DateTime.UtcNow.AddSeconds(3);
        while (dispatcher.PendingCount == 0 && DateTime.UtcNow < deadline)
        {
            await Task.Delay(20);
        }

        Assert.False(stateChangedDuringBackground);
        draining = true;
        dispatcher.DrainAll();
        draining = false;

        deadline = DateTime.UtcNow.AddSeconds(3);
        while (fakeDriver.CheckCalls == 0 && DateTime.UtcNow < deadline)
        {
            await Task.Delay(20);
        }
        Assert.Equal(1, fakeDriver.CheckCalls);
        store.StopPeriodicChecks();
    }

    [Fact]
    public async Task UpdateCheckStore_InstallDefersWhenAppCannotExitAndRestoresReadyState()
    {
        var dispatcher = new ImmediateDispatcher();
        var downloadedPath = Path.GetTempFileName();
        var exitCalled = false;

        try
        {
            var candidate = new SparkleUpdateCandidate(
                Version: "3.6.0",
                Tag: "3.6.0.1",
                DownloadUrl: "https://oss.crosspaste.com/site/CrossPaste-3.6.0-x64.exe",
                ReleaseUrl: "https://example.test/releases/tag/3.6.0.1",
                Signature: "valid-sig");

            var fakeDriver = new FakeSparkleDriver
            {
                Channel = WindowsUpdateChannel.Sparkle,
                NextCheckOutcome = new SparkleCheckOutcome(true, true, candidate),
                OnDownload = (_, _) => new SparkleDownloadOutcome(true, false, false, downloadedPath, null),
            };

            using var store = new UpdateCheckStore(
                dispatcher,
                _ => { },
                getEndpoints: () => TestEndpoints(),
                sparkleDriver: fakeDriver);

            var allowExit = false;
            store.TryBeginExitForUpdateAsync = () => Task.FromResult(allowExit);
            store.OnRequestExitApplicationForUpdate = () =>
            {
                exitCalled = true;
                return Task.CompletedTask;
            };

            using var localeStore = new LocaleStore(dispatcher);
            using var notificationStore = new NotificationStore(dispatcher);
            var settings = SettingsStore.DefaultSnapshot(appVersion: "3.0.0") with
            {
                AutoDownloadUpdate = true,
            };

            await store.CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated: false);
            Assert.Equal(UpdateInstallPhase.ReadyToInstall, store.InstallPhase);

            // Atomic post-verify exit gate blocks install during storage migration and restores ReadyToInstall.
            await store.TriggerPrimaryUpdateActionAsync(settings, localeStore, notificationStore);
            Assert.Equal(1, fakeDriver.InstallCalls);
            Assert.False(exitCalled);
            Assert.Equal(UpdateInstallPhase.ReadyToInstall, store.InstallPhase);

            // Once migration completes, retrying succeeds and exits cleanly.
            allowExit = true;
            await store.TriggerPrimaryUpdateActionAsync(settings, localeStore, notificationStore);
            Assert.Equal(2, fakeDriver.InstallCalls);
            Assert.True(exitCalled);
        }
        finally
        {
            if (File.Exists(downloadedPath))
            {
                File.Delete(downloadedPath);
            }
        }
    }

    [Fact]
    public async Task StaticInstallerLauncherScript_AbortsOnParentTimeoutWithoutRunningInstaller()
    {
        if (!OperatingSystem.IsWindows())
        {
            return;
        }

        var dir = Path.Combine(Path.GetTempPath(), "CrossPaste Timeout Test " + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(dir);
        var dummyInstaller = Path.Combine(dir, "CrossPaste-update-0123456789abcdef.exe");
        File.WriteAllText(dummyInstaller, "not-executed");
        try
        {
            // Wait on our own running process PID with 1s timeout -> must exit with code 1 without launching dummyInstaller.
            var psi = WindowsInstallerLaunchSafety.BuildInstallerLaunchStartInfo(
                dummyInstaller,
                dir,
                parentProcessId: Environment.ProcessId,
                relaunchExecutablePath: null,
                waitTimeoutSeconds: 1);
            Assert.NotNull(psi);

            using var proc = System.Diagnostics.Process.Start(psi!);
            Assert.NotNull(proc);
            await proc!.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(10));
            Assert.Equal(1, proc.ExitCode);
        }
        finally
        {
            if (Directory.Exists(dir))
            {
                Directory.Delete(dir, recursive: true);
            }
        }
    }

    private static byte[] BuildPortableZipBytes(Dictionary<string, byte[]>? entries = null, bool addSymlink = false)
    {
        entries ??= new Dictionary<string, byte[]>
        {
            ["bin/CrossPaste.exe"] = Encoding.UTF8.GetBytes("MZ-new-gui"),
            ["bin/crosspaste_ffi.dll"] = Encoding.UTF8.GetBytes("MZ-new-ffi"),
            ["bin/NetSparkle_Ed25519.pub"] = Encoding.UTF8.GetBytes("pub-key"),
            ["app/bin/crosspaste-cli.exe"] = Encoding.UTF8.GetBytes("MZ-new-cli"),
            ["LICENSE"] = Encoding.UTF8.GetBytes("AGPL-3.0"),
        };

        using var ms = new MemoryStream();
        using (var zip = new ZipArchive(ms, ZipArchiveMode.Create, leaveOpen: true))
        {
            foreach (var (name, content) in entries)
            {
                var entry = zip.CreateEntry(name);
                using var stream = entry.Open();
                stream.Write(content, 0, content.Length);
            }

            if (addSymlink)
            {
                var sym = zip.CreateEntry("bin/evil-link");
                sym.ExternalAttributes = (0xA1FF << 16);
                using var stream = sym.Open();
                var target = Encoding.UTF8.GetBytes("../outside");
                stream.Write(target, 0, target.Length);
            }
        }

        return ms.ToArray();
    }

    private static string CreatePortableInstallTree(string rootDir, string? publicKeyBase64 = null)
    {
        var binDir = Path.Combine(rootDir, "bin");
        var appBinDir = Path.Combine(rootDir, "app", "bin");
        Directory.CreateDirectory(binDir);
        Directory.CreateDirectory(appBinDir);
        File.WriteAllText(Path.Combine(binDir, "CrossPaste.exe"), "old-gui");
        File.WriteAllText(Path.Combine(binDir, "crosspaste_ffi.dll"), "old-ffi");
        File.WriteAllText(Path.Combine(binDir, "stale-old-v300.dll"), "should-be-purged");
        File.WriteAllText(Path.Combine(appBinDir, "crosspaste-cli.exe"), "old-cli");
        File.WriteAllText(Path.Combine(rootDir, "LICENSE"), "old-license");
        if (!string.IsNullOrWhiteSpace(publicKeyBase64))
        {
            File.WriteAllText(Path.Combine(binDir, "NetSparkle_Ed25519.pub"), publicKeyBase64 + "\n");
        }
        return binDir;
    }

    [Fact]
    public void PortableZipChannelDetection_RespectsLayoutWritabilityAndKeyWithoutInstallerFallback()
    {
        var (publicKey, _) = GenerateEd25519KeyPair();
        var root = Path.Combine(Path.GetTempPath(), "CrossPaste Portable Detect " + Guid.NewGuid().ToString("N"));
        try
        {
            var binDir = CreatePortableInstallTree(root, publicKey);
            Assert.Equal(
                Path.GetFullPath(root).TrimEnd(Path.DirectorySeparatorChar, Path.AltDirectorySeparatorChar),
                WindowsPortableZipUpdater.TryDetectPortableInstallRoot(binDir));

            // Writable portable dir + embedded NetSparkle_Ed25519.pub -> PortableZip channel.
            using var portableDriver = new NetSparkleUpdateDriver(
                isPackagedStoreAppOverride: false,
                baseDirectoryOverride: binDir,
                isPortableDirWritableOverride: true,
                allowEnvironmentOverrides: false);
            Assert.Equal(WindowsUpdateChannel.PortableZip, portableDriver.Channel);
            Assert.True(portableDriver.IsSparkleActive);
            Assert.Equal(WindowsUpdatePackageKind.PortableZip, portableDriver.PackageKind);

            // Read-only portable dir with valid key -> ManualFallback (NEVER Sparkle installer!).
            using var readOnlyDriver = new NetSparkleUpdateDriver(
                isPackagedStoreAppOverride: false,
                baseDirectoryOverride: binDir,
                isPortableDirWritableOverride: false,
                allowEnvironmentOverrides: false);
            Assert.Equal(WindowsUpdateChannel.ManualFallback, readOnlyDriver.Channel);
            Assert.False(readOnlyDriver.IsSparkleActive);

            // Keyless portable dir -> ManualFallback.
            File.Delete(Path.Combine(binDir, "NetSparkle_Ed25519.pub"));
            using var keylessDriver = new NetSparkleUpdateDriver(
                isPackagedStoreAppOverride: false,
                baseDirectoryOverride: binDir,
                isPortableDirWritableOverride: true,
                allowEnvironmentOverrides: false);
            Assert.Equal(WindowsUpdateChannel.ManualFallback, keylessDriver.Channel);

            // Inno Setup installed layout (unins000.exe present) is NOT treated as portable ZIP.
            File.WriteAllText(Path.Combine(root, "unins000.exe"), "uninstaller");
            Assert.Null(WindowsPortableZipUpdater.TryDetectPortableInstallRoot(binDir));
            Assert.False(WindowsPortableZipUpdater.TryDetectPortableLayout(binDir).IsPortableLayout);
        }
        finally
        {
            if (Directory.Exists(root))
            {
                Directory.Delete(root, recursive: true);
            }
        }
    }

    [Fact]
    public void PortableZipAtDriveRoot_RoutesToManualFallbackInsteadOfDesktopInstaller()
    {
        if (!OperatingSystem.IsWindows())
        {
            return;
        }

        var (publicKey, _) = GenerateEd25519KeyPair();
        var backingDir = Path.Combine(Path.GetTempPath(), "CrossPaste DriveRoot " + Guid.NewGuid().ToString("N"));
        string? mappedDrive = null;
        try
        {
            CreatePortableInstallTree(backingDir, publicKey);

            // Pick an unused drive letter and mount backingDir as its root via subst.exe.
            var usedDrives = new HashSet<string>(
                DriveInfo.GetDrives().Select(d => d.Name[..2]),
                StringComparer.OrdinalIgnoreCase);
            for (var letter = 'Z'; letter >= 'M'; letter--)
            {
                var candidate = $"{letter}:";
                if (usedDrives.Contains(candidate))
                {
                    continue;
                }

                using var subst = System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo
                {
                    FileName = "subst.exe",
                    Arguments = $"{candidate} \"{backingDir}\"",
                    UseShellExecute = false,
                    CreateNoWindow = true,
                });
                subst?.WaitForExit(5000);
                if (subst is not null && subst.ExitCode == 0)
                {
                    mappedDrive = candidate;
                    break;
                }
            }

            Assert.NotNull(mappedDrive);
            var driveRootBin = $"{mappedDrive}\\bin";

            var layout = WindowsPortableZipUpdater.TryDetectPortableLayout(driveRootBin);
            Assert.True(layout.IsPortableLayout);
            Assert.True(layout.IsFilesystemRoot);
            Assert.Null(layout.InstallRoot);

            using var driver = new NetSparkleUpdateDriver(
                isPackagedStoreAppOverride: false,
                baseDirectoryOverride: driveRootBin,
                allowEnvironmentOverrides: false);
            Assert.Equal(WindowsUpdateChannel.ManualFallback, driver.Channel);
            Assert.False(driver.IsSparkleActive);
            Assert.Null(driver.PortableInstallRoot);
        }
        finally
        {
            if (mappedDrive is not null)
            {
                try
                {
                    using var unsubst = System.Diagnostics.Process.Start(new System.Diagnostics.ProcessStartInfo
                    {
                        FileName = "subst.exe",
                        Arguments = $"{mappedDrive} /D",
                        UseShellExecute = false,
                        CreateNoWindow = true,
                    });
                    unsubst?.WaitForExit(5000);
                }
                catch
                {
                    // Best-effort drive cleanup.
                }
            }

            if (Directory.Exists(backingDir))
            {
                Directory.Delete(backingDir, recursive: true);
            }
        }
    }

    [Fact]
    public async Task PortableZipUpdater_AllowsSiblingDataDirButBlocksStorageInsideManagedSubtrees()
    {
        var (publicKey, _) = GenerateEd25519KeyPair();
        var root = Path.Combine(Path.GetTempPath(), "CrossPaste Storage Guard " + Guid.NewGuid().ToString("N"));
        try
        {
            var binDir = CreatePortableInstallTree(root, publicKey);
            Assert.False(WindowsPortableZipUpdater.IsPathInsideManagedSubtrees(Path.Combine(root, "data"), root));
            Assert.True(WindowsPortableZipUpdater.IsPathInsideManagedSubtrees(Path.Combine(root, "bin", "data"), root));
            Assert.True(WindowsPortableZipUpdater.IsPathInsideManagedSubtrees(Path.Combine(root, "app", "bin", "data"), root));

            using var driver = new NetSparkleUpdateDriver(
                isPackagedStoreAppOverride: false,
                baseDirectoryOverride: binDir,
                isPortableDirWritableOverride: true,
                allowEnvironmentOverrides: false);
            Assert.Equal(WindowsUpdateChannel.PortableZip, driver.Channel);

            var dangerousSettings = SettingsStore.DefaultSnapshot() with
            {
                AppVersion = "3.0.0",
                EffectiveStoragePath = Path.Combine(root, "bin", "storage"),
            };
            var check = await driver.CheckForUpdatesAsync(
                dangerousSettings,
                "https://example.test/appcast-windows.xml",
                "https://example.test/releases",
                CancellationToken.None);
            Assert.False(check.Succeeded);
            Assert.False(check.HasUpdate);
        }
        finally
        {
            if (Directory.Exists(root))
            {
                Directory.Delete(root, recursive: true);
            }
        }
    }

    [Fact]
    public void ResolvePortableAppcastUrl_DerivesSiblingPortableFeedPreservingChannelPrefix()
    {
        Assert.Equal(
            "https://oss.crosspaste.com/site/appcast-windows-portable.xml",
            WindowsPortableZipUpdater.ResolvePortableAppcastUrl("https://oss.crosspaste.com/site/appcast-windows.xml"));
        Assert.Equal(
            "https://oss.crosspaste.com/site-native/appcast-windows-portable.xml",
            WindowsPortableZipUpdater.ResolvePortableAppcastUrl("https://oss.crosspaste.com/site-native/appcast-windows.xml"));
        Assert.Equal(
            WindowsPortableZipUpdater.DefaultPortableAppcastUrl,
            WindowsPortableZipUpdater.ResolvePortableAppcastUrl(null));
    }

    [Fact]
    public void CrossPasteWindowsAppCastFilter_PortableModeAcceptsSignedZipsAndRejectsInstallers()
    {
        var items = new List<AppCastItem>
        {
            new()
            {
                Version = "3.4.0.1",
                ShortVersion = "3.4.0",
                OperatingSystem = "windows-x64",
                DownloadLink = "https://oss.crosspaste.com/3.4.0.1/CrossPaste-3.4.0-windows-x64-setup.exe",
                DownloadSignature = "sig-exe",
            },
            new()
            {
                Version = "3.3.0.1",
                ShortVersion = "3.3.0",
                OperatingSystem = "windows-arm64",
                DownloadLink = "https://oss.crosspaste.com/3.3.0.1/crosspaste-3.3.0-1-windows-arm64.zip",
                DownloadSignature = "sig-arm64",
            },
            new()
            {
                Version = "3.2.0.1",
                ShortVersion = "3.2.0",
                OperatingSystem = "windows-x64",
                DownloadLink = "https://oss.crosspaste.com/3.2.0.1/crosspaste-3.2.0-1-windows-amd64.zip",
                DownloadSignature = "", // unsigned -> rejected
            },
            new()
            {
                Version = "3.1.0.2",
                ShortVersion = "3.1.0",
                OperatingSystem = "windows-x64",
                DownloadLink = "https://oss.crosspaste.com/3.1.0.2/crosspaste-3.1.0-2-windows-amd64.zip",
                DownloadSignature = "sig-amd64",
            },
        };

        var x64PortableFilter = new CrossPasteWindowsAppCastFilter(
            targetArch: Architecture.X64,
            requireSignature: true,
            packageKind: WindowsUpdatePackageKind.PortableZip);
        var x64Matches = x64PortableFilter.GetFilteredAppCastItems(SemVerLike.Parse("3.0.0"), items).ToList();
        Assert.Single(x64Matches);
        Assert.Equal("3.1.0", x64Matches[0].ShortVersion);
        Assert.EndsWith("-windows-amd64.zip", x64Matches[0].DownloadLink);

        var arm64PortableFilter = new CrossPasteWindowsAppCastFilter(
            targetArch: Architecture.Arm64,
            requireSignature: true,
            packageKind: WindowsUpdatePackageKind.PortableZip);
        var arm64Matches = arm64PortableFilter.GetFilteredAppCastItems(SemVerLike.Parse("3.0.0"), items).ToList();
        Assert.Single(arm64Matches);
        Assert.Equal("3.3.0", arm64Matches[0].ShortVersion);
    }

    [Fact]
    public void ExtractAndValidatePortableZip_AcceptsValidArchiveAndRejectsUnsafeOrMalformedArchives()
    {
        var tempRoot = Path.Combine(Path.GetTempPath(), "CrossPaste Zip Extract " + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(tempRoot);
        try
        {
            var validZip = Path.Combine(tempRoot, "valid.zip");
            File.WriteAllBytes(validZip, BuildPortableZipBytes());
            var validStaging = Path.Combine(tempRoot, "stage-valid");
            Assert.True(WindowsPortableZipUpdater.ExtractAndValidatePortableZip(validZip, validStaging, out var err), err);
            Assert.True(File.Exists(Path.Combine(validStaging, "bin", "CrossPaste.exe")));
            Assert.True(File.Exists(Path.Combine(validStaging, "app", "bin", "crosspaste-cli.exe")));

            var invalidCases = new Dictionary<string, byte[]>
            {
                ["zip-slip"] = BuildPortableZipBytes(new Dictionary<string, byte[]>
                {
                    ["bin/CrossPaste.exe"] = Encoding.UTF8.GetBytes("gui"),
                    ["bin/crosspaste_ffi.dll"] = Encoding.UTF8.GetBytes("ffi"),
                    ["app/bin/crosspaste-cli.exe"] = Encoding.UTF8.GetBytes("cli"),
                    ["LICENSE"] = Encoding.UTF8.GetBytes("lic"),
                    ["../escape.txt"] = Encoding.UTF8.GetBytes("bad"),
                }),
                ["symlink"] = BuildPortableZipBytes(addSymlink: true),
                ["flat-root-exe"] = BuildPortableZipBytes(new Dictionary<string, byte[]>
                {
                    ["CrossPaste.exe"] = Encoding.UTF8.GetBytes("gui"),
                    ["bin/CrossPaste.exe"] = Encoding.UTF8.GetBytes("gui"),
                    ["bin/crosspaste_ffi.dll"] = Encoding.UTF8.GetBytes("ffi"),
                    ["app/bin/crosspaste-cli.exe"] = Encoding.UTF8.GetBytes("cli"),
                    ["LICENSE"] = Encoding.UTF8.GetBytes("lic"),
                }),
                ["wrong-cli-path"] = BuildPortableZipBytes(new Dictionary<string, byte[]>
                {
                    ["bin/CrossPaste.exe"] = Encoding.UTF8.GetBytes("gui"),
                    ["bin/crosspaste_ffi.dll"] = Encoding.UTF8.GetBytes("ffi"),
                    ["bin/bin/crosspaste-cli.exe"] = Encoding.UTF8.GetBytes("cli"),
                    ["LICENSE"] = Encoding.UTF8.GetBytes("lic"),
                }),
                ["leaked-pdb"] = BuildPortableZipBytes(new Dictionary<string, byte[]>
                {
                    ["bin/CrossPaste.exe"] = Encoding.UTF8.GetBytes("gui"),
                    ["bin/crosspaste_ffi.dll"] = Encoding.UTF8.GetBytes("ffi"),
                    ["bin/CrossPaste.pdb"] = Encoding.UTF8.GetBytes("pdb"),
                    ["app/bin/crosspaste-cli.exe"] = Encoding.UTF8.GetBytes("cli"),
                    ["LICENSE"] = Encoding.UTF8.GetBytes("lic"),
                }),
                ["outside-app-owned-paths"] = BuildPortableZipBytes(new Dictionary<string, byte[]>
                {
                    ["bin/CrossPaste.exe"] = Encoding.UTF8.GetBytes("gui"),
                    ["bin/crosspaste_ffi.dll"] = Encoding.UTF8.GetBytes("ffi"),
                    ["app/bin/crosspaste-cli.exe"] = Encoding.UTF8.GetBytes("cli"),
                    ["LICENSE"] = Encoding.UTF8.GetBytes("lic"),
                    ["unexpected-root.txt"] = Encoding.UTF8.GetBytes("nope"),
                }),
            };

            foreach (var (name, bytes) in invalidCases)
            {
                var badZip = Path.Combine(tempRoot, $"{name}.zip");
                File.WriteAllBytes(badZip, bytes);
                var badStaging = Path.Combine(tempRoot, $"stage-{name}");
                Assert.False(WindowsPortableZipUpdater.ExtractAndValidatePortableZip(badZip, badStaging, out _), $"Expected {name} to fail");
                Assert.False(Directory.Exists(badStaging), $"Expected failed staging dir for {name} to be cleaned up");
            }
        }
        finally
        {
            if (Directory.Exists(tempRoot))
            {
                Directory.Delete(tempRoot, recursive: true);
            }
        }
    }

    [Fact]
    public async Task NetSparkleUpdateDriver_PortableZipEndToEnd_VerifiesEd25519AndBlocksPostDownloadTampering()
    {
        var (publicKey, expandedPrivateKey) = GenerateEd25519KeyPair();
        var zipPayload = BuildPortableZipBytes();
        var validSig = Convert.ToBase64String(Ed25519.Sign(zipPayload, expandedPrivateKey));

        var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var port = ((IPEndPoint)listener.LocalEndpoint).Port;
        var baseUrl = $"http://127.0.0.1:{port}";

        var portableAppcastXml = $"""
            <?xml version="1.0" encoding="utf-8"?>
            <rss version="2.0" xmlns:sparkle="http://www.andymatuschak.org/xml-namespaces/sparkle">
              <channel>
                <title>CrossPaste Windows Portable Updates</title>
                <item>
                  <title>Version 3.1.0 (x64)</title>
                  <sparkle:releaseNotesLink>{baseUrl}/releases/tag/3.1.0.1</sparkle:releaseNotesLink>
                  <enclosure url="{baseUrl}/crosspaste-3.1.0-1-windows-amd64.zip"
                             sparkle:version="3.1.0.1"
                             sparkle:shortVersionString="3.1.0"
                             sparkle:os="windows-x64"
                             sparkle:edSignature="{validSig}"
                             length="{zipPayload.Length}"
                             type="application/octet-stream" />
                </item>
              </channel>
            </rss>
            """;

        using var serverCts = new CancellationTokenSource(TimeSpan.FromSeconds(20));
        var serverTask = Task.Run(async () =>
        {
            while (!serverCts.IsCancellationRequested)
            {
                TcpClient client;
                try
                {
                    client = await listener.AcceptTcpClientAsync(serverCts.Token);
                }
                catch
                {
                    break;
                }

                _ = Task.Run(async () =>
                {
                    using (client)
                    await using (var stream = client.GetStream())
                    using (var reader = new StreamReader(stream, Encoding.ASCII, leaveOpen: true))
                    {
                        var requestLine = await reader.ReadLineAsync();
                        if (string.IsNullOrEmpty(requestLine))
                        {
                            return;
                        }
                        while (!string.IsNullOrEmpty(await reader.ReadLineAsync()))
                        {
                        }

                        var path = requestLine.Split(' ')[1];
                        byte[] body;
                        string contentType;
                        if (path.EndsWith("appcast-windows-portable.xml", StringComparison.Ordinal))
                        {
                            body = Encoding.UTF8.GetBytes(portableAppcastXml);
                            contentType = "application/xml; charset=utf-8";
                        }
                        else if (path.EndsWith("crosspaste-3.1.0-1-windows-amd64.zip", StringComparison.Ordinal))
                        {
                            body = zipPayload;
                            contentType = "application/octet-stream";
                        }
                        else
                        {
                            var notFound = Encoding.ASCII.GetBytes("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                            await stream.WriteAsync(notFound);
                            return;
                        }

                        var header = Encoding.ASCII.GetBytes(
                            $"HTTP/1.1 200 OK\r\nContent-Type: {contentType}\r\nContent-Length: {body.Length}\r\nConnection: close\r\n\r\n");
                        await stream.WriteAsync(header);
                        await stream.WriteAsync(body);
                        await stream.FlushAsync();
                    }
                });
            }
        });

        var tempRoot = Path.Combine(Path.GetTempPath(), "CrossPaste Portable E2E " + Guid.NewGuid().ToString("N"));
        var installRoot = Path.Combine(tempRoot, "install");
        var downloadDir = Path.Combine(tempRoot, "downloads");
        try
        {
            var binDir = CreatePortableInstallTree(installRoot, publicKey);
            using var driver = new NetSparkleUpdateDriver(
                isPackagedStoreAppOverride: false,
                targetArchitecture: Architecture.X64,
                downloadDirectory: downloadDir,
                baseDirectoryOverride: binDir,
                isPortableDirWritableOverride: true,
                allowEnvironmentOverrides: false);

            Assert.Equal(WindowsUpdateChannel.PortableZip, driver.Channel);

            var settings = SettingsStore.DefaultSnapshot() with { AppVersion = "3.0.0" };
            // Pass the installer appcast URL — PortableZip channel automatically derives `appcast-windows-portable.xml`.
            var check = await driver.CheckForUpdatesAsync(
                settings,
                $"{baseUrl}/appcast-windows.xml",
                $"{baseUrl}/releases",
                CancellationToken.None);
            Assert.True(check.Succeeded);
            Assert.True(check.HasUpdate);
            Assert.NotNull(check.Candidate);
            Assert.Equal("3.1.0", check.Candidate!.Version);

            var download = await driver.DownloadUpdateAsync(
                settings,
                check.Candidate,
                onProgressPercent: null,
                CancellationToken.None);
            Assert.True(download.Succeeded, download.ErrorMessage);
            Assert.NotNull(download.DownloadedFilePath);
            Assert.EndsWith(".zip", download.DownloadedFilePath!);

            // Valid signed ZIP must pass NetSparkle.InstallUpdate + pre-install Ed25519 verification +
            // ZIP extraction/layout validation and reach the atomic exit gate (DeferredByApp cleans staging dir).
            var validExitChecked = false;
            var deferredResult = await driver.InstallUpdateAsync(
                check.Candidate,
                download.DownloadedFilePath!,
                tryBeginExitForUpdateAsync: () =>
                {
                    validExitChecked = true;
                    return Task.FromResult(false);
                },
                onAbortExitForUpdate: null,
                closeApplicationAsync: () => Task.CompletedTask,
                CancellationToken.None,
                currentSettings: settings);
            Assert.Equal(SparkleInstallResult.DeferredByApp, deferredResult);
            Assert.True(validExitChecked);
            Assert.Empty(Directory.GetDirectories(downloadDir, "portable-staging-*"));

            // Changing large-file receive destination into bin\ AFTER download MUST block both direct
            // driver install and UpdateCheckStore's ReadyToInstall primary action (falling back to manual download).
            var receiveDirInBin = Path.Combine(installRoot, "bin", "received");
            Directory.CreateDirectory(receiveDirInBin);
            var receivedFile = Path.Combine(receiveDirInBin, "important.pdf");
            File.WriteAllText(receivedFile, "keep-my-received-file");

            var unsafePostDownloadSettings = settings with
            {
                LargeFileDestinationPath = receiveDirInBin,
                ResolvedLargeFileDestinationPath = receiveDirInBin,
            };

            var unsafeDirectExitChecked = false;
            var unsafeDirectResult = await driver.InstallUpdateAsync(
                check.Candidate,
                download.DownloadedFilePath!,
                tryBeginExitForUpdateAsync: () =>
                {
                    unsafeDirectExitChecked = true;
                    return Task.FromResult(true);
                },
                onAbortExitForUpdate: null,
                closeApplicationAsync: () => Task.CompletedTask,
                CancellationToken.None,
                currentSettings: unsafePostDownloadSettings);
            Assert.Equal(SparkleInstallResult.Failed, unsafeDirectResult);
            Assert.False(unsafeDirectExitChecked);

            string? openedManualUrl = null;
            var storeExitChecked = false;
            var dispatcher = new ImmediateDispatcher();
            var localeStore = new LocaleStore(dispatcher);
            var notificationStore = new NotificationStore(dispatcher);
            using (var store = new UpdateCheckStore(
                dispatcher,
                url => openedManualUrl = url,
                getEndpoints: () => TestEndpoints($"{baseUrl}/appcast-windows.xml"),
                sparkleDriver: driver))
            {
                store.TryBeginExitForUpdateAsync = () =>
                {
                    storeExitChecked = true;
                    return Task.FromResult(true);
                };

                await store.CheckForUpdatesAsync(
                    settings with { AutoDownloadUpdate = true },
                    localeStore,
                    notificationStore,
                    userInitiated: false);
                Assert.Equal(UpdateInstallPhase.ReadyToInstall, store.InstallPhase);
                Assert.True(store.HasReadyInstaller);

                // User moves receive dir into bin\ after download completed, then clicks Restart Now.
                await store.TriggerPrimaryUpdateActionAsync(
                    unsafePostDownloadSettings,
                    localeStore,
                    notificationStore);
                Assert.False(storeExitChecked);
                Assert.False(store.HasReadyInstaller);
                Assert.Equal($"{baseUrl}/releases/tag/3.1.0.1", openedManualUrl);
                Assert.Equal("keep-my-received-file", File.ReadAllText(receivedFile));
            }

            // Post-download tampering on disk MUST be rejected by pre-install Ed25519 verification before exiting.
            File.WriteAllBytes(download.DownloadedFilePath!, Encoding.UTF8.GetBytes("tampered-after-download"));
            var exitReserved = false;
            var installResult = await driver.InstallUpdateAsync(
                check.Candidate,
                download.DownloadedFilePath!,
                tryBeginExitForUpdateAsync: () =>
                {
                    exitReserved = true;
                    return Task.FromResult(true);
                },
                onAbortExitForUpdate: null,
                closeApplicationAsync: () => Task.CompletedTask,
                CancellationToken.None);
            Assert.Equal(SparkleInstallResult.Failed, installResult);
            Assert.False(exitReserved);
        }
        finally
        {
            serverCts.Cancel();
            listener.Stop();
            await Task.WhenAny(serverTask, Task.Delay(500));
            if (Directory.Exists(tempRoot))
            {
                Directory.Delete(tempRoot, recursive: true);
            }
        }
    }

    [Fact]
    public void UpdateCheckStore_SurfacesPreviousPortableApplyFailureMarkerOnce()
    {
        var fakeDriver = new FakeSparkleDriver
        {
            Channel = WindowsUpdateChannel.PortableZip,
            PendingApplyFailure = "apply-update failed: apply code 8, rolled back ok",
        };
        var dispatcher = new ImmediateDispatcher();
        var localeStore = new LocaleStore(dispatcher);
        var notificationStore = new NotificationStore(dispatcher);
        using var store = new UpdateCheckStore(
            dispatcher,
            _ => { },
            getEndpoints: () => TestEndpoints(),
            sparkleDriver: fakeDriver);

        Assert.True(store.SurfacePreviousApplyFailureIfAny(localeStore, notificationStore));
        Assert.Equal("update_apply_failed", store.FailureReasonKey);
        Assert.Equal(UpdateInstallPhase.Failed, store.InstallPhase);

        // Consumed once -> second call is a no-op.
        Assert.False(store.SurfacePreviousApplyFailureIfAny(localeStore, notificationStore));
    }

    [Fact]
    public async Task StaticPortableZipApplyScript_MirrorsUpgradeAndRollsBackOnMissingStagedBinary()
    {
        if (!OperatingSystem.IsWindows())
        {
            return;
        }

        var tempRoot = Path.Combine(Path.GetTempPath(), "CrossPaste Portable Apply " + Guid.NewGuid().ToString("N"));
        try
        {
            // 1. Happy path: mirror v3.1.0 staged tree over v3.0.0 install dir, purge stale file, clean temp artifacts.
            var installDir = Path.Combine(tempRoot, "CrossPaste Install");
            var stagingDir = Path.Combine(tempRoot, "staging-ok");
            var backupDir = Path.Combine(tempRoot, "backup-ok");
            var zipPath = Path.Combine(tempRoot, "CrossPaste-update-0123456789abcdef.zip");
            var markerPath = Path.Combine(tempRoot, WindowsPortableZipUpdater.ApplyFailureMarkerFileName);
            var logPath = Path.Combine(tempRoot, WindowsPortableZipUpdater.ApplyLogFileName);

            CreatePortableInstallTree(installDir);
            // Seed user files in the portable root, a relocated clipboard data subdir, and sibling app/ folder.
            var userDataDir = Path.Combine(installDir, "data");
            Directory.CreateDirectory(userDataDir);
            var userDbPath = Path.Combine(userDataDir, "crosspaste.db");
            var userNotePath = Path.Combine(installDir, "my-personal-notes.txt");
            var appSiblingPath = Path.Combine(installDir, "app", "custom-user.txt");
            File.WriteAllText(userDbPath, "user-clipboard-history-db");
            File.WriteAllText(userNotePath, "do-not-delete-me");
            File.WriteAllText(appSiblingPath, "keep-sibling-app-file");

            File.WriteAllBytes(zipPath, BuildPortableZipBytes());
            Assert.True(WindowsPortableZipUpdater.ExtractAndValidatePortableZip(zipPath, stagingDir, out var err), err);

            var okPsi = WindowsPortableZipUpdater.BuildPortableZipApplyStartInfo(
                stagingDir: stagingDir,
                installRoot: installDir,
                backupDir: backupDir,
                parentProcessId: 0,
                zipPathToClean: zipPath,
                logPath: logPath,
                failureMarkerPath: markerPath,
                relaunchExecutablePath: string.Empty,
                waitTimeoutSeconds: 5);
            Assert.NotNull(okPsi);

            using (var proc = System.Diagnostics.Process.Start(okPsi!))
            {
                Assert.NotNull(proc);
                await proc!.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(20));
                Assert.Equal(0, proc.ExitCode);
            }

            Assert.Equal("MZ-new-gui", File.ReadAllText(Path.Combine(installDir, "bin", "CrossPaste.exe")));
            Assert.Equal("MZ-new-cli", File.ReadAllText(Path.Combine(installDir, "app", "bin", "crosspaste-cli.exe")));
            Assert.Equal("AGPL-3.0", File.ReadAllText(Path.Combine(installDir, "LICENSE")));
            Assert.False(File.Exists(Path.Combine(installDir, "bin", "stale-old-v300.dll")));
            // User data and unrelated files outside bin/ and app/bin/ MUST survive untouched.
            Assert.Equal("user-clipboard-history-db", File.ReadAllText(userDbPath));
            Assert.Equal("do-not-delete-me", File.ReadAllText(userNotePath));
            Assert.Equal("keep-sibling-app-file", File.ReadAllText(appSiblingPath));
            Assert.False(Directory.Exists(stagingDir));
            Assert.False(Directory.Exists(backupDir));
            Assert.False(File.Exists(zipPath));
            Assert.False(File.Exists(markerPath));

            // 2. Real mid-apply failure (LICENSE exclusively read-locked so backup succeeds, bin/ and app/bin/
            //    mirror new bytes, then LICENSE overwrite fails) MUST roll back bin/ and app/bin/ to prior state
            //    while keeping user files untouched and writing the failure marker.
            var rbStaging = Path.Combine(tempRoot, "staging-rollback");
            var rbBackup = Path.Combine(tempRoot, "backup-rollback");
            var rbZip = Path.Combine(tempRoot, "CrossPaste-update-1122334455667788.zip");
            File.WriteAllBytes(rbZip, BuildPortableZipBytes(new Dictionary<string, byte[]>
            {
                ["bin/CrossPaste.exe"] = Encoding.UTF8.GetBytes("MZ-v320-gui"),
                ["bin/crosspaste_ffi.dll"] = Encoding.UTF8.GetBytes("MZ-v320-ffi"),
                ["app/bin/crosspaste-cli.exe"] = Encoding.UTF8.GetBytes("MZ-v320-cli"),
                ["LICENSE"] = Encoding.UTF8.GetBytes("AGPL-3.0-v320"),
            }));
            Assert.True(WindowsPortableZipUpdater.ExtractAndValidatePortableZip(rbZip, rbStaging, out _));

            var rbPsi = WindowsPortableZipUpdater.BuildPortableZipApplyStartInfo(
                stagingDir: rbStaging,
                installRoot: installDir,
                backupDir: rbBackup,
                parentProcessId: 0,
                zipPathToClean: rbZip,
                logPath: logPath,
                failureMarkerPath: markerPath,
                relaunchExecutablePath: string.Empty,
                waitTimeoutSeconds: 5);
            Assert.NotNull(rbPsi);

            using (var licLock = new FileStream(
                Path.Combine(installDir, "LICENSE"),
                FileMode.Open,
                FileAccess.Read,
                FileShare.Read))
            {
                using var proc = System.Diagnostics.Process.Start(rbPsi!);
                Assert.NotNull(proc);
                await proc!.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(20));
                Assert.Equal(1, proc.ExitCode);
            }

            Assert.Equal("MZ-new-gui", File.ReadAllText(Path.Combine(installDir, "bin", "CrossPaste.exe")));
            Assert.Equal("MZ-new-cli", File.ReadAllText(Path.Combine(installDir, "app", "bin", "crosspaste-cli.exe")));
            Assert.Equal("AGPL-3.0", File.ReadAllText(Path.Combine(installDir, "LICENSE")));
            Assert.Equal("user-clipboard-history-db", File.ReadAllText(userDbPath));
            Assert.Equal("do-not-delete-me", File.ReadAllText(userNotePath));
            Assert.Equal("keep-sibling-app-file", File.ReadAllText(appSiblingPath));
            Assert.True(File.Exists(markerPath));
            Assert.NotNull(WindowsPortableZipUpdater.ConsumePreviousApplyFailure(tempRoot));
            Assert.False(File.Exists(markerPath));

            // 3. Incomplete staging (e.g., AV removed staged exe before apply) leaves install untouched and writes marker.
            var badStaging = Path.Combine(tempRoot, "staging-bad");
            var badBackup = Path.Combine(tempRoot, "backup-bad");
            var badZip = Path.Combine(tempRoot, "CrossPaste-update-fedcba9876543210.zip");
            File.WriteAllBytes(badZip, BuildPortableZipBytes());
            Assert.True(WindowsPortableZipUpdater.ExtractAndValidatePortableZip(badZip, badStaging, out _));

            var badPsi = WindowsPortableZipUpdater.BuildPortableZipApplyStartInfo(
                stagingDir: badStaging,
                installRoot: installDir,
                backupDir: badBackup,
                parentProcessId: 0,
                zipPathToClean: badZip,
                logPath: logPath,
                failureMarkerPath: markerPath,
                relaunchExecutablePath: string.Empty,
                waitTimeoutSeconds: 5);
            Assert.NotNull(badPsi);

            // Simulate AV stripping the staged CLI after BuildPortableZipApplyStartInfo but before apply runs.
            File.Delete(Path.Combine(badStaging, "app", "bin", "crosspaste-cli.exe"));

            using (var proc = System.Diagnostics.Process.Start(badPsi!))
            {
                Assert.NotNull(proc);
                await proc!.WaitForExitAsync().WaitAsync(TimeSpan.FromSeconds(20));
                Assert.Equal(1, proc.ExitCode);
            }

            Assert.Equal("MZ-new-gui", File.ReadAllText(Path.Combine(installDir, "bin", "CrossPaste.exe")));
            Assert.True(File.Exists(markerPath));
            Assert.NotNull(WindowsPortableZipUpdater.ConsumePreviousApplyFailure(tempRoot));
            Assert.False(File.Exists(markerPath));
        }
        finally
        {
            if (Directory.Exists(tempRoot))
            {
                Directory.Delete(tempRoot, recursive: true);
            }
        }
    }

    [Fact]
    public async Task UpdateCheckStore_PortableZip_ShouldOpenChangeLogForDownloadAndInFlightOnly()
    {
        var dispatcher = new ImmediateDispatcher();
        var downloadedPath = Path.GetTempFileName();
        var downloadStarted = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);
        var releaseDownload = new TaskCompletionSource(TaskCreationOptions.RunContinuationsAsynchronously);

        try
        {
            var candidate = new SparkleUpdateCandidate(
                Version: "3.8.0",
                Tag: "3.8.0.1",
                DownloadUrl: "https://oss.crosspaste.com/site/CrossPaste-3.8.0-x64.zip",
                ReleaseUrl: "https://example.test/releases/tag/3.8.0.1",
                Signature: "valid-sig");

            var fakeDriver = new FakeSparkleDriver
            {
                Channel = WindowsUpdateChannel.PortableZip,
                NextCheckOutcome = new SparkleCheckOutcome(true, true, candidate),
                OnDownload = (_, onProgress) =>
                {
                    onProgress?.Invoke(35);
                    downloadStarted.TrySetResult();
                    releaseDownload.Task.GetAwaiter().GetResult();
                    onProgress?.Invoke(100);
                    return new SparkleDownloadOutcome(true, false, false, downloadedPath, null);
                },
            };

            using var store = new UpdateCheckStore(
                dispatcher,
                _ => { },
                getEndpoints: () => TestEndpoints(),
                sparkleDriver: fakeDriver);
            using var localeStore = new LocaleStore(dispatcher);
            using var notificationStore = new NotificationStore(dispatcher);

            var settings = SettingsStore.DefaultSnapshot(appVersion: "3.7.0") with
            {
                AutoDownloadUpdate = false,
            };

            await store.CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated: false);
            Assert.True(store.HasPortableZipUpdateAvailable);

            // Available with valid candidate -> opens ChangeLog so user can track download progress & cancel.
            Assert.True(store.ShouldOpenChangeLogForPrimaryUpdateAction(settings));

            // Invalid manual proxy prevents download -> should not open ChangeLog.
            var invalidProxySettings = settings with { UseManualProxy = true, ProxyHost = "" };
            Assert.False(store.ShouldOpenChangeLogForPrimaryUpdateAction(invalidProxySettings));

            // In-flight download -> still opens ChangeLog to show live progress.
            var downloadTask = store.TriggerPrimaryUpdateActionAsync(settings, localeStore, notificationStore);
            await downloadStarted.Task.WaitAsync(TimeSpan.FromSeconds(5));
            Assert.Equal(UpdateInstallPhase.Downloading, store.InstallPhase);
            Assert.True(store.ShouldOpenChangeLogForPrimaryUpdateAction(settings));

            // Once ReadyToInstall -> primary action installs directly, so ChangeLog should not be opened.
            releaseDownload.TrySetResult();
            await downloadTask.WaitAsync(TimeSpan.FromSeconds(5));
            Assert.True(store.HasReadyInstaller);
            Assert.False(store.ShouldOpenChangeLogForPrimaryUpdateAction(settings));
        }
        finally
        {
            releaseDownload.TrySetResult();
            if (File.Exists(downloadedPath))
            {
                File.Delete(downloadedPath);
            }
        }
    }

    [Fact]
    public async Task PortableZip_FormatPortableUpdateTrayLabel_ReturnsLocalizedLabelOnlyWhenAvailable()
    {
        var dispatcher = new ImmediateDispatcher();
        using var localeStore = new LocaleStore(dispatcher);
        using var notificationStore = new NotificationStore(dispatcher);
        var candidate = new SparkleUpdateCandidate(
            Version: "3.8.0",
            Tag: "3.8.0.1",
            DownloadUrl: "https://oss.crosspaste.com/site/CrossPaste-3.8.0-x64-windows.zip",
            ReleaseUrl: "https://example.test/releases/tag/3.8.0.1",
            Signature: "valid-sig");
        var settings = SettingsStore.DefaultSnapshot(appVersion: "3.7.0") with
        {
            AutoDownloadUpdate = false,
        };

        var portableDriver = new FakeSparkleDriver
        {
            Channel = WindowsUpdateChannel.PortableZip,
            NextCheckOutcome = new SparkleCheckOutcome(true, true, candidate),
        };
        using var portableStore = new UpdateCheckStore(
            dispatcher,
            _ => { },
            getEndpoints: () => TestEndpoints(),
            sparkleDriver: portableDriver);

        Assert.Null(portableStore.FormatPortableUpdateTrayLabel(localeStore));

        await portableStore.CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated: false);
        Assert.True(portableStore.HasPortableZipUpdateAvailable);
        Assert.Equal("Update to v3.8.0", portableStore.FormatPortableUpdateTrayLabel(localeStore));

        var sparkleDriver = new FakeSparkleDriver
        {
            Channel = WindowsUpdateChannel.Sparkle,
            NextCheckOutcome = new SparkleCheckOutcome(true, true, candidate),
        };
        using var sparkleStore = new UpdateCheckStore(
            dispatcher,
            _ => { },
            getEndpoints: () => TestEndpoints(),
            sparkleDriver: sparkleDriver);

        await sparkleStore.CheckForUpdatesAsync(settings, localeStore, notificationStore, userInitiated: false);
        Assert.False(sparkleStore.HasPortableZipUpdateAvailable);
        Assert.Null(sparkleStore.FormatPortableUpdateTrayLabel(localeStore));
    }

    [Fact]
    public void StoreChannelMarkerFile_ForcesStoreChannelAndDisablesRemoteSelfUpdate()
    {
        var (publicKey, _) = GenerateEd25519KeyPair();
        var root = Path.Combine(Path.GetTempPath(), "CrossPaste StoreMarker " + Guid.NewGuid().ToString("N"));
        try
        {
            Directory.CreateDirectory(root);
            var cliDir = Path.Combine(root, "bin");
            Directory.CreateDirectory(cliDir);
            File.WriteAllText(Path.Combine(root, "NetSparkle_Ed25519.pub"), publicKey + "\n");

            Assert.False(WindowsPackageIdentityDetector.HasStoreChannelMarker(root));
            Assert.False(WindowsPackageIdentityDetector.HasStoreChannelMarker(cliDir));

            File.WriteAllText(
                Path.Combine(root, WindowsPackageIdentityDetector.PackagingChannelMarkerFileName),
                "msstore\n");

            Assert.True(WindowsPackageIdentityDetector.HasStoreChannelMarker(root));
            Assert.True(WindowsPackageIdentityDetector.HasStoreChannelMarker(cliDir));

            // Even if a key file were present, the MSIX packaging-channel marker forces Store channel
            // and disables NetSparkle/PortableZip remote overwrite updates.
            using var driver = new NetSparkleUpdateDriver(
                isPackagedStoreAppOverride: null,
                baseDirectoryOverride: root,
                allowEnvironmentOverrides: false);
            Assert.Equal(WindowsUpdateChannel.Store, driver.Channel);
            Assert.False(driver.IsSparkleActive);
        }
        finally
        {
            if (Directory.Exists(root))
            {
                Directory.Delete(root, recursive: true);
            }
        }
    }

    [Fact]
    public void PortableZipWithBundledCrossMouse_ExtractsInsideBinAndKeepsUserDataOutsideManagedSubtrees()
    {
        var root = Path.Combine(Path.GetTempPath(), "CrossPaste Portable Bundled " + Guid.NewGuid().ToString("N"));
        var zipPath = Path.Combine(root, "crosspaste-3.0.1-1-windows-amd64.zip");
        var stagingDir = Path.Combine(root, "staging");
        try
        {
            Directory.CreateDirectory(root);
            var zipBytes = BuildPortableZipBytes(new Dictionary<string, byte[]>
            {
                ["bin/CrossPaste.exe"] = Encoding.UTF8.GetBytes("gui"),
                ["bin/crosspaste_ffi.dll"] = Encoding.UTF8.GetBytes("ffi"),
                ["bin/LICENSE"] = Encoding.UTF8.GetBytes("AGPL-3.0"),
                ["bin/LICENSE-CrossMouse.txt"] = Encoding.UTF8.GetBytes("CrossMouse License Notice"),
                ["bin/plugins/com.crosspaste.mouse/manifest.json"] = Encoding.UTF8.GetBytes("{\"id\":\"com.crosspaste.mouse\"}"),
                ["bin/plugins/com.crosspaste.mouse/crossmouse.exe"] = Encoding.UTF8.GetBytes("cm-exe"),
                ["bin/plugins/com.crosspaste.mouse/crossmouse_ffi.dll"] = Encoding.UTF8.GetBytes("cm-ffi"),
                ["app/bin/crosspaste-cli.exe"] = Encoding.UTF8.GetBytes("cli"),
                ["LICENSE"] = Encoding.UTF8.GetBytes("AGPL-3.0"),
            });
            File.WriteAllBytes(zipPath, zipBytes);

            Assert.True(WindowsPortableZipUpdater.ExtractAndValidatePortableZip(zipPath, stagingDir, out var err), err);
            Assert.True(File.Exists(Path.Combine(stagingDir, "bin", "LICENSE-CrossMouse.txt")));
            Assert.True(File.Exists(Path.Combine(stagingDir, "bin", "plugins", "com.crosspaste.mouse", "crossmouse.exe")));
            Assert.True(File.Exists(Path.Combine(stagingDir, "bin", "plugins", "com.crosspaste.mouse", "manifest.json")));

            // User data alongside portable root stays outside managed subtrees and is never mirrored/deleted.
            var installRoot = Path.Combine(root, "portable-install");
            Assert.False(WindowsPortableZipUpdater.IsPathInsideManagedSubtrees(Path.Combine(installRoot, "data"), installRoot));
            Assert.True(WindowsPortableZipUpdater.IsPathInsideManagedSubtrees(Path.Combine(installRoot, "bin", "plugins"), installRoot));
        }
        finally
        {
            if (Directory.Exists(root))
            {
                Directory.Delete(root, recursive: true);
            }
        }
    }

    [Fact]
    public async Task NetSparkleUpdateDriver_DownloadTimeoutSurfacesFailureAndPreCancelAbortsCleanly()
    {
        var (publicKey, _) = GenerateEd25519KeyPair();

        using var listener = new TcpListener(IPAddress.Loopback, 0);
        listener.Start();
        var port = ((IPEndPoint)listener.LocalEndpoint).Port;
        var baseUrl = $"http://127.0.0.1:{port}";

        using var serverCts = new CancellationTokenSource(TimeSpan.FromSeconds(10));
        var serverTask = Task.Run(async () =>
        {
            while (!serverCts.IsCancellationRequested)
            {
                TcpClient client;
                try
                {
                    client = await listener.AcceptTcpClientAsync(serverCts.Token).ConfigureAwait(false);
                }
                catch
                {
                    break;
                }

                _ = Task.Run(async () =>
                {
                    using (client)
                    await using (var stream = client.GetStream())
                    {
                        // Accept connection and intentionally stall without sending response headers.
                        try
                        {
                            await Task.Delay(Timeout.InfiniteTimeSpan, serverCts.Token).ConfigureAwait(false);
                        }
                        catch
                        {
                            // Expected on shutdown.
                        }
                    }
                });
            }
        }, serverCts.Token);

        var tempDir = Path.Combine(Path.GetTempPath(), "CrossPaste Timeout Dl " + Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(tempDir);
        try
        {
            var settings = SettingsStore.DefaultSnapshot(appVersion: "3.0.1");
            var candidate = new SparkleUpdateCandidate(
                Version: "3.2.0",
                Tag: "3.2.0.1",
                DownloadUrl: $"{baseUrl}/CrossPaste-3.2.0-x64.exe",
                ReleaseUrl: $"{baseUrl}/releases/tag/3.2.0.1",
                Signature: "sig-placeholder");

            // 1. Download timeout must report failure (not silent user cancellation) and leave no partial file.
            using (var timeoutDriver = new NetSparkleUpdateDriver(
                isPackagedStoreAppOverride: false,
                publicEd25519KeyOverride: publicKey,
                targetArchitecture: Architecture.X64,
                downloadDirectory: tempDir,
                allowEnvironmentOverrides: false,
                downloadTimeout: TimeSpan.FromMilliseconds(250)))
            {
                var outcome = await timeoutDriver.DownloadUpdateAsync(
                    settings,
                    candidate,
                    onProgressPercent: null,
                    CancellationToken.None).WaitAsync(TimeSpan.FromSeconds(5));

                Assert.False(outcome.Succeeded);
                Assert.False(outcome.Canceled);
                Assert.False(outcome.SignatureInvalid);
                Assert.NotNull(outcome.ErrorMessage);
                Assert.Empty(Directory.GetFiles(tempDir));
            }

            // 2. Pre-canceled token must abort cleanly without writing partial files to disk.
            using (var cancelDriver = new NetSparkleUpdateDriver(
                isPackagedStoreAppOverride: false,
                publicEd25519KeyOverride: publicKey,
                targetArchitecture: Architecture.X64,
                downloadDirectory: tempDir,
                allowEnvironmentOverrides: false,
                downloadTimeout: TimeSpan.FromSeconds(5)))
            using (var canceledCts = new CancellationTokenSource())
            {
                canceledCts.Cancel();
                var outcome = await cancelDriver.DownloadUpdateAsync(
                    settings,
                    candidate,
                    onProgressPercent: null,
                    canceledCts.Token).WaitAsync(TimeSpan.FromSeconds(5));

                Assert.False(outcome.Succeeded);
                Assert.True(outcome.Canceled);
                Assert.Empty(Directory.GetFiles(tempDir));
            }
        }
        finally
        {
            serverCts.Cancel();
            listener.Stop();
            await Task.WhenAny(serverTask, Task.Delay(500));
            if (Directory.Exists(tempDir))
            {
                Directory.Delete(tempDir, recursive: true);
            }
        }
    }
}
