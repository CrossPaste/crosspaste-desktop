using System.ComponentModel;
using System.Text;
using CrossPaste.FFI;
using NetSparkleUpdater;
using NetSparkleUpdater.Enums;
using NetSparkleUpdater.Events;
using NetSparkleUpdater.Interfaces;
using NetSparkleUpdater.SignatureVerifiers;

namespace CrossPaste.Core;

/// <summary>
/// Ed25519 signature verifier compatible with Sparkle 2 <c>appcast.xml</c> feeds:
/// - Does NOT require a separate <c>appcast.xml.signature</c> sidecar (<see cref="SecurityMode.OnlyVerifySoftwareDownloads"/>).
/// - Strictly requires a valid 32-byte Ed25519 public key AND a valid Ed25519 signature for every
///   downloaded binary, returning <see cref="ValidationResult.Invalid"/> (never <see cref="ValidationResult.Unchecked"/>)
///   when either is missing or malformed.
/// </summary>
public sealed class StrictEd25519SoftwareDownloadVerifier : ISignatureVerifier
{
    private readonly Ed25519Checker? _inner;
    private readonly bool _hasValidKey;

    public StrictEd25519SoftwareDownloadVerifier(string? base64PublicKey)
    {
        var trimmed = base64PublicKey?.Trim();
        if (IsValidBase64Ed25519PublicKey(trimmed))
        {
            var checker = new Ed25519Checker(
                SecurityMode.Strict,
                publicKey: trimmed,
                publicKeyFile: null,
                readFileBeingVerifiedInChunks: true);
            if (checker.HasValidKeyInformation())
            {
                _inner = checker;
                _hasValidKey = true;
            }
        }
    }

    public static bool IsValidBase64Ed25519PublicKey(string? base64Key)
    {
        if (string.IsNullOrWhiteSpace(base64Key))
        {
            return false;
        }

        try
        {
            var bytes = Convert.FromBase64String(base64Key.Trim());
            return bytes.Length == 32;
        }
        catch (FormatException)
        {
            return false;
        }
    }

    public SecurityMode SecurityMode
    {
        get => SecurityMode.OnlyVerifySoftwareDownloads;
        set { /* intentionally fixed so appcast XML parses without sidecar while binary verification stays strict */ }
    }

    public bool HasValidKeyInformation() => _hasValidKey && _inner is not null;

    public ValidationResult VerifySignature(string signature, byte[] dataToVerify)
    {
        if (!HasValidKeyInformation() || string.IsNullOrWhiteSpace(signature) || dataToVerify is null)
        {
            return ValidationResult.Invalid;
        }

        try
        {
            var result = _inner!.VerifySignature(signature.Trim(), dataToVerify);
            return result == ValidationResult.Valid ? ValidationResult.Valid : ValidationResult.Invalid;
        }
        catch
        {
            return ValidationResult.Invalid;
        }
    }

    public ValidationResult VerifySignatureOfFile(string signature, string binaryPath)
    {
        if (!HasValidKeyInformation() || string.IsNullOrWhiteSpace(signature) || string.IsNullOrWhiteSpace(binaryPath))
        {
            return ValidationResult.Invalid;
        }

        if (!File.Exists(binaryPath))
        {
            return ValidationResult.Invalid;
        }

        try
        {
            var result = _inner!.VerifySignatureOfFile(signature.Trim(), binaryPath);
            return result == ValidationResult.Valid ? ValidationResult.Valid : ValidationResult.Invalid;
        }
        catch
        {
            return ValidationResult.Invalid;
        }
    }

    public ValidationResult VerifySignatureOfString(string signature, string data)
    {
        if (data is null)
        {
            return ValidationResult.Invalid;
        }

        return VerifySignature(signature, Encoding.UTF8.GetBytes(data));
    }
}

/// <summary>
/// Proxy-aware streaming <see cref="IUpdateDownloader"/> for NetSparkleUpdater installer downloads.
/// </summary>
internal sealed class CrossPasteUpdateFileDownloader : IUpdateDownloader, IDisposable
{
    private readonly SettingsSnapshot _settings;
    private readonly TimeSpan _timeout;
    private readonly WindowsUpdatePackageKind _packageKind;
    private readonly object _gate = new();
    private CancellationTokenSource? _activeCts;
    private bool _cancelRequested;
    private bool _disposed;
    private volatile bool _isDownloading;
    private volatile bool _hasStartedDownload;

