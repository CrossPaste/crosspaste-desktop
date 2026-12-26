using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Two-step email verification sign-in flow matching <c>crosspaste-mobile</c> and macOS
/// <c>AccountEmailSignInStep</c>.
/// </summary>
public enum AccountEmailSignInStep
{
    EmailInput,
    CodeInput,
}

/// <summary>
/// App-scoped observable store for CrossPaste Cloud account sign-in, session snapshot,
/// active devices, and account management actions.
///
/// Strictly WinUI-free L2 store using <see cref="ManagedSubscription{THandle}"/> and
/// <see cref="AccountListenerBridge"/> so views stay pure and all transitions are unit-testable.
/// </summary>
public sealed class AccountStore : IDisposable
{
    private readonly IUiDispatcher _dispatcher;
    private readonly LocaleStore? _localeStore;
    private readonly Func<TimeSpan, CancellationToken, Task> _delayAsync;
    private readonly Func<DateTimeOffset> _clock;
    private readonly ManagedSubscription<IAccountSubscriptionHandle> _subscription =
        new(static handle => handle.Cancel());

    private ICrossPasteHost? _host;
    private int _attachEpoch;
    private ulong _appliedRevision;
    private long _flowGeneration;
    private string? _lastAttemptedCode;
    private DateTimeOffset? _resendTargetTime;
    private CancellationTokenSource? _countdownCts;

    private AccountSnapshot _snapshot;
    private bool _isAttached;

    private bool _isSignInModalVisible;
    private AccountEmailSignInStep _emailStep = AccountEmailSignInStep.EmailInput;
    private string _emailInput = string.Empty;
    private string _normalizedEmail = string.Empty;
    private string? _challengeId;
    private string _codeInput = string.Empty;
    private bool _signInBusy;
    private string? _signInError;
    private int _resendRemainingSeconds;

    private string? _removingDeviceId;
    private string? _removeDeviceError;
    private bool _deletingAccount;
    private string? _deleteAccountError;

    public AccountStore(
        IUiDispatcher dispatcher,
        LocaleStore? localeStore = null,
        AccountSnapshot? initialSnapshot = null,
        Func<TimeSpan, CancellationToken, Task>? delayAsync = null,
        Func<DateTimeOffset>? clock = null)
    {
        _dispatcher = dispatcher ?? throw new ArgumentNullException(nameof(dispatcher));
        _localeStore = localeStore;
        _snapshot = initialSnapshot ?? DefaultSnapshot();
        _delayAsync = delayAsync ?? ((delay, ct) => Task.Delay(delay, ct));
        _clock = clock ?? (() => DateTimeOffset.UtcNow);
    }

    public event Action? StateChanged;

    public static AccountSnapshot DefaultSnapshot() => new(
        Revision: 0,
        SignedIn: false,
        AccountId: null,
        Provider: null,
        Email: null,
        AvatarInitial: null,
        Plan: AccountCloudPlan.None,
        PlanI18nKey: "account_plan_free",
        EntitlementEndsAtDate: null,
        UsedBytes: 0,
        QuotaStorageBytes: 0,
        StorageUsageLabel: null,
        StorageUsageRatio: 0.0,
        RemovedFromAccount: false,
        Identities: Array.Empty<AccountIdentityViewModel>(),
        CanDeleteAccount: false,
        Devices: Array.Empty<AccountDeviceViewModel>(),
        MaxDevices: 5,
        CanManageDevices: true,
        Refreshing: false,
        RefreshFailed: false);

    public AccountSnapshot Snapshot => _snapshot;
    public bool IsAttached => _isAttached;

    public bool IsSignInModalVisible => _isSignInModalVisible;
    public AccountEmailSignInStep EmailStep => _emailStep;
    public string EmailInput => _emailInput;
    public string NormalizedEmail => _normalizedEmail;
    public string? ChallengeId => _challengeId;
    public string CodeInput => _codeInput;
    public bool SignInBusy => _signInBusy;
    public string? SignInError => _signInError;
    public int ResendRemainingSeconds => _resendRemainingSeconds;

