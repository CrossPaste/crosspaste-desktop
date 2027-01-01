using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Persisted import result card state surviving route switches (Kotlin <c>ImportOutcome</c>).
/// </summary>
public sealed record ImportOutcomeModel(string FileName, ImportResult Result);

/// <summary>
/// Active modal dialog owned by <see cref="StorageStore"/>.
/// </summary>
public enum StorageDialogKind
{
    None,
    ClearUntaggedConfirm,
    CleaningProgress,
    MigrationConfirm,
}

/// <summary>
/// Shared observable store driving Storage Settings (statistics, cleanup, directory migration,
/// large-file destination validation) and the Import / Export pages on Windows, mirroring
/// macOS <c>StorageStore.swift</c> and Kotlin <c>StorageStatisticsScope.kt</c> /
/// <c>PasteImportSelection.kt</c>.
///
/// Lives at application scope so active export/import progress and selected <c>.data</c> files
/// survive route navigation.
/// </summary>
public sealed class StorageStore : IDisposable
{
    public static readonly PasteKind[] ExportableKinds =
    [
        PasteKind.Text,
        PasteKind.Url,
        PasteKind.Html,
        PasteKind.Rtf,
        PasteKind.Image,
        PasteKind.File,
        PasteKind.Color,
    ];

    private static readonly CleanTimeOptionViewModel[] FallbackCleanTimeOptions =
    [
        new(Index: 0, Days: 1, Quantity: 1, UnitKey: "day"),
        new(Index: 1, Days: 2, Quantity: 2, UnitKey: "days"),
        new(Index: 2, Days: 3, Quantity: 3, UnitKey: "days"),
        new(Index: 3, Days: 4, Quantity: 4, UnitKey: "days"),
        new(Index: 4, Days: 5, Quantity: 5, UnitKey: "days"),
        new(Index: 5, Days: 6, Quantity: 6, UnitKey: "days"),
        new(Index: 6, Days: 7, Quantity: 1, UnitKey: "week"),
        new(Index: 7, Days: 14, Quantity: 2, UnitKey: "weeks"),
        new(Index: 8, Days: 21, Quantity: 3, UnitKey: "weeks"),
        new(Index: 9, Days: 30, Quantity: 1, UnitKey: "month"),
        new(Index: 10, Days: 60, Quantity: 2, UnitKey: "months"),
        new(Index: 11, Days: 90, Quantity: 3, UnitKey: "months"),
        new(Index: 12, Days: 120, Quantity: 4, UnitKey: "months"),
        new(Index: 13, Days: 180, Quantity: 6, UnitKey: "months"),
        new(Index: 14, Days: 270, Quantity: 9, UnitKey: "months"),
        new(Index: 15, Days: 365, Quantity: 1, UnitKey: "year"),
    ];

    private static readonly TextRetentionOptionViewModel[] FallbackTextRetentionOptions =
    [
        new(Minutes: 0, Quantity: 0, UnitKey: "forever"),
        new(Minutes: 1, Quantity: 1, UnitKey: "minute"),
        new(Minutes: 2, Quantity: 2, UnitKey: "minute"),
        new(Minutes: 5, Quantity: 5, UnitKey: "minute"),
        new(Minutes: 10, Quantity: 10, UnitKey: "minute"),
        new(Minutes: 15, Quantity: 15, UnitKey: "minute"),
        new(Minutes: 30, Quantity: 30, UnitKey: "minute"),
        new(Minutes: 60, Quantity: 1, UnitKey: "hour"),
        new(Minutes: 1440, Quantity: 1, UnitKey: "day"),
        new(Minutes: 10080, Quantity: 1, UnitKey: "week"),
        new(Minutes: 43200, Quantity: 1, UnitKey: "month"),
        new(Minutes: 525600, Quantity: 1, UnitKey: "year"),
    ];

    private readonly IUiDispatcher _dispatcher;
    private readonly Func<TimeSpan, CancellationToken, Task> _delayAsync;
    private readonly HashSet<PasteKind> _exportSelectedKinds = new(ExportableKinds);