    public CrossPasteUpdateFileDownloader(
        SettingsSnapshot settings,
        TimeSpan? timeout = null,
        WindowsUpdatePackageKind packageKind = WindowsUpdatePackageKind.Installer)
    {
        _settings = settings;
        _timeout = timeout ?? TimeSpan.FromMinutes(15);
        _packageKind = packageKind;
    }

    public bool IsDownloading => _isDownloading;
    public bool HasStartedDownload => _hasStartedDownload;

    public event DownloadFromPathToPathEvent? DownloadStarted;
    public event DownloadProgressEvent? DownloadProgressChanged;
    public event AsyncCompletedEventHandler? DownloadFileCompleted;

    public async Task DownloadFile(Uri? uri, string downloadFilePath)
    {
        _hasStartedDownload = true;
        if (uri is null || string.IsNullOrWhiteSpace(downloadFilePath))
        {
            DownloadFileCompleted?.Invoke(this, new AsyncCompletedEventArgs(
                new ArgumentException("Invalid download URL or target path."),
                cancelled: false,
                userState: null));
            return;
        }

        var proxyResolution = UpdateCheckStore.ResolveManualProxy(_settings);
        if (proxyResolution.Status == ManualProxyResolutionStatus.Invalid)
        {
            DownloadFileCompleted?.Invoke(this, new AsyncCompletedEventArgs(
                new InvalidOperationException("Invalid manual proxy configuration."),
                cancelled: false,
                userState: null));
            return;
        }

        CancellationTokenSource? previousCts = null;
        CancellationTokenSource? cts = null;
        bool alreadyCanceled;
        lock (_gate)
        {
            alreadyCanceled = _disposed || _cancelRequested;
            if (!alreadyCanceled)
            {
                previousCts = _activeCts;
                cts = new CancellationTokenSource(_timeout);
                _activeCts = cts;
                _isDownloading = true;
            }
        }

        if (alreadyCanceled || cts is null)
        {
            DownloadFileCompleted?.Invoke(this, new AsyncCompletedEventArgs(null, cancelled: true, userState: null));
            return;
        }

        try
        {
            previousCts?.Cancel();
        }
        catch
        {
            // Ignore cancel races on a superseded download.
        }

        try
        {
            var directory = Path.GetDirectoryName(downloadFilePath);
            if (!string.IsNullOrEmpty(directory))
            {
                Directory.CreateDirectory(directory);
            }

            DownloadStarted?.Invoke(this, uri.ToString(), downloadFilePath);

            using var handler = CrossPasteAppCastDataDownloader.CreateHttpHandler(proxyResolution, TimeSpan.FromSeconds(15));
            using var client = new HttpClient(handler, disposeHandler: false)
            {
                Timeout = Timeout.InfiniteTimeSpan,
            };

            using var response = await client.GetAsync(
                uri,
                HttpCompletionOption.ResponseHeadersRead,
                cts.Token).ConfigureAwait(false);
            response.EnsureSuccessStatusCode();

            var totalBytes = response.Content.Headers.ContentLength ?? -1L;
            long receivedBytes = 0;
            var lastReportedPercent = -1;

            await using (var remoteStream = await response.Content.ReadAsStreamAsync(cts.Token).ConfigureAwait(false))
            await using (var fileStream = new FileStream(
                downloadFilePath,
                FileMode.Create,
                FileAccess.Write,
                FileShare.None,
                bufferSize: 81920,
                useAsync: true))
            {
                var buffer = new byte[81920];
                int bytesRead;
                while ((bytesRead = await remoteStream.ReadAsync(buffer, cts.Token).ConfigureAwait(false)) > 0)
                {
                    await fileStream.WriteAsync(buffer.AsMemory(0, bytesRead), cts.Token).ConfigureAwait(false);
                    receivedBytes += bytesRead;

                    var percent = totalBytes > 0
                        ? (int)Math.Clamp((receivedBytes * 100L) / totalBytes, 0, 100)
                        : 0;
                    if (percent != lastReportedPercent)
                    {
                        lastReportedPercent = percent;
                        DownloadProgressChanged?.Invoke(
                            this,
                            new ItemDownloadProgressEventArgs(percent, null, receivedBytes, totalBytes));
                    }
                }
            }

            lock (_gate)
            {
                _isDownloading = false;
            }
            DownloadFileCompleted?.Invoke(this, new AsyncCompletedEventArgs(null, cancelled: false, userState: null));
        }
        catch (OperationCanceledException)
        {
            bool canceledByCaller;
            lock (_gate)
            {
                canceledByCaller = _cancelRequested || _disposed;
                _isDownloading = false;
            }
            TryDeleteFile(downloadFilePath);
            if (canceledByCaller)
            {
                DownloadFileCompleted?.Invoke(this, new AsyncCompletedEventArgs(null, cancelled: true, userState: null));
            }
            else
            {
                DownloadFileCompleted?.Invoke(this, new AsyncCompletedEventArgs(
                    new TimeoutException("Update download timed out."),
                    cancelled: false,
                    userState: null));
            }
        }
        catch (Exception ex)
        {
            lock (_gate)
            {
                _isDownloading = false;
            }
            TryDeleteFile(downloadFilePath);
            DownloadFileCompleted?.Invoke(this, new AsyncCompletedEventArgs(ex, cancelled: false, userState: null));
        }
        finally
        {
            lock (_gate)
            {
                _isDownloading = false;
                if (ReferenceEquals(_activeCts, cts))
                {
                    _activeCts = null;
                }
            }
            cts.Dispose();
        }
    }