    public string? RemovingDeviceId => _removingDeviceId;
    public string? RemoveDeviceError
    {
        get => _removeDeviceError;
        set
        {
            if (!string.Equals(_removeDeviceError, value, StringComparison.Ordinal))
            {
                _removeDeviceError = value;
                NotifyChanged();
            }
        }
    }

    public bool DeletingAccount => _deletingAccount;
    public string? DeleteAccountError
    {
        get => _deleteAccountError;
        set
        {
            if (!string.Equals(_deleteAccountError, value, StringComparison.Ordinal))
            {
                _deleteAccountError = value;
                NotifyChanged();
            }
        }
    }

    public bool IsEmailInputValid => CrosspasteFfiMethods.AccountIsValidEmail(_emailInput);
    public bool IsCodeInputComplete => CrosspasteFfiMethods.AccountIsValidEmailCode(_codeInput);

    public void Attach(ICrossPasteHost host)
    {
        Detach();
        _host = host;
        _isAttached = true;
        _appliedRevision = 0;
        var epoch = Interlocked.Increment(ref _attachEpoch);

        try
        {
            ApplySnapshotCore(host.CurrentAccount());
        }
        catch
        {
            // Host may already be shutting down; retain the last known snapshot.
        }

        var bridge = new AccountListenerBridge(_dispatcher, next =>
        {
            if (epoch != Volatile.Read(ref _attachEpoch))
            {
                return;
            }
            ApplySnapshotCore(next);
            NotifyChanged();
        });

        try
        {
            _subscription.Attach(bridge, () => host.SubscribeAccount(bridge));
        }
        catch
        {
            // Host may already be shutting down; retain the last known snapshot.
        }

        NotifyChanged();
    }

    public void Detach()
    {
        Interlocked.Increment(ref _attachEpoch);
        StopCountdownCore();
        _subscription.Detach();
        _host = null;
        if (_isAttached)
        {
            _isAttached = false;
            NotifyChanged();
        }
    }

    public void Dispose() => Detach();

    // =========================================================================
    // Sign-In Modal Flow
    // =========================================================================

    public void OpenSignInModal()
    {
        ResetSignInFlowCore(cancelPending: false, preserveEmail: false);
        _isSignInModalVisible = true;
        NotifyChanged();
    }

    public void CloseSignInModal()
    {
        var shouldCancel = _signInBusy || _emailStep != AccountEmailSignInStep.EmailInput;
        ResetSignInFlowCore(cancelPending: shouldCancel, preserveEmail: false);
        _isSignInModalVisible = false;
        NotifyChanged();
    }

    public void BackToEmailInput()
    {
        Interlocked.Increment(ref _flowGeneration);
        CancelPendingSignInOnHost();
        StopCountdownCore();
        _signInBusy = false;
        _signInError = null;
        _challengeId = null;
        _codeInput = string.Empty;
        _lastAttemptedCode = null;
        _emailStep = AccountEmailSignInStep.EmailInput;
        NotifyChanged();
    }

    public void UpdateEmailInput(string value)
    {
        value ??= string.Empty;
        if (string.Equals(_emailInput, value, StringComparison.Ordinal) && _signInError is null)
        {
            return;
        }
        _emailInput = value;
        _signInError = null;
        NotifyChanged();
    }

    public void UpdateCodeInput(string raw)
    {
        var sanitized = CrosspasteFfiMethods.AccountSanitizeEmailCode(raw ?? string.Empty);
        var changed = !string.Equals(_codeInput, sanitized, StringComparison.Ordinal)
            || _signInError is not null;
        _codeInput = sanitized;
        _signInError = null;
        if (sanitized.Length < 6)
        {
            _lastAttemptedCode = null;
            if (changed)
            {
                NotifyChanged();
            }
            return;
        }

        if (_emailStep == AccountEmailSignInStep.CodeInput
            && !_signInBusy
            && !string.Equals(sanitized, _lastAttemptedCode, StringComparison.Ordinal))
        {
            VerifyEmailCode();
        }
        else if (changed)
        {
            NotifyChanged();
        }
    }

