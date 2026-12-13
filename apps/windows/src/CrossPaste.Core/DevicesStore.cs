using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Modal dialogs presented over the Main Window for device actions (1:1 with Kotlin dialogs).
/// </summary>
public abstract record DevicesDialog
{
    public sealed record CurrentDevice : DevicesDialog;
    public sealed record AddDevice : DevicesDialog;
    public sealed record EditNote(PairedDeviceViewModel Device) : DevicesDialog;
    public sealed record RemoveDevice(PairedDeviceViewModel Device) : DevicesDialog;
}

/// <summary>
/// Pure ownership rules for modal dialogs so async manual-add completions clear only the exact
/// logical dialog instance that started the request—even if a Pairing v3 verification dialog
/// temporarily overlaid it before the FFI call returned.
/// </summary>
public static class DevicesModalLogic
{
    public static bool ShouldClearActiveDialogOnAddSuccess(
        DevicesDialog? currentActiveDialog,
        DevicesDialog ownerDialog,
        AddDeviceOutcome? outcome) =>
        outcome == AddDeviceOutcome.Added && ReferenceEquals(currentActiveDialog, ownerDialog);
}

/// <summary>
/// Exact metrics matching Kotlin <c>TokenView.kt</c> and <c>DesktopAppSize.kt</c>.
/// </summary>
public static class TokenViewMetrics
{
    public const double CardWidth = 320.0;
    public const double CardCornerRadius = 16.0;
    public const double DigitBoxWidth = 36.0;
    public const double DigitBoxHeight = 48.0;
    public const double DigitBoxCornerRadius = 12.0;
    public const double DigitBoxSpacing = 14.0;
    public const double ProgressBarWidthRatio = 0.9;
    public const double ProgressBarHeight = 6.0;
    public const double TopHeaderOffset = 12.0;
    public const double ShadowBleedingPadding = 28.0;
}

/// <summary>
/// Exact sizing and countdown helpers matching Kotlin <c>PairingCodeContentView.kt</c> and
/// <c>DesktopQRCodeImage.kt</c>.
/// </summary>
public static class PairingCodeMetrics
{
    public const int QrBitmapSize = 512;
    public const int QrQuietZoneModules = 4;
    public const double QrWidthRatio = 0.65;
    public const double QrMinDisplaySize = 120.0;
    public const double QrMaxDisplaySize = 320.0;
    public const long QrLifetimeSeconds = 30;

    public static double QrDisplaySize(double availableWidth)
    {
        return Math.Clamp(availableWidth * QrWidthRatio, QrMinDisplaySize, QrMaxDisplaySize);
    }

    /// <summary>
    /// Whole seconds remaining before the current QR payload expires, clamped to <c>0..30</c>.
    /// Returns <c>30</c> while loading (<c>expiresAt &lt;= 0</c>) so the countdown never flashes <c>0</c>.
    /// </summary>
    public static long QrSecondsRemaining(long expiresAt, long nowEpochMillis)
    {
        if (expiresAt <= 0)
        {
            return QrLifetimeSeconds;
        }

        var remaining = PairingTokenCardLogic.SecondsUntil(expiresAt, nowEpochMillis);
        return Math.Min(QrLifetimeSeconds, remaining);
    }
}

/// <summary>
/// Pure 1:1 helper logic ported from Kotlin <c>PairingV3TokenCards.kt</c>.
/// </summary>
public static class PairingTokenCardLogic
{
    /// <summary>Default PIN lifetime in seconds (Kotlin <c>PairingV3.DEFAULT_PIN_LIFETIME = 30.seconds</c>).</summary>
    public const double DefaultPinLifetimeSeconds = 30.0;

    /// <summary>Default acceptance window renewal interval in seconds (2.5 minutes).</summary>
    public const int AcceptanceWindowRenewIntervalSeconds = 150;

    public static IReadOnlyList<PairingSessionViewModel> AcceptorSessions(
        IEnumerable<PairingSessionViewModel> sessions) =>
        sessions.Where(static s => s.Role == PairingRole.Acceptor).ToArray();

    /// <summary>
    /// <see cref="PairingSessionState.Trusted"/> and <see cref="PairingSessionState.Cancelled"/>
    /// auto-close their own card.
    /// </summary>
    public static bool IsSelfDismissing(PairingSessionState state) =>
        state is PairingSessionState.Trusted or PairingSessionState.Cancelled;