    public void CancelDownload()
    {
        CancellationTokenSource? cts;
        lock (_gate)
        {
            _cancelRequested = true;
            cts = _activeCts;
        }

        try
        {
            cts?.Cancel();
        }
        catch
        {
            // Ignore disposal races.
        }
    }

    public Task<string?> RetrieveDestinationFileNameAsync(AppCastItem item)
    {
        var version = string.IsNullOrWhiteSpace(item.ShortVersion) ? item.Version : item.ShortVersion;
        return Task.FromResult(WindowsInstallerLaunchSafety.BuildSafeUpdateFileName(
            version,
            item.DownloadLink,
            item.DownloadSignature,
            _packageKind));
    }

    public void Dispose()
    {
        CancellationTokenSource? cts;
        lock (_gate)
        {
            _disposed = true;
            _cancelRequested = true;
            cts = _activeCts;
        }

        try
        {
            cts?.Cancel();
        }
        catch
        {
            // Ignore disposal races.
        }
    }

    private static void TryDeleteFile(string path)
    {
        try
        {
            if (File.Exists(path))
            {
                File.Delete(path);
            }
        }
        catch
        {
            // Best-effort cleanup.
        }
    }
}

public sealed partial class NetSparkleUpdateDriver
{
    public async Task<SparkleDownloadOutcome> DownloadUpdateAsync(
        SettingsSnapshot settings,
        SparkleUpdateCandidate candidate,
        Action<int>? onProgressPercent,
        CancellationToken cancellationToken)
    {
        if (cancellationToken.IsCancellationRequested)
        {
            return new SparkleDownloadOutcome(false, true, false, null, null);
        }

        if (!IsSparkleActive || HasStorageInsideManagedSubtrees(settings))
        {
            return new SparkleDownloadOutcome(false, false, false, null, "Sparkle updater is not active.");
        }

        var safeFileName = WindowsInstallerLaunchSafety.BuildSafeUpdateFileName(
            candidate.Version,
            candidate.DownloadUrl,
            candidate.Signature,
            PackageKind);
        if (safeFileName is null)
        {
            return new SparkleDownloadOutcome(false, false, false, null, "Unsupported Windows update URL or file type.");
        }

        var item = candidate.RawItem ?? new AppCastItem
        {
            Version = candidate.Tag,
            ShortVersion = candidate.Version,
            DownloadLink = candidate.DownloadUrl,
            DownloadSignature = candidate.Signature,
            OperatingSystem = "windows",
        };

        Directory.CreateDirectory(_downloadDirectory);

        var tcs = new TaskCompletionSource<SparkleDownloadOutcome>(TaskCreationOptions.RunContinuationsAsynchronously);
        using var linkedCts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);

        using var sparkle = CreateSparkleUpdater(
            settings,
            _appcastUrlOverride ?? candidate.DownloadUrl,
            linkedCts.Token,
            out var fileDownloader);

        sparkle.TmpDownloadFilePath = _downloadDirectory;
        sparkle.TmpDownloadFileNameWithExtension = safeFileName;
        sparkle.UserInteractionMode = UserInteractionMode.DownloadNoInstall;

        lock (_downloadGate)
        {
            _activeDownloadUpdater = sparkle;
            _activeDownloadCts = linkedCts;
        }

        using var cancelRegistration = linkedCts.Token.Register(() =>
        {
            try
            {
                fileDownloader.CancelDownload();
                sparkle.CancelFileDownload();
            }
            catch
            {
                // Ignore cancel races.
            }

            tcs.TrySetResult(new SparkleDownloadOutcome(
                Succeeded: false,
                Canceled: true,
                SignatureInvalid: false,
                DownloadedFilePath: null,
                ErrorMessage: null));
        });