    public void SendEmailCode(bool isResend = false)
    {
        if (_signInBusy)
        {
            return;
        }
        if (isResend && _resendRemainingSeconds > 0)
        {
            return;
        }

        var targetEmail = CrosspasteFfiMethods.AccountNormalizeEmail(_emailInput);
        if (!CrosspasteFfiMethods.AccountIsValidEmail(targetEmail))
        {
            _signInError = Translate("account_email_invalid");
            NotifyChanged();
            return;
        }

        var activeHost = _host;
        if (activeHost is null)
        {
            _signInError = Translate("account_email_send_failed");
            NotifyChanged();
            return;
        }

        var generation = Interlocked.Increment(ref _flowGeneration);
        _signInError = null;
        _signInBusy = true;
        NotifyChanged();

        _ = Task.Run(() =>
        {
            if (Volatile.Read(ref _flowGeneration) != generation)
            {
                return;
            }

            EmailCodeStartOutcome? outcome;
            try
            {
                outcome = activeHost.AccountStartEmailCode(targetEmail);
            }
            catch
            {
                outcome = null;
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (Volatile.Read(ref _flowGeneration) != generation)
                {
                    return;
                }

                _signInBusy = false;
                if (outcome is null)
                {
                    _signInError = Translate("account_email_send_failed");
                    NotifyChanged();
                    return;
                }

                if (!string.IsNullOrEmpty(outcome.ChallengeId))
                {
                    _emailInput = targetEmail;
                    _normalizedEmail = targetEmail;
                    _challengeId = outcome.ChallengeId;
                    _codeInput = string.Empty;
                    _lastAttemptedCode = null;
                    _emailStep = AccountEmailSignInStep.CodeInput;
                    StartCountdownCore(Math.Max(1, (int)outcome.RetryAfterSeconds));
                }
                else
                {
                    if (isResend && outcome.RetryAfterSeconds > 0)
                    {
                        StartCountdownCore((int)outcome.RetryAfterSeconds);
                    }
                    _signInError = outcome.ErrorMessage ?? Translate("account_email_send_failed");
                }

                NotifyChanged();
            });
        });
    }

    public void VerifyEmailCode()
    {
        if (_signInBusy
            || _emailStep != AccountEmailSignInStep.CodeInput
            || string.IsNullOrEmpty(_challengeId))
        {
            return;
        }

        var codeToVerify = CrosspasteFfiMethods.AccountSanitizeEmailCode(_codeInput);
        if (!CrosspasteFfiMethods.AccountIsValidEmailCode(codeToVerify))
        {
            return;
        }

        var activeHost = _host;
        if (activeHost is null)
        {
            _signInError = Translate("account_sign_in_failed");
            NotifyChanged();
            return;
        }

        var activeChallengeId = _challengeId;
        var targetEmail = CrosspasteFfiMethods.AccountNormalizeEmail(
            string.IsNullOrEmpty(_normalizedEmail) ? _emailInput : _normalizedEmail);

        var generation = Interlocked.Increment(ref _flowGeneration);
        _lastAttemptedCode = codeToVerify;
        _signInError = null;
        _signInBusy = true;
        NotifyChanged();

        _ = Task.Run(() =>
        {
            if (Volatile.Read(ref _flowGeneration) != generation)
            {
                return;
            }

            AccountActionOutcome? outcome;
            try
            {
                outcome = activeHost.AccountVerifyEmailCode(targetEmail, activeChallengeId, codeToVerify);
            }
            catch
            {
                outcome = null;
            }

            _dispatcher.TryEnqueue(() =>
            {
                if (Volatile.Read(ref _flowGeneration) != generation)
                {
                    return;
                }

                _signInBusy = false;
                if (outcome is null)
                {
                    _signInError = Translate("account_sign_in_failed");
                    NotifyChanged();
                    return;
                }

                if (outcome.Ok)
                {
                    ResetSignInFlowCore(cancelPending: false, preserveEmail: false);
                    _isSignInModalVisible = false;
                }
                else if (!outcome.Stale)
                {
                    _signInError = outcome.ErrorMessage ?? Translate("account_sign_in_failed");
                }

                NotifyChanged();
            });
        });
    }

    // =========================================================================
    // Account Page Actions
    // =========================================================================

    public void OnAccountPageAppear()
    {
        _removeDeviceError = null;
        _deleteAccountError = null;
        NotifyChanged();
        var activeHost = _host;
        if (activeHost is null)
        {
            return;
        }
        // Non-blocking FFI calls (atomic/in-memory state + tokio::spawn); run synchronously on
        // the UI thread so leave/enter/retry transitions preserve strict UI ordering.
        try
        {
            activeHost.AccountResetPageState();
            activeHost.AccountRefreshPage();
        }
        catch
        {
            // Ignore errors while host is shutting down.
        }
    }

    public void OnAccountPageDisappear()
    {
        _removeDeviceError = null;
        _deleteAccountError = null;
        var activeHost = _host;
        if (activeHost is null)
        {
            return;
        }
        try
        {
            activeHost.AccountResetPageState();
        }
        catch
        {
            // Ignore errors while host is shutting down.
        }
    }

    public void RefreshAccountPage()
    {
        _removeDeviceError = null;
        NotifyChanged();
        var activeHost = _host;
        if (activeHost is null)
        {
            return;
        }
        try
        {
            activeHost.AccountRefreshPage();
        }
        catch
        {
            // Ignore errors while host is shutting down.
        }
    }

    public void RemoveDevice(string deviceId)
    {
        if (_removingDeviceId is not null || _deletingAccount)
        {
            return;
        }

        var activeHost = _host;
        if (activeHost is null)
        {
            _removeDeviceError = Translate("account_device_remove_failed");
            NotifyChanged();
            return;
        }

        _removingDeviceId = deviceId;
        _removeDeviceError = null;
        NotifyChanged();

        _ = Task.Run(() =>
        {
            AccountActionOutcome? outcome;
            try
            {
                outcome = activeHost.AccountRemoveDevice(deviceId);
            }
            catch
            {
                outcome = null;
            }

            _dispatcher.TryEnqueue(() =>
            {
                _removingDeviceId = null;
                if (outcome is null)
                {
                    _removeDeviceError = Translate("account_device_remove_failed");
                }
                else if (!outcome.Ok)
                {
                    _removeDeviceError = outcome.ErrorMessage ?? Translate("account_device_remove_failed");
                }
                NotifyChanged();
            });
        });
    }

    public void SignOut()
    {
        if (_deletingAccount)
        {
            return;
        }

        _removeDeviceError = null;
        _deleteAccountError = null;
        NotifyChanged();

        var activeHost = _host;
        if (activeHost is null)
        {
            return;
        }

        try
        {
            activeHost.AccountSignOut();
        }
        catch
        {
            // Ignore errors while host is shutting down.
        }
    }

    public void DeleteAccount()
    {
        if (_deletingAccount)
        {
            return;
        }

        var activeHost = _host;
        if (activeHost is null)
        {
            _deleteAccountError = Translate("account_delete_failed");
            NotifyChanged();
            return;
        }

        _deletingAccount = true;
        _deleteAccountError = null;
        NotifyChanged();

        _ = Task.Run(() =>
        {
            AccountActionOutcome? outcome;
            try
            {
                outcome = activeHost.AccountDelete();
            }
            catch
            {
                outcome = null;
            }

            _dispatcher.TryEnqueue(() =>
            {
                _deletingAccount = false;
                if (outcome is null)
                {
                    _deleteAccountError = Translate("account_delete_failed");
                }
                else if (!outcome.Ok)
                {
                    _deleteAccountError = outcome.ErrorMessage ?? Translate("account_delete_failed");
                }
                NotifyChanged();
            });
        });
    }

    public void DismissRemovedNotice()
    {
        var activeHost = _host;
        if (activeHost is null)
        {
            return;
        }

        try
        {
            activeHost.AccountDismissRemovedNotice();
        }
        catch
        {
            // Ignore errors while host is shutting down.
        }
    }

    public void CheckSessionIfDue()
    {
        var activeHost = _host;
        if (activeHost is null)
        {
            return;
        }

        try
        {
            activeHost.AccountCheckSessionIfDue();
        }
        catch
        {
            // Ignore errors while host is shutting down.
        }
    }

    // =========================================================================
    // Private
    // =========================================================================

    private void ApplySnapshotCore(AccountSnapshot next)
    {
        if (next.Revision < _appliedRevision)
        {
            return;
        }

        _appliedRevision = next.Revision;
        _snapshot = next;
        if (next.SignedIn && _isSignInModalVisible)
        {
            ResetSignInFlowCore(cancelPending: false, preserveEmail: false);
            _isSignInModalVisible = false;
        }
    }

    private void ResetSignInFlowCore(bool cancelPending, bool preserveEmail)
    {
        Interlocked.Increment(ref _flowGeneration);
        if (cancelPending)
        {
            CancelPendingSignInOnHost();
        }
        StopCountdownCore();
        _signInBusy = false;
        _signInError = null;
        _emailStep = AccountEmailSignInStep.EmailInput;
        if (!preserveEmail)
        {
            _emailInput = string.Empty;
            _normalizedEmail = string.Empty;
        }
        _challengeId = null;
        _codeInput = string.Empty;
        _lastAttemptedCode = null;
    }

    private void CancelPendingSignInOnHost()
    {
        var activeHost = _host;
        if (activeHost is null)
        {
            return;
        }

        // Non-blocking atomic bump in Rust; run synchronously on the UI thread before any
        // subsequent verify task starts so a late cancel never invalidates a newer sign-in.
        try
        {
            activeHost.AccountCancelPendingSignIn();
        }
        catch
        {
            // Best-effort cancellation.
        }
    }

    private void StartCountdownCore(int seconds)
    {
        StopCountdownCore();
        if (seconds <= 0)
        {
            _resendRemainingSeconds = 0;
            return;
        }

        var target = _clock().AddSeconds(seconds);
        _resendTargetTime = target;
        _resendRemainingSeconds = seconds;

        var cts = new CancellationTokenSource();
        _countdownCts = cts;
        var token = cts.Token;

        _ = Task.Run(async () =>
        {
            while (!token.IsCancellationRequested)
            {
                try
                {
                    await _delayAsync(TimeSpan.FromMilliseconds(500), token);
                }
                catch (OperationCanceledException)
                {
                    break;
                }
                catch
                {
                    break;
                }

                if (token.IsCancellationRequested)
                {
                    break;
                }

                var shouldStop = false;
                var tcs = new TaskCompletionSource<bool>(TaskCreationOptions.RunContinuationsAsynchronously);
                if (!_dispatcher.TryEnqueue(() =>
                {
                    if (token.IsCancellationRequested || _resendTargetTime is null)
                    {
                        tcs.TrySetResult(true);
                        return;
                    }

                    var remaining = Math.Max(0, (int)Math.Ceiling((_resendTargetTime.Value - _clock()).TotalSeconds));
                    if (_resendRemainingSeconds != remaining)
                    {
                        _resendRemainingSeconds = remaining;
                        NotifyChanged();
                    }

                    if (remaining <= 0)
                    {
                        _resendTargetTime = null;
                        tcs.TrySetResult(true);
                    }
                    else
                    {
                        tcs.TrySetResult(false);
                    }
                }))
                {
                    break;
                }

                shouldStop = await tcs.Task;
                if (shouldStop)
                {
                    break;
                }
            }
        }, token);
    }

    private void StopCountdownCore()
    {
        if (_countdownCts is not null)
        {
            try
            {
                _countdownCts.Cancel();
            }
            catch
            {
                // Ignore cancellation race.
            }
            _countdownCts.Dispose();
            _countdownCts = null;
        }
        _resendTargetTime = null;
        _resendRemainingSeconds = 0;
    }

    private string Translate(string key) =>
        _localeStore?.T(key)
        ?? CrosspasteFfiMethods.TranslateForLocale("en", key, Array.Empty<TextArg>());

    private void NotifyChanged() => StateChanged?.Invoke();
}