    /// <summary>
    /// Sessions that need a visible token card on the acceptor side.
    /// Self-dismissing states auto-close; <see cref="PairingSessionState.Rejected"/> is hidden without
    /// being dismissed so the initiator's next request still receives <c>PAIRING_REJECTED</c>.
    /// </summary>
    public static IReadOnlyList<PairingSessionViewModel> VisibleTokenCardSessions(
        IEnumerable<PairingSessionViewModel> sessions) =>
        AcceptorSessions(sessions)
            .Where(static s => !IsSelfDismissing(s.State) && s.State != PairingSessionState.Rejected)
            .ToArray();

    public static IReadOnlyList<string> SelfDismissingSessionIds(
        IEnumerable<PairingSessionViewModel> sessions) =>
        AcceptorSessions(sessions)
            .Where(static s => IsSelfDismissing(s.State))
            .Select(static s => s.SessionId)
            .ToArray();

    /// <summary>Rounded-up whole seconds remaining before <paramref name="expiresAt"/> (epoch millis), clamped at 0.</summary>
    public static long SecondsUntil(long expiresAt, long nowEpochMillis)
    {
        var diff = expiresAt - nowEpochMillis;
        if (diff <= 0)
        {
            return 0;
        }

        return (long)Math.Ceiling(diff / 1000.0);
    }

    /// <summary>Draining progress bar fraction in <c>[0, 1]</c>.</summary>
    public static double PinProgress(
        long secondsRemaining,
        double lifetimeSeconds = DefaultPinLifetimeSeconds)
    {
        if (lifetimeSeconds <= 0)
        {
            return 0.0;
        }

        return Math.Clamp(secondsRemaining / lifetimeSeconds, 0.0, 1.0);
    }
}

/// <summary>
/// Input sanitization and validation helpers matching Kotlin <c>AddDeviceDialog.kt</c>,
/// <c>PortTextField.kt</c>, and <c>TokenInputRow.kt</c>.
/// </summary>
public static class DevicesInputValidation
{
    public const int MinPort = 1;
    public const int MaxPort = 65535;
    public const int PinLength = 6;

    public static string FormatIpInput(string? raw)
    {
        if (string.IsNullOrEmpty(raw))
        {
            return string.Empty;
        }

        var buffer = new char[Math.Min(15, raw.Length)];
        var count = 0;
        foreach (var ch in raw)
        {
            if (count >= 15)
            {
                break;
            }

            if ((ch >= '0' && ch <= '9') || ch == '.')
            {
                buffer[count++] = ch;
            }
        }

        return new string(buffer, 0, count);
    }

    public static bool IsValidIpv4(string? raw)
    {
        if (string.IsNullOrWhiteSpace(raw))
        {
            return false;
        }

        var parts = raw.Trim().Split('.');
        if (parts.Length != 4)
        {
            return false;
        }

        foreach (var part in parts)
        {
            if (part.Length == 0 || part.Length > 3)
            {
                return false;
            }

            // Match Rust std::net::Ipv4Addr::from_str which strictly rejects leading zeros.
            if (part.Length > 1 && part[0] == '0')
            {
                return false;
            }

            foreach (var ch in part)
            {
                if (ch < '0' || ch > '9')
                {
                    return false;
                }
            }

            if (!int.TryParse(part, out var value) || value < 0 || value > 255)
            {
                return false;
            }
        }

        return true;
    }

    /// <summary>
    /// Filters non-digit characters and limits length to 5 digits without rewriting out-of-range
    /// numbers into a different valid port; callers validate via <see cref="ParseValidPort"/>.
    /// </summary>
    public static string SanitizePortInput(string? raw)
    {
        if (string.IsNullOrEmpty(raw))
        {
            return string.Empty;
        }

        var buffer = new char[Math.Min(5, raw.Length)];
        var count = 0;
        foreach (var ch in raw)
        {
            if (count >= 5)
            {
                break;
            }

            if (ch >= '0' && ch <= '9')
            {
                buffer[count++] = ch;
            }
        }

        return new string(buffer, 0, count);
    }

    public static ushort? ParseValidPort(string? raw)
    {
        if (string.IsNullOrWhiteSpace(raw))
        {
            return null;
        }

        return ushort.TryParse(raw.Trim(), out var port) && port > 0 ? port : null;
    }