    private ICrossPasteHost? _host;
    private long _attachGeneration;
    private bool _hasSyncedDefaultExportLimit;
    private CancellationTokenSource? _migrationProgressCts;
    private TransferProgressListenerBridge? _activeExportListener;
    private TransferProgressListenerBridge? _activeImportListener;

    // Storage Statistics & Cleanup
    private StorageStatisticsViewModel? _statistics;
    private bool _taggedOnlyStatistics;
    private bool _showClearConfirmDialog;
    private bool _isClearingUntagged;

    // Storage Migration
    private string? _pendingMigrationPath;
    private bool _isMigrating;
    private double _migrationProgress;

    // Export State
    private bool _exportTaggedOnly;
    private bool _exportSizeFilterEnabled;
    private int _exportMaxFileSizeMib = 512;
    private bool _isExporting;
    private double _exportProgress;

    // Import State
    private string? _selectedImportPath;
    private bool _isImporting;
    private double _importProgress;
    private ImportOutcomeModel? _importOutcome;

    public StorageStore(
        IUiDispatcher dispatcher,
        Func<TimeSpan, CancellationToken, Task>? delayAsync = null)
    {
        _dispatcher = dispatcher;
        _delayAsync = delayAsync ?? ((delay, ct) => Task.Delay(delay, ct));
        CleanTimeOptions = LoadCleanTimeOptions();
        TextRetentionOptions = LoadTextRetentionOptions();
    }

    public event Action? StateChanged;
    public event Action? DialogStateChanged;
    public event Action? ProgressChanged;

    /// <summary>
    /// Optional host gate queried on the UI thread before starting storage migration so
    /// migration cannot start once an update-triggered application exit has been reserved.
    /// </summary>
    public Func<bool>? CanStartMigration { get; set; }

    public IReadOnlyList<CleanTimeOptionViewModel> CleanTimeOptions { get; }
    public IReadOnlyList<TextRetentionOptionViewModel> TextRetentionOptions { get; }

    public StorageStatisticsViewModel? Statistics => _statistics;
    public bool TaggedOnlyStatistics => _taggedOnlyStatistics;
    public bool ShowClearConfirmDialog => _showClearConfirmDialog;
    public bool IsClearingUntagged => _isClearingUntagged;

    public string? PendingMigrationPath => _pendingMigrationPath;
    public bool IsMigrating => _isMigrating;
    public double MigrationProgress => _migrationProgress;

    public IReadOnlySet<PasteKind> ExportSelectedKinds => _exportSelectedKinds;
    public bool ExportTaggedOnly => _exportTaggedOnly;
    public bool ExportSizeFilterEnabled => _exportSizeFilterEnabled;
    public int ExportMaxFileSizeMib => _exportMaxFileSizeMib;
    public bool IsExporting => _isExporting;
    public double ExportProgress => _exportProgress;

    public string? SelectedImportPath => _selectedImportPath;
    public bool IsImporting => _isImporting;
    public double ImportProgress => _importProgress;
    public ImportOutcomeModel? ImportOutcome => _importOutcome;

    public StorageDialogKind ActiveDialog
    {
        get
        {
            if (_isClearingUntagged)
            {
                return StorageDialogKind.CleaningProgress;
            }
            if (_showClearConfirmDialog)
            {
                return StorageDialogKind.ClearUntaggedConfirm;
            }
            if (!string.IsNullOrEmpty(_pendingMigrationPath))
            {
                return StorageDialogKind.MigrationConfirm;
            }
            return StorageDialogKind.None;
        }
    }

    public Action? OnRequestRelaunchAfterMigration { get; set; }

    /// <summary>
    /// Invoked when storage migration fails <em>after</em> shutting down the underlying
    /// <see cref="ICrossPasteHost"/> (leaving origin data untouched and <c>app.lock</c> released),
    /// so the host owner can restart a live host and re-attach all stores before displaying the
    /// failure toast.
    /// </summary>
    public Action<string>? OnRecoverAfterMigrationFailure { get; set; }

    public void Attach(ICrossPasteHost host, int? defaultMaxSyncFileSizeMib = null)
    {
        _attachGeneration++;
        _host = host;
        if (defaultMaxSyncFileSizeMib is int limit && !_hasSyncedDefaultExportLimit)
        {
            _exportMaxFileSizeMib = Math.Max(0, limit);
            _hasSyncedDefaultExportLimit = true;
        }
    }