        var downloadStarted = 0;
        sparkle.DownloadStarted += (_, _) =>
        {
            Volatile.Write(ref downloadStarted, 1);
        };
        sparkle.DownloadMadeProgress += (_, _, args) =>
        {
            Volatile.Write(ref downloadStarted, 1);
            onProgressPercent?.Invoke(Math.Clamp(args.ProgressPercentage, 0, 100));
        };
        sparkle.DownloadFinished += (_, path) =>
        {
            onProgressPercent?.Invoke(100);
            tcs.TrySetResult(new SparkleDownloadOutcome(
                Succeeded: true,
                Canceled: false,
                SignatureInvalid: false,
                DownloadedFilePath: path,
                ErrorMessage: null));
        };
        sparkle.DownloadCanceled += (_, _) =>
        {
            tcs.TrySetResult(new SparkleDownloadOutcome(
                Succeeded: false,
                Canceled: true,
                SignatureInvalid: false,
                DownloadedFilePath: null,
                ErrorMessage: null));
        };
        sparkle.DownloadedFileIsCorrupt += (_, path) =>
        {
            TryDeleteUntrustedDownload(path);
            tcs.TrySetResult(new SparkleDownloadOutcome(
                Succeeded: false,
                Canceled: false,
                SignatureInvalid: true,
                DownloadedFilePath: null,
                ErrorMessage: "Downloaded update failed Ed25519 signature verification."));
        };
        sparkle.DownloadedFileThrewWhileCheckingSignature += (_, path) =>
        {
            TryDeleteUntrustedDownload(path);
            tcs.TrySetResult(new SparkleDownloadOutcome(
                Succeeded: false,
                Canceled: false,
                SignatureInvalid: true,
                DownloadedFilePath: null,
                ErrorMessage: "Error validating Ed25519 signature of downloaded update."));
        };
        sparkle.DownloadHadError += (_, _, ex) =>
        {
            tcs.TrySetResult(new SparkleDownloadOutcome(
                Succeeded: false,
                Canceled: false,
                SignatureInvalid: false,
                DownloadedFilePath: null,
                ErrorMessage: ex?.Message ?? "Download failed."));
        };

        try
        {
            await sparkle.InitAndBeginDownload(item).ConfigureAwait(false);
            // Guard against NetSparkle returning early without ever invoking DownloadFile
            // or emitting a terminal event (for example, when cached-file or URL path setup fails).
            // Never use IsDownloading here because it clears before synchronous Ed25519 verification.
            if (!tcs.Task.IsCompleted
                && !fileDownloader.HasStartedDownload
                && Volatile.Read(ref downloadStarted) == 0)
            {
                tcs.TrySetResult(new SparkleDownloadOutcome(
                    Succeeded: false,
                    Canceled: linkedCts.IsCancellationRequested,
                    SignatureInvalid: false,
                    DownloadedFilePath: null,
                    ErrorMessage: "Download could not be started."));
            }
            return await tcs.Task.ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            return new SparkleDownloadOutcome(false, true, false, null, null);
        }
        catch (Exception ex)
        {
            return new SparkleDownloadOutcome(false, false, false, null, ex.Message);
        }
        finally
        {
            lock (_downloadGate)
            {
                if (ReferenceEquals(_activeDownloadUpdater, sparkle))
                {
                    _activeDownloadUpdater = null;
                }
                if (ReferenceEquals(_activeDownloadCts, linkedCts))
                {
                    _activeDownloadCts = null;
                }
            }
            fileDownloader.Dispose();
        }
    }

    public void CancelDownload()
    {
        lock (_downloadGate)
        {
            try
            {
                _activeDownloadCts?.Cancel();
            }
            catch
            {
                // Ignore races.
            }

            try
            {
                _activeDownloadUpdater?.CancelFileDownload();
            }
            catch
            {
                // Ignore races.
            }
        }
    }

    private void TryDeleteUntrustedDownload(string? path)
    {
        if (!WindowsInstallerLaunchSafety.IsSafeUpdateFilePath(
                path,
                _downloadDirectory,
                PackageKind,
                out var safePath,
                out _))
        {
            return;
        }

        try
        {
            if (File.Exists(safePath))
            {
                File.Delete(safePath);
            }
        }
        catch
        {
            // Best-effort cleanup of untrusted download artifact.
        }
    }
}