    public static string SanitizePinInput(string? raw)
    {
        if (string.IsNullOrEmpty(raw))
        {
            return string.Empty;
        }

        var buffer = new char[Math.Min(PinLength, raw.Length)];
        var count = 0;
        foreach (var ch in raw)
        {
            if (count >= PinLength)
            {
                break;
            }

            if (ch >= '0' && ch <= '9')
            {
                buffer[count++] = ch;
            }
        }

        return new string(buffer, 0, count);
    }
}

public static class PairingExtensions
{
    public static bool IsTerminal(this PairingSessionState state) => state switch
    {
        PairingSessionState.Trusted
            or PairingSessionState.Rejected
            or PairingSessionState.Cancelled
            or PairingSessionState.Expired
            or PairingSessionState.Failed => true,
        _ => false,
    };

    public static string CopyKey(this PairingSessionState state) => state switch
    {
        PairingSessionState.IntentReceived or PairingSessionState.PinAvailable => "pairing_v3_waiting",
        PairingSessionState.PakeNegotiating => "pairing_v3_negotiating",
        PairingSessionState.PeerConfirmed or PairingSessionState.Committing => "pairing_v3_confirming",
        PairingSessionState.Trusted => "pairing_v3_trusted",
        PairingSessionState.Rejected => "pairing_v3_rejected",
        PairingSessionState.Cancelled => "pairing_v3_cancelled",
        PairingSessionState.Expired => "pairing_v3_session_expired",
        PairingSessionState.Failed => "pairing_v3_failed",
        _ => "pairing_v3_failed",
    };

    public static string CopyKey(this PairingV3UiError error) => error switch
    {
        PairingV3UiError.PinExpired => "pairing_v3_pin_expired",
        PairingV3UiError.IncorrectPin => "pairing_v3_incorrect_pin",
        PairingV3UiError.NetworkFailure => "pairing_v3_network_failure",
        PairingV3UiError.NotAccepting => "pairing_v3_not_accepting",
        PairingV3UiError.Rejected => "pairing_v3_rejected",
        PairingV3UiError.Cancelled => "pairing_v3_cancelled",
        PairingV3UiError.SessionExpired => "pairing_v3_session_expired",
        PairingV3UiError.RateLimited => "pairing_v3_rate_limited",
        PairingV3UiError.CapacityExceeded => "pairing_v3_capacity_exceeded",
        PairingV3UiError.Unsupported => "pairing_v3_unsupported",
        PairingV3UiError.IdentityInvalid => "pairing_v3_identity_invalid",
        PairingV3UiError.Failed => "pairing_v3_failed",
        _ => "pairing_v3_failed",
    };
}

/// <summary>
/// Shared observable devices &amp; Pairing v3 store backed by Rust <see cref="ICrossPasteHost"/>,
/// mirroring macOS <c>DevicesStore.swift</c> and Kotlin <c>DesktopDeviceScope.kt</c>.
/// </summary>
public sealed class DevicesStore : IDisposable
{
    private readonly IUiDispatcher _dispatcher;
    private readonly TimeSpan _acceptanceRenewInterval;
    private readonly object _queueLock = new();

    private ICrossPasteHost? _host;
    private IDevicesSubscriptionHandle? _subscription;
    private DevicesListenerBridge? _listenerBridge;
    private DevicesSnapshot _snapshot;
    private DevicesDialog? _activeDialog;
    private bool _offlineExpanded;
    private ulong _appliedRevision;
    private ulong _lastShowPairingCodeSeq;
    private bool _hasObservedInitialSnapshot;
    private HashSet<string> _knownVisibleAcceptorSessionIds = new(StringComparer.Ordinal);
    private HashSet<string> _dismissingSessionIds = new(StringComparer.Ordinal);

    private bool _desiredLocalPairingAcceptanceActive;
    private bool _appliedLocalPairingAcceptanceActive;
    private CancellationTokenSource? _localPairingRenewCts;
    private Task _acceptanceWindowQueueTask = Task.CompletedTask;

    private bool _desiredPairingQrActive;
    private bool _appliedPairingQrActive;
    private Task _qrCommandQueueTask = Task.CompletedTask;
    private readonly Dictionary<(string DeviceId, string Permission), Task> _permissionQueueTasks = new();

    public DevicesStore(
        IUiDispatcher dispatcher,
        DevicesSnapshot? initialSnapshot = null,
        TimeSpan? acceptanceRenewInterval = null)
    {
        _dispatcher = dispatcher;
        _snapshot = initialSnapshot ?? DefaultSnapshot();
        _lastShowPairingCodeSeq = _snapshot.ShowPairingCodeSeq;
        _acceptanceRenewInterval = acceptanceRenewInterval
            ?? TimeSpan.FromSeconds(PairingTokenCardLogic.AcceptanceWindowRenewIntervalSeconds);
    }