    public void Detach()
    {
        _attachGeneration++;
        CancelMigrationProgressLoop();
        _activeExportListener?.Invalidate();
        _activeExportListener = null;
        _activeImportListener?.Invalidate();
        _activeImportListener = null;
        _host = null;
    }

    public void SyncDefaultExportLimitIfUnset(int limitMib)
    {
        if (_hasSyncedDefaultExportLimit)
        {
            return;
        }

        _exportMaxFileSizeMib = Math.Max(0, limitMib);
        _hasSyncedDefaultExportLimit = true;
        StateChanged?.Invoke();
    }

    // =========================================================================
    // Storage Statistics & Clear Untagged
    // =========================================================================

    public void RefreshStatistics()
    {
        var host = _host;
        if (host is null || _isMigrating)
        {
            return;
        }

        var taggedOnly = _taggedOnlyStatistics;
        var generation = _attachGeneration;

        _ = Task.Run(() =>
        {
            StorageStatisticsViewModel? stats;
            try
            {
                stats = host.GetStorageStatistics(taggedOnly);
            }
            catch
            {
                return;
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (_attachGeneration != generation || _taggedOnlyStatistics != taggedOnly)
                {
                    return;
                }

                _statistics = stats;
                StateChanged?.Invoke();
            });
        });
    }

    public void SetTaggedOnlyStatistics(bool taggedOnly)
    {
        if (_taggedOnlyStatistics == taggedOnly)
        {
            return;
        }

        _taggedOnlyStatistics = taggedOnly;
        StateChanged?.Invoke();
        RefreshStatistics();
    }

    public void OpenClearConfirmDialog()
    {
        if (_isClearingUntagged || _showClearConfirmDialog)
        {
            return;
        }

        _showClearConfirmDialog = true;
        DialogStateChanged?.Invoke();
    }

    public void CancelClearConfirmDialog()
    {
        if (!_showClearConfirmDialog)
        {
            return;
        }

        _showClearConfirmDialog = false;
        DialogStateChanged?.Invoke();
    }

    public void ClearUntaggedPastes(LocaleStore localeStore, NotificationStore notificationStore)
    {
        var host = _host;
        if (host is null || _isClearingUntagged)
        {
            return;
        }

        var generation = _attachGeneration;
        _showClearConfirmDialog = false;
        _isClearingUntagged = true;
        DialogStateChanged?.Invoke();
        StateChanged?.Invoke();

        _ = Task.Run(() =>
        {
            string? errorMessage = null;
            try
            {
                _ = host.ClearUntaggedPastes();
            }
            catch (Exception ex)
            {
                errorMessage = DescribeError(ex);
            }

            _dispatcher.TryEnqueue(() =>
            {
                _isClearingUntagged = false;
                DialogStateChanged?.Invoke();
                StateChanged?.Invoke();

                if (errorMessage is not null)
                {
                    notificationStore.PushLocal(
                        title: errorMessage,
                        messageType: NotificationMessageType.Error);
                }

                if (_attachGeneration == generation)
                {
                    RefreshStatistics();
                }
            });
        });
    }

    // =========================================================================
    // Large File Destination
    // =========================================================================

    public bool ValidateAndApplyLargeFileDestination(
        string selectedPath,
        SettingsStore settingsStore,
        LocaleStore localeStore,
        NotificationStore notificationStore)
    {
        if (string.IsNullOrWhiteSpace(selectedPath))
        {
            return false;
        }

        var host = _host;
        if (host is not null)
        {
            try
            {
                var errorKey = host.ValidateLargeFileDestination(selectedPath);
                if (!string.IsNullOrEmpty(errorKey))
                {
                    notificationStore.PushLocal(
                        title: TranslateOrRaw(errorKey, localeStore),
                        messageType: NotificationMessageType.Error,
                        durationMs: null);
                    return false;
                }
            }
            catch (Exception ex)
            {
                notificationStore.PushLocal(
                    title: DescribeError(ex),
                    messageType: NotificationMessageType.Error,
                    durationMs: null);
                return false;
            }
        }

        return settingsStore.Update(new SettingsPatch(LargeFileDestinationPath: selectedPath));
    }

    public bool ResetLargeFileDestination(SettingsStore settingsStore) =>
        settingsStore.Update(new SettingsPatch(LargeFileDestinationPath: string.Empty));

    // =========================================================================
    // Storage Directory Migration
    // =========================================================================

    public bool ValidateAndStageMigrationPath(
        string selectedPath,
        LocaleStore localeStore,
        NotificationStore notificationStore)
    {
        if (_isMigrating || string.IsNullOrWhiteSpace(selectedPath))
        {
            return false;
        }

        var host = _host;
        if (host is not null)
        {
            try
            {
                var errorKey = host.CheckStorageMigrationPath(selectedPath);
                if (!string.IsNullOrEmpty(errorKey))
                {
                    notificationStore.PushLocal(
                        title: TranslateOrRaw(errorKey, localeStore),
                        messageType: NotificationMessageType.Error,
                        durationMs: null);
                    return false;
                }
            }
            catch (Exception ex)
            {
                notificationStore.PushLocal(
                    title: DescribeError(ex),
                    messageType: NotificationMessageType.Error,
                    durationMs: null);
                return false;
            }
        }

        _pendingMigrationPath = selectedPath;
        DialogStateChanged?.Invoke();
        return true;
    }

    public void CancelMigrationDialog()
    {
        if (_isMigrating || _pendingMigrationPath is null)
        {
            return;
        }

        _pendingMigrationPath = null;
        DialogStateChanged?.Invoke();
    }

    public void ConfirmMigration(LocaleStore localeStore, NotificationStore notificationStore)
    {
        var targetPath = _pendingMigrationPath;
        var host = _host;
        if (string.IsNullOrEmpty(targetPath) || host is null || _isMigrating || CanStartMigration?.Invoke() == false)
        {
            return;
        }

        _isMigrating = true;
        _migrationProgress = 0.05;
        DialogStateChanged?.Invoke();
        StateChanged?.Invoke();
        ProgressChanged?.Invoke();

        StartMigrationProgressLoop();

        _ = Task.Run(() =>
        {
            Exception? failure = null;
            var hostStoppedAfterFailure = false;
            try
            {
                host.MigrateStorageAndShutdown(targetPath);
            }
            catch (Exception ex)
            {
                failure = ex;
                try
                {
                    hostStoppedAfterFailure = !host.IsRunning();
                }
                catch
                {
                    hostStoppedAfterFailure = true;
                }
            }

            _dispatcher.TryEnqueue(() =>
            {
                CancelMigrationProgressLoop();

                if (failure is null)
                {
                    _migrationProgress = 1.0;
                    ProgressChanged?.Invoke();
                    _ = CompleteMigrationAfterBriefDelayAsync();
                    return;
                }

                _isMigrating = false;
                _migrationProgress = 0.0;
                _pendingMigrationPath = null;
                DialogStateChanged?.Invoke();
                StateChanged?.Invoke();
                ProgressChanged?.Invoke();

                var message = failure is CrossPasteException.InvalidInput inv
                    ? TranslateOrRaw(inv.message, localeStore)
                    : DescribeError(failure);

                if (hostStoppedAfterFailure && OnRecoverAfterMigrationFailure is { } recover)
                {
                    recover(message);
                }
                else
                {
                    notificationStore.PushLocal(
                        title: message,
                        messageType: NotificationMessageType.Error,
                        durationMs: null);
                }
            });
        });
    }

    private void StartMigrationProgressLoop()
    {
        CancelMigrationProgressLoop();
        var cts = new CancellationTokenSource();
        _migrationProgressCts = cts;
        _ = RunMigrationProgressLoopAsync(cts);
    }

    private async Task RunMigrationProgressLoopAsync(CancellationTokenSource cts)
    {
        try
        {
            while (!cts.IsCancellationRequested)
            {
                await _delayAsync(TimeSpan.FromMilliseconds(100), cts.Token).ConfigureAwait(false);
                if (cts.IsCancellationRequested)
                {
                    break;
                }

                var shouldContinue = false;
                var tcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
                _dispatcher.TryEnqueue(() =>
                {
                    if (!cts.IsCancellationRequested && _isMigrating && _migrationProgress < 0.95)
                    {
                        _migrationProgress = Math.Min(0.95, _migrationProgress + 0.015);
                        ProgressChanged?.Invoke();
                        shouldContinue = _migrationProgress < 0.95;
                    }
                    tcs.TrySetResult(shouldContinue);
                });

                if (!await tcs.Task.ConfigureAwait(false))
                {
                    break;
                }
            }
        }
        catch (OperationCanceledException)
        {
            // Normal cancellation once migration completes or fails.
        }
    }

    private async Task CompleteMigrationAfterBriefDelayAsync()
    {
        try
        {
            await _delayAsync(TimeSpan.FromMilliseconds(350), CancellationToken.None).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
            // Proceed with relaunch.
        }

        _dispatcher.TryEnqueue(() =>
        {
            _isMigrating = false;
            _pendingMigrationPath = null;
            DialogStateChanged?.Invoke();
            StateChanged?.Invoke();
            OnRequestRelaunchAfterMigration?.Invoke();
        });
    }

    private void CancelMigrationProgressLoop()
    {
        if (_migrationProgressCts is not null)
        {
            try
            {
                _migrationProgressCts.Cancel();
            }
            catch
            {
                // Ignore cancellation races.
            }
            _migrationProgressCts.Dispose();
            _migrationProgressCts = null;
        }
    }

    // =========================================================================
    // Export
    // =========================================================================

    public void ToggleExportKind(PasteKind kind)
    {
        if (_isExporting)
        {
            return;
        }

        if (!_exportSelectedKinds.Remove(kind))
        {
            _exportSelectedKinds.Add(kind);
        }

        StateChanged?.Invoke();
    }

    public void SetExportTaggedOnly(bool value)
    {
        if (_isExporting || _exportTaggedOnly == value)
        {
            return;
        }

        _exportTaggedOnly = value;
        StateChanged?.Invoke();
    }

    public void SetExportSizeFilterEnabled(bool value)
    {
        if (_isExporting || _exportSizeFilterEnabled == value)
        {
            return;
        }

        _exportSizeFilterEnabled = value;
        StateChanged?.Invoke();
    }

    public void SetExportMaxFileSizeMib(int value)
    {
        if (_isExporting)
        {
            return;
        }

        _hasSyncedDefaultExportLimit = true;
        var clamped = Math.Clamp(value, 0, 100_000);
        if (_exportMaxFileSizeMib == clamped)
        {
            return;
        }

        _exportMaxFileSizeMib = clamped;
        StateChanged?.Invoke();
    }

    public void StartExport(string exportDir, NotificationStore notificationStore)
    {
        var host = _host;
        if (host is null || _isExporting || _exportSelectedKinds.Count == 0 || string.IsNullOrWhiteSpace(exportDir))
        {
            return;
        }

        _isExporting = true;
        _exportProgress = 0.0;
        StateChanged?.Invoke();
        ProgressChanged?.Invoke();

        var orderedKinds = ExportableKinds.Where(_exportSelectedKinds.Contains).ToArray();
        var request = new ExportRequest(
            Kinds: orderedKinds,
            OnlyTagged: _exportTaggedOnly,
            MaxFileSizeMib: _exportSizeFilterEnabled ? Math.Max(0, _exportMaxFileSizeMib) : null,
            ExportDir: exportDir);

        _activeExportListener?.Invalidate();
        var listener = new TransferProgressListenerBridge(_dispatcher, value =>
        {
            if (!_isExporting)
            {
                return;
            }
            _exportProgress = value;
            ProgressChanged?.Invoke();
        });
        _activeExportListener = listener;

        _ = Task.Run(() =>
        {
            string? errorMessage = null;
            try
            {
                _ = host.ExportPastes(request, listener);
            }
            catch (Exception ex)
            {
                errorMessage = DescribeError(ex);
            }

            _dispatcher.TryEnqueue(() =>
            {
                listener.Invalidate();
                if (ReferenceEquals(_activeExportListener, listener))
                {
                    _activeExportListener = null;
                }

                _isExporting = false;
                _exportProgress = 0.0;
                StateChanged?.Invoke();
                ProgressChanged?.Invoke();

                if (errorMessage is not null)
                {
                    notificationStore.PushLocal(
                        title: errorMessage,
                        messageType: NotificationMessageType.Error);
                }
            });
        });
    }

    // =========================================================================
    // Import (`PasteImportSelection`)
    // =========================================================================

    public void SelectImportFile(string path)
    {
        if (_isImporting || string.IsNullOrWhiteSpace(path))
        {
            return;
        }

        _selectedImportPath = path;
        _importOutcome = null;
        StateChanged?.Invoke();
    }

    public void ClearSelectedImportFile()
    {
        if (_isImporting || _selectedImportPath is null)
        {
            return;
        }

        _selectedImportPath = null;
        StateChanged?.Invoke();
    }

    public void DismissImportOutcome()
    {
        if (_importOutcome is null)
        {
            return;
        }

        _importOutcome = null;
        StateChanged?.Invoke();
    }

    public void StartImport(NotificationStore notificationStore)
    {
        var host = _host;
        var archivePath = _selectedImportPath;
        if (host is null || string.IsNullOrWhiteSpace(archivePath) || _isImporting)
        {
            return;
        }

        var generation = _attachGeneration;
        var fileName = Path.GetFileName(archivePath);
        if (string.IsNullOrEmpty(fileName))
        {
            fileName = archivePath;
        }

        _isImporting = true;
        _importProgress = 0.0;
        _importOutcome = null;
        StateChanged?.Invoke();
        ProgressChanged?.Invoke();

        _activeImportListener?.Invalidate();
        var listener = new TransferProgressListenerBridge(_dispatcher, value =>
        {
            if (!_isImporting)
            {
                return;
            }
            _importProgress = value;
            ProgressChanged?.Invoke();
        });
        _activeImportListener = listener;

        _ = Task.Run(() =>
        {
            ImportResult? result = null;
            string? errorMessage = null;
            try
            {
                result = host.ImportPastes(archivePath, listener);
            }
            catch (Exception ex)
            {
                errorMessage = DescribeError(ex);
            }

            _dispatcher.TryEnqueue(() =>
            {
                listener.Invalidate();
                if (ReferenceEquals(_activeImportListener, listener))
                {
                    _activeImportListener = null;
                }

                _isImporting = false;
                _importProgress = 0.0;
                _selectedImportPath = null;

                if (result is not null)
                {
                    _importOutcome = new ImportOutcomeModel(fileName, result);
                    StateChanged?.Invoke();
                    ProgressChanged?.Invoke();
                    if (_attachGeneration == generation)
                    {
                        RefreshStatistics();
                    }
                }
                else
                {
                    var message = errorMessage ?? "Import failed";
                    _importOutcome = new ImportOutcomeModel(fileName, new ImportResult.Failed(message));
                    StateChanged?.Invoke();
                    ProgressChanged?.Invoke();
                    notificationStore.PushLocal(
                        title: message,
                        messageType: NotificationMessageType.Error);
                }
            });
        });
    }

    // =========================================================================
    // Helpers
    // =========================================================================

    public static bool IsSupportedImportArchivePath(string? path) =>
        !string.IsNullOrWhiteSpace(path)
        && CrosspasteFfiMethods.IsSupportedImportArchivePath(path);

    public static string LabelKeyForKind(PasteKind kind) => kind switch
    {
        PasteKind.Text => "text",
        PasteKind.Url => "link",
        PasteKind.Html => "html",
        PasteKind.Rtf => "rtf",
        PasteKind.Image => "image",
        PasteKind.File => "file",
        PasteKind.Color => "color",
        _ => "text",
    };

    public static CleanTimeOptionViewModel[] LoadCleanTimeOptions()
    {
        try
        {
            return CrosspasteFfiMethods.CleanTimeOptions();
        }
        catch (DllNotFoundException)
        {
            return (CleanTimeOptionViewModel[])FallbackCleanTimeOptions.Clone();
        }
    }

    public static TextRetentionOptionViewModel[] LoadTextRetentionOptions()
    {
        try
        {
            return CrosspasteFfiMethods.TextRetentionOptions();
        }
        catch (DllNotFoundException)
        {
            return (TextRetentionOptionViewModel[])FallbackTextRetentionOptions.Clone();
        }
    }

    public static TextRetentionOptionViewModel[] LoadTextRetentionOptionsForSelection(int selectedMinutes)
    {
        try
        {
            return CrosspasteFfiMethods.TextRetentionOptionsForSelection(selectedMinutes);
        }
        catch (DllNotFoundException)
        {
            var clamped = Math.Clamp(selectedMinutes, 0, 525_600);
            var list = new List<TextRetentionOptionViewModel>(FallbackTextRetentionOptions);
            if (clamped > 0 && !list.Any(o => o.Minutes == clamped))
            {
                var custom = clamped switch
                {
                    var m when m % 525_600 == 0 => new TextRetentionOptionViewModel(m, m / 525_600, "year"),
                    var m when m % 43_200 == 0 => new TextRetentionOptionViewModel(m, m / 43_200, "month"),
                    var m when m % 10_080 == 0 => new TextRetentionOptionViewModel(m, m / 10_080, "week"),
                    var m when m % 1_440 == 0 => new TextRetentionOptionViewModel(m, m / 1_440, "day"),
                    var m when m % 60 == 0 => new TextRetentionOptionViewModel(m, m / 60, "hour"),
                    var m => new TextRetentionOptionViewModel(m, m, "minute"),
                };
                var insertIdx = list.FindIndex(o => o.Minutes > clamped);
                if (insertIdx < 0)
                {
                    list.Add(custom);
                }
                else
                {
                    list.Insert(insertIdx, custom);
                }
            }
            return list.ToArray();
        }
    }

    public static string FormatStorageBytes(long bytes)
    {
        try
        {
            return CrosspasteFfiMethods.FormatStorageBytes(bytes);
        }
        catch (DllNotFoundException)
        {
            return FormatBytesFallback(bytes);
        }
    }

    public static string FormatFileSize(string filePath)
    {
        long bytes = 0;
        try
        {
            var info = new FileInfo(filePath);
            if (info.Exists)
            {
                bytes = info.Length;
            }
        }
        catch
        {
            bytes = 0;
        }

        return FormatStorageBytes(bytes);
    }

    /// <summary>
    /// Managed fallback matching Rust <c>crosspaste_core::file_utils::format_bytes</c> and Kotlin
    /// <c>FileUtils.formatBytes</c> (truncating to one decimal place, stripping trailing <c>.0</c>).
    /// </summary>
    public static string FormatBytesFallback(long bytes)
    {
        if (bytes <= 0)
        {
            return "0 B";
        }

        string[] units = ["B", "KB", "MB", "GB", "TB"];
        var value = (double)bytes;
        var unitIndex = 0;
        while (value >= 1024.0 && unitIndex < units.Length - 1)
        {
            value /= 1024.0;
            unitIndex++;
        }

        if (unitIndex == 0)
        {
            return $"{bytes} B";
        }

        var truncatedTenths = Math.Floor(value * 10.0) / 10.0;
        var isWhole = Math.Abs(truncatedTenths - Math.Floor(truncatedTenths)) < 1e-9;
        return isWhole
            ? $"{(long)Math.Floor(truncatedTenths)} {units[unitIndex]}"
            : string.Create(System.Globalization.CultureInfo.InvariantCulture, $"{truncatedTenths:0.0} {units[unitIndex]}");
    }

    internal static string TranslateOrRaw(string keyOrMessage, LocaleStore localeStore)
    {
        var translated = localeStore.T(keyOrMessage);
        if (string.Equals(translated, keyOrMessage, StringComparison.Ordinal)
            || string.Equals(translated, $"[{keyOrMessage}]", StringComparison.Ordinal))
        {
            return keyOrMessage;
        }

        return translated;
    }

    private static string DescribeError(Exception error) => error switch
    {
        CrossPasteException cpError => FfiErrorFormatter.Describe(cpError),
        _ => error.Message,
    };

    public void Dispose()
    {
        Detach();
    }
}