    public event Action<DevicesSnapshot>? DevicesChanged;
    public event Action<DevicesDialog?>? ActiveDialogChanged;

    /// <summary>
    /// Invoked when a remote device requests <c>/sync/showPairingCode</c> or starts a new incoming
    /// acceptor pairing session so the host app can bring the Main Window forward (mirrors Kotlin
    /// <c>DesktopAppTokenService.preShowPairingCode</c>).
    /// </summary>
    public event Action? RequestShowMainWindow;

    public DevicesSnapshot Snapshot => _snapshot;
    public bool IsAttached => _host is not null;

    public DevicesDialog? ActiveDialog
    {
        get => _activeDialog;
        set
        {
            if (!ReferenceEquals(_activeDialog, value))
            {
                _activeDialog = value;
                ActiveDialogChanged?.Invoke(value);
            }
        }
    }

    public bool OfflineExpanded
    {
        get => _offlineExpanded;
        set => _offlineExpanded = value;
    }

    public static DevicesSnapshot DefaultSnapshot(string appVersion = "3.0.0") => new(
        Revision: 0,
        LocalDevice: new LocalDeviceViewModel(
            AppInstanceId: string.Empty,
            DeviceName: Environment.MachineName,
            UserName: Environment.UserName,
            AppVersion: appVersion,
            DeviceId: string.Empty,
            PlatformKind: DevicePlatformKind.Windows,
            PlatformDisplayName: "Windows",
            PlatformVersion: Environment.OSVersion.Version.ToString(),
            Arch: System.Runtime.InteropServices.RuntimeInformation.OSArchitecture.ToString().ToLowerInvariant(),
            Port: 0),
        OnlineDevices: Array.Empty<PairedDeviceViewModel>(),
        OfflineDevices: Array.Empty<PairedDeviceViewModel>(),
        NearbyDevices: Array.Empty<NearbyDeviceViewModel>(),
        BlockedDevices: Array.Empty<NearbyDeviceViewModel>(),
        SearchingNearby: false,
        UnverifiedDevice: null,
        PairingSessions: Array.Empty<PairingSessionViewModel>(),
        AcceptanceOpenUntil: 0,
        AcceptanceLocked: false,
        ShowPairingCodeSeq: 0,
        QrCodePayload: null,
        QrCodeExpiresAt: 0);

    public void Attach(ICrossPasteHost host)
    {
        Detach();
        _host = host;
        _appliedRevision = 0;
        _hasObservedInitialSnapshot = false;
        _knownVisibleAcceptorSessionIds = new HashSet<string>(StringComparer.Ordinal);
        _dismissingSessionIds = new HashSet<string>(StringComparer.Ordinal);

        try
        {
            ApplySnapshot(host.CurrentDevices());
        }
        catch
        {
            // Keep default snapshot if host is still initializing or shutting down.
        }

        var bridge = new DevicesListenerBridge(_dispatcher, ApplySnapshot);
        _listenerBridge = bridge;
        try
        {
            _subscription = host.SubscribeDevices(bridge);
        }
        catch
        {
            // Keep current snapshot if live subscription fails.
        }

        SyncLocalPairingAcceptanceWithHost();
        SyncPairingQrWithHost();
    }

    public void Detach()
    {
        _listenerBridge?.Invalidate();
        _listenerBridge = null;

        if (_subscription is not null)
        {
            try
            {
                _subscription.Cancel();
            }
            catch
            {
                // Best-effort cancellation during teardown.
            }

            if (_subscription is IDisposable disposable)
            {
                disposable.Dispose();
            }

            _subscription = null;
        }

        CancelRenewTimer();
        _appliedLocalPairingAcceptanceActive = false;
        _appliedPairingQrActive = false;
        _host = null;
        _hasObservedInitialSnapshot = false;
        _knownVisibleAcceptorSessionIds.Clear();
        _dismissingSessionIds.Clear();
    }

    private void ApplySnapshot(DevicesSnapshot next)
    {
        if (next.Revision < _appliedRevision)
        {
            return;
        }

        _appliedRevision = next.Revision;
        _snapshot = next;

        var visibleAcceptorIds = new HashSet<string>(
            PairingTokenCardLogic.VisibleTokenCardSessions(next.PairingSessions).Select(static s => s.SessionId),
            StringComparer.Ordinal);
        var currentSessionIds = new HashSet<string>(
            next.PairingSessions.Select(static s => s.SessionId),
            StringComparer.Ordinal);
        _dismissingSessionIds.IntersectWith(currentSessionIds);

        var shouldBringMainWindowForward = false;
        if (!_hasObservedInitialSnapshot)
        {
            _hasObservedInitialSnapshot = true;
            _lastShowPairingCodeSeq = next.ShowPairingCodeSeq;
            if (visibleAcceptorIds.Count > 0)
            {
                shouldBringMainWindowForward = true;
            }
        }
        else
        {
            if (next.ShowPairingCodeSeq != _lastShowPairingCodeSeq)
            {
                _lastShowPairingCodeSeq = next.ShowPairingCodeSeq;
                shouldBringMainWindowForward = true;
            }

            if (visibleAcceptorIds.Any(id => !_knownVisibleAcceptorSessionIds.Contains(id)))
            {
                shouldBringMainWindowForward = true;
            }
        }

        _knownVisibleAcceptorSessionIds = visibleAcceptorIds;

        DevicesChanged?.Invoke(next);

        if (shouldBringMainWindowForward)
        {
            RequestShowMainWindow?.Invoke();
        }

        // Mirrors Kotlin `PairingV3SelfDismissEffect`: auto-dismiss `TRUSTED` and `CANCELLED`
        // acceptor sessions even when the main window or token popup is not mounted.
        var activeHost = _host;
        if (activeHost is not null)
        {
            foreach (var sessionId in PairingTokenCardLogic.SelfDismissingSessionIds(next.PairingSessions))
            {
                if (_dismissingSessionIds.Add(sessionId))
                {
                    var idToDismiss = sessionId;
                    _ = Task.Run(() =>
                    {
                        try
                        {
                            _ = activeHost.PairingV3Dismiss(idToDismiss);
                        }
                        catch
                        {
                            // Best-effort auto-dismiss.
                        }
                    });
                }
            }
        }
    }

    public PairedDeviceViewModel? PairedDevice(string appInstanceId)
    {
        foreach (var d in _snapshot.OnlineDevices)
        {
            if (string.Equals(d.AppInstanceId, appInstanceId, StringComparison.Ordinal))
            {
                return d;
            }
        }

        foreach (var d in _snapshot.OfflineDevices)
        {
            if (string.Equals(d.AppInstanceId, appInstanceId, StringComparison.Ordinal))
            {
                return d;
            }
        }

        return null;
    }

    public NearbyDeviceViewModel? NearbyDevice(string appInstanceId)
    {
        foreach (var d in _snapshot.NearbyDevices)
        {
            if (string.Equals(d.AppInstanceId, appInstanceId, StringComparison.Ordinal))
            {
                return d;
            }
        }

        return null;
    }

    public PairingSessionViewModel? LatestInitiatorSession(string appInstanceId)
    {
        PairingSessionViewModel? latest = null;
        foreach (var s in _snapshot.PairingSessions)
        {
            if (s.Role == PairingRole.Initiator
                && string.Equals(s.PeerAppInstanceId, appInstanceId, StringComparison.Ordinal)
                && (latest is null || s.CreatedAt > latest.CreatedAt))
            {
                latest = s;
            }
        }

        return latest;
    }

    public PairingSessionViewModel? LatestActiveInitiatorSession(string appInstanceId)
    {
        PairingSessionViewModel? latest = null;
        foreach (var s in _snapshot.PairingSessions)
        {
            if (s.Role == PairingRole.Initiator
                && string.Equals(s.PeerAppInstanceId, appInstanceId, StringComparison.Ordinal)
                && !s.State.IsTerminal()
                && (latest is null || s.CreatedAt > latest.CreatedAt))
            {
                latest = s;
            }
        }

        return latest;
    }

    // =========================================================================
    // Device Actions
    // =========================================================================

    public void RefreshAllDevices()
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        _ = Task.Run(() =>
        {
            try
            {
                host.RefreshAllDevices();
            }
            catch
            {
                // Ignore transient host errors.
            }
        });
    }

    public Task RefreshDeviceAsync(string appInstanceId)
    {
        var host = _host;
        if (host is null)
        {
            return Task.CompletedTask;
        }

        return Task.Run(() =>
        {
            try
            {
                host.RefreshDevice(appInstanceId);
            }
            catch
            {
                // Ignore transient host errors.
            }
        });
    }

    public void RefreshNearbyDevices()
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        _ = Task.Run(() =>
        {
            try
            {
                host.RefreshNearbyDevices();
            }
            catch
            {
                // Ignore transient host errors.
            }
        });
    }

    public void PairNearbyDevice(string appInstanceId)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        _ = Task.Run(() =>
        {
            try
            {
                host.PairNearbyDevice(appInstanceId);
            }
            catch
            {
                // Ignore transient host errors.
            }
        });
    }

    public void BlockNearbyDevice(string appInstanceId)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        _ = Task.Run(() =>
        {
            try
            {
                host.BlockNearbyDevice(appInstanceId);
            }
            catch
            {
                // Ignore transient host errors.
            }
        });
    }

    public void UnblockDevice(string appInstanceId)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        _ = Task.Run(() =>
        {
            try
            {
                _ = host.UnblockDevice(appInstanceId);
            }
            catch
            {
                // Ignore transient host errors.
            }
        });
    }

    public Task<AddDeviceOutcome?> AddDeviceManuallyAsync(string ip, ushort port)
    {
        var host = _host;
        if (host is null)
        {
            return Task.FromResult<AddDeviceOutcome?>(null);
        }

        return Task.Run<AddDeviceOutcome?>(() =>
        {
            try
            {
                return host.AddDeviceManually(ip, port);
            }
            catch
            {
                return null;
            }
        });
    }

    public void UpdateNoteName(string appInstanceId, string noteName)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        _ = Task.Run(() =>
        {
            try
            {
                host.UpdateDeviceNoteName(appInstanceId, noteName);
            }
            catch
            {
                // Ignore transient host errors.
            }
        });
    }

    public void UpdateAllowSend(string appInstanceId, bool allowSend)
    {
        EnqueuePermissionCommand(
            appInstanceId,
            "allow_send",
            host => host.UpdateDeviceAllowSend(appInstanceId, allowSend));
    }

    public void UpdateAllowReceive(string appInstanceId, bool allowReceive)
    {
        EnqueuePermissionCommand(
            appInstanceId,
            "allow_receive",
            host => host.UpdateDeviceAllowReceive(appInstanceId, allowReceive));
    }

    private void EnqueuePermissionCommand(
        string appInstanceId,
        string permissionKey,
        Action<ICrossPasteHost> operation)
    {
        var activeHost = _host;
        if (activeHost is null)
        {
            return;
        }

        var key = (appInstanceId, permissionKey);
        lock (_queueLock)
        {
            var previous = _permissionQueueTasks.TryGetValue(key, out var existing)
                ? existing
                : Task.CompletedTask;
            _permissionQueueTasks[key] = Task.Run(async () =>
            {
                try
                {
                    await previous.ConfigureAwait(false);
                }
                catch
                {
                    // Never break the FIFO queue chain.
                }

                try
                {
                    operation(activeHost);
                }
                catch
                {
                    // Ignore transient host errors.
                }
            });
        }
    }

    public void RemoveDevice(string appInstanceId)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        _ = Task.Run(() =>
        {
            try
            {
                host.RemoveDevice(appInstanceId);
            }
            catch
            {
                // Ignore transient host errors.
            }
        });
    }

    public void ToVerifyDevice(string appInstanceId)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        _ = Task.Run(() =>
        {
            try
            {
                host.ToVerifyDevice(appInstanceId);
            }
            catch
            {
                // Ignore transient host errors.
            }
        });
    }

    public void IgnoreVerifyDevice(string appInstanceId)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        _ = Task.Run(() =>
        {
            try
            {
                host.IgnoreVerifyDevice(appInstanceId);
            }
            catch
            {
                // Ignore transient host errors.
            }
        });
    }

    // =========================================================================
    // Pairing v3 Actions
    // =========================================================================

    public Task<PairingV3UiResult> PairingV3StartAsync(string peerAppInstanceId)
    {
        var host = _host;
        if (host is null)
        {
            return Task.FromResult<PairingV3UiResult>(
                new PairingV3UiResult.Error(PairingV3UiError.Failed, PairingV3Recovery.None));
        }

        return Task.Run<PairingV3UiResult>(() =>
        {
            try
            {
                return host.PairingV3Start(peerAppInstanceId);
            }
            catch
            {
                return new PairingV3UiResult.Error(PairingV3UiError.Failed, PairingV3Recovery.None);
            }
        });
    }

    public Task<PairingV3UiResult> PairingV3SubmitPinAsync(string sessionId, string pin)
    {
        var host = _host;
        if (host is null)
        {
            return Task.FromResult<PairingV3UiResult>(
                new PairingV3UiResult.Error(PairingV3UiError.Failed, PairingV3Recovery.None));
        }

        return Task.Run<PairingV3UiResult>(() =>
        {
            try
            {
                return host.PairingV3SubmitPin(sessionId, pin);
            }
            catch
            {
                return new PairingV3UiResult.Error(PairingV3UiError.Failed, PairingV3Recovery.None);
            }
        });
    }

    public Task<PairingV3UiResult> PairingV3RecoverAsync(string sessionId)
    {
        var host = _host;
        if (host is null)
        {
            return Task.FromResult<PairingV3UiResult>(
                new PairingV3UiResult.Error(PairingV3UiError.Failed, PairingV3Recovery.None));
        }

        return Task.Run<PairingV3UiResult>(() =>
        {
            try
            {
                return host.PairingV3Recover(sessionId);
            }
            catch
            {
                return new PairingV3UiResult.Error(PairingV3UiError.Failed, PairingV3Recovery.None);
            }
        });
    }

    public Task<PairingV3UiResult> PairingV3RestartAsync(string sessionId, string peerAppInstanceId)
    {
        var host = _host;
        if (host is null)
        {
            return Task.FromResult<PairingV3UiResult>(
                new PairingV3UiResult.Error(PairingV3UiError.Failed, PairingV3Recovery.None));
        }

        return Task.Run<PairingV3UiResult>(() =>
        {
            try
            {
                return host.PairingV3Restart(sessionId, peerAppInstanceId);
            }
            catch
            {
                return new PairingV3UiResult.Error(PairingV3UiError.Failed, PairingV3Recovery.None);
            }
        });
    }

    public Task<bool> PairingV3CancelAsync(string sessionId)
    {
        var host = _host;
        if (host is null)
        {
            return Task.FromResult(false);
        }

        return Task.Run(() =>
        {
            try
            {
                return host.PairingV3Cancel(sessionId);
            }
            catch
            {
                return false;
            }
        });
    }

    public void PairingV3CancelDetached(string sessionId)
    {
        var host = _host;
        if (host is null)
        {
            return;
        }

        _ = Task.Run(() =>
        {
            try
            {
                _ = host.PairingV3Cancel(sessionId);
            }
            catch
            {
                // Best-effort cancel.
            }
        });
    }

    public Task<bool> PairingV3RejectAsync(string sessionId)
    {
        var host = _host;
        if (host is null)
        {
            return Task.FromResult(false);
        }

        return Task.Run(() =>
        {
            try
            {
                return host.PairingV3Reject(sessionId);
            }
            catch
            {
                return false;
            }
        });
    }

    public Task<bool> PairingV3DismissAsync(string sessionId)
    {
        var host = _host;
        if (host is null)
        {
            return Task.FromResult(false);
        }

        return Task.Run(() =>
        {
            try
            {
                return host.PairingV3Dismiss(sessionId);
            }
            catch
            {
                return false;
            }
        });
    }

    // =========================================================================
    // Local Pairing Acceptance Window & QR Token Rotation (FIFO Serialized)
    // =========================================================================

    /// <summary>
    /// Idempotently activates or deactivates the local Pairing v3 acceptance window and its
    /// periodic renewal loop. All host calls (<c>open</c>, <c>renew</c>, <c>close</c>) are
    /// serialized in FIFO order so a delayed <c>close</c> from a previous visit can never
    /// overwrite a newer <c>open</c>. Preserved across late <see cref="Attach"/>.
    /// </summary>
    public void SetLocalPairingAcceptanceActive(bool active)
    {
        _desiredLocalPairingAcceptanceActive = active;
        SyncLocalPairingAcceptanceWithHost();
    }

    private void SyncLocalPairingAcceptanceWithHost()
    {
        if (_host is null)
        {
            CancelRenewTimer();
            _appliedLocalPairingAcceptanceActive = false;
            return;
        }

        var target = _desiredLocalPairingAcceptanceActive;
        if (target == _appliedLocalPairingAcceptanceActive)
        {
            return;
        }

        _appliedLocalPairingAcceptanceActive = target;
        CancelRenewTimer();

        if (target)
        {
            OpenPairingAcceptanceWindow();
            var cts = new CancellationTokenSource();
            _localPairingRenewCts = cts;
            _ = RunAcceptanceRenewLoopAsync(cts.Token);
        }
        else
        {
            ClosePairingAcceptanceWindow();
        }
    }

    private async Task RunAcceptanceRenewLoopAsync(CancellationToken token)
    {
        try
        {
            while (!token.IsCancellationRequested)
            {
                await Task.Delay(_acceptanceRenewInterval, token).ConfigureAwait(false);
                if (token.IsCancellationRequested)
                {
                    break;
                }

                _dispatcher.TryEnqueue(() =>
                {
                    if (!token.IsCancellationRequested && _appliedLocalPairingAcceptanceActive)
                    {
                        RenewPairingAcceptanceWindow();
                    }
                });
            }
        }
        catch (OperationCanceledException)
        {
            // Expected on cancellation.
        }
    }

    private void CancelRenewTimer()
    {
        if (_localPairingRenewCts is not null)
        {
            try
            {
                _localPairingRenewCts.Cancel();
            }
            catch
            {
                // Ignore cancel races.
            }

            _localPairingRenewCts.Dispose();
            _localPairingRenewCts = null;
        }
    }

    public void OpenPairingAcceptanceWindow()
    {
        EnqueueAcceptanceWindowCommand(static host => host.PairingV3OpenAcceptanceWindow());
    }

    public void RenewPairingAcceptanceWindow()
    {
        EnqueueAcceptanceWindowCommand(static host => host.PairingV3RenewAcceptanceWindow());
    }

    public void ClosePairingAcceptanceWindow()
    {
        EnqueueAcceptanceWindowCommand(static host => host.PairingV3CloseAcceptanceWindow());
    }

    private void EnqueueAcceptanceWindowCommand(Action<ICrossPasteHost> operation)
    {
        var activeHost = _host;
        if (activeHost is null)
        {
            return;
        }

        lock (_queueLock)
        {
            var previous = _acceptanceWindowQueueTask;
            _acceptanceWindowQueueTask = Task.Run(async () =>
            {
                try
                {
                    await previous.ConfigureAwait(false);
                }
                catch
                {
                    // Never break the FIFO queue chain.
                }

                try
                {
                    operation(activeHost);
                }
                catch
                {
                    // Ignore transient host errors.
                }
            });
        }
    }

    /// <summary>
    /// Idempotently starts or stops the Pairing Code screen's 30-second QR bearer token rotation.
    /// Serialized in FIFO order and preserved across late <see cref="Attach"/>.
    /// </summary>
    public void SetPairingQrActive(bool active)
    {
        _desiredPairingQrActive = active;
        SyncPairingQrWithHost();
    }

    private void SyncPairingQrWithHost()
    {
        if (_host is null)
        {
            _appliedPairingQrActive = false;
            return;
        }

        var target = _desiredPairingQrActive;
        if (target == _appliedPairingQrActive)
        {
            return;
        }

        _appliedPairingQrActive = target;
        if (target)
        {
            EnqueueQrCommand(static host => host.PairingQrStart());
        }
        else
        {
            EnqueueQrCommand(static host => host.PairingQrStop());
        }
    }

    private void EnqueueQrCommand(Action<ICrossPasteHost> operation)
    {
        var activeHost = _host;
        if (activeHost is null)
        {
            return;
        }

        lock (_queueLock)
        {
            var previous = _qrCommandQueueTask;
            _qrCommandQueueTask = Task.Run(async () =>
            {
                try
                {
                    await previous.ConfigureAwait(false);
                }
                catch
                {
                    // Never break the FIFO queue chain.
                }

                try
                {
                    operation(activeHost);
                }
                catch
                {
                    // Ignore transient host errors.
                }
            });
        }
    }

    /// <summary>
    /// Waits for all queued acceptance-window, QR, and device-permission commands to finish (used in unit tests).
    /// </summary>
    public Task FlushQueuedCommandsAsync()
    {
        List<Task> tasks;
        lock (_queueLock)
        {
            tasks = new List<Task>(_permissionQueueTasks.Count + 2)
            {
                _acceptanceWindowQueueTask,
                _qrCommandQueueTask,
            };
            tasks.AddRange(_permissionQueueTasks.Values);
        }

        return Task.WhenAll(tasks);
    }

    public void Dispose()
    {
        SetLocalPairingAcceptanceActive(false);
        SetPairingQrActive(false);
        Detach();
    }
}
