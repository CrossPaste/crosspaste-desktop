using System.Diagnostics;
using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Windows.System;

namespace CrossPaste.Windows;

internal sealed partial class DevicesModalOverlay
{
    // =========================================================================
    // PairingV3TrustDeviceDialog — PIN Input & Async Pairing Actions
    // =========================================================================

    private sealed partial class PairingV3DialogController
    {
        public void CancelPairing()
        {
            if (_disposed || _isLoading)
            {
                return;
            }

            var session = CurrentSession;
            var peerId = _device.AppInstanceId;
            _ = CancelPairingCoreAsync(session, peerId);
        }

        private void OnLoaded(object sender, RoutedEventArgs e)
        {
            if (_disposed)
            {
                return;
            }

            var session = CurrentSession;
            if (session is null || session.State.IsTerminal())
            {
                StartPairing();
            }

            FocusPinInput();
        }

        private void OnHiddenPinTextChanged(object sender, TextChangedEventArgs e)
        {
            if (_suppressPinChange || _disposed)
            {
                return;
            }

            var sanitized = DevicesInputValidation.SanitizePinInput(_hiddenPinInput.Text);
            if (!string.Equals(sanitized, _hiddenPinInput.Text, StringComparison.Ordinal))
            {
                _suppressPinChange = true;
                try
                {
                    _hiddenPinInput.Text = sanitized;
                    _hiddenPinInput.SelectionStart = sanitized.Length;
                }
                finally
                {
                    _suppressPinChange = false;
                }
            }

            _pinInput = sanitized;
            _caretVisible = true;
            if (_caretBlinkTimer.IsEnabled)
            {
                _caretBlinkTimer.Stop();
            }
            SyncAllVisuals();
            TryAutoSubmit();
        }

        private void OnHiddenPinKeyDown(object sender, KeyRoutedEventArgs e)
        {
            if (_disposed)
            {
                return;
            }

            if (e.Key == VirtualKey.Enter)
            {
                e.Handled = true;
                if (CanSubmit)
                {
                    SubmitPin();
                }
            }
            else if (e.Key == VirtualKey.Escape)
            {
                e.Handled = true;
                CancelPairing();
            }
        }

        public void FocusPinInput()
        {
            if (_disposed || InputLocked || IsTerminal)
            {
                return;
            }

            Root.DispatcherQueue?.TryEnqueue(() =>
            {
                if (_disposed || InputLocked || IsTerminal)
                {
                    return;
                }

                _hiddenPinInput.IsEnabled = true;
                _ = _hiddenPinInput.Focus(FocusState.Programmatic);
                SnapPinSelectionToEnd();
            });
        }

        private void SnapPinSelectionToEnd()
        {
            _hiddenPinInput.SelectionStart = _hiddenPinInput.Text.Length;
            _hiddenPinInput.SelectionLength = 0;
        }

        private void ClearPinInput()
        {
            _pinInput = string.Empty;
            _suppressPinChange = true;
            try
            {
                _hiddenPinInput.Text = string.Empty;
            }
            finally
            {
                _suppressPinChange = false;
            }
        }

        private void HandlePrimaryAction()
        {
            if (CanRetry)
            {
                RetryPairing();
            }
            else if (ShowConfirm && CanSubmit)
            {
                SubmitPin();
            }
        }

        private void StartPairing()
        {
            if (_disposed || _isLoading)
            {
                return;
            }

            _ = StartPairingCoreAsync();
        }

        private async Task StartPairingCoreAsync()
        {
            _isLoading = true;
            _uiError = null;
            _needsAutoFocus = true;
            try
            {
                SyncAllVisuals();

                var result = await _devicesStore.PairingV3StartAsync(_device.AppInstanceId);
                if (_disposed)
                {
                    return;
                }

                ApplyResult(result);
                FocusPinInput();
            }
            catch (Exception ex)
            {
                Trace.TraceWarning($"[DevicesModalOverlay] PairingV3 start failed: {ex.Message}");
            }
            finally
            {
                if (_isLoading)
                {
                    _isLoading = false;
                    SafeSyncAllVisuals();
                }
            }
        }

        private void TryAutoSubmit()
        {
            if (!_disposed && _autoConfirmGate.TryConsume(CanAutoSubmit))
            {
                SubmitPin();
            }
        }

        private void SubmitPin()
        {
            var sessionId = CurrentSession?.SessionId;
            if (_disposed || _isLoading || string.IsNullOrEmpty(sessionId))
            {
                return;
            }

            _ = SubmitPinCoreAsync(sessionId);
        }

        private async Task SubmitPinCoreAsync(string sessionId)
        {
            _autoConfirmGate.MarkConsumed();
            _isLoading = true;
            _uiError = null;
            var submittedPin = _pinInput;
            try
            {
                SyncAllVisuals();

                var result = await _devicesStore.PairingV3SubmitPinAsync(sessionId, submittedPin);
                if (_disposed)
                {
                    return;
                }

                if (result is PairingV3UiResult.Error err
                    && err.Reason == PairingV3UiError.IncorrectPin
                    && err.Recovery == PairingV3Recovery.RefreshOffer)
                {
                    // 1:1 with Kotlin `autoRefreshAfterIncorrectPin`: show incorrect PIN for 1s,
                    // then automatically refresh the offer, clear PIN, and restore focus.
                    _uiError = PairingV3UiError.IncorrectPin;
                    _recovery = PairingV3Recovery.None;
                    SyncAllVisuals();

                    await Task.Delay(1000);
                    if (_disposed)
                    {
                        return;
                    }

                    _uiError = null;
                    SyncAllVisuals();

                    var refreshed = await _devicesStore.PairingV3RecoverAsync(sessionId);
                    if (_disposed)
                    {
                        return;
                    }

                    ClearPinInput();
                    _needsAutoFocus = true;
                    ApplyResult(refreshed);
                    FocusPinInput();
                }
                else
                {
                    ApplyResult(result);
                }
            }
            catch (Exception ex)
            {
                Trace.TraceWarning($"[DevicesModalOverlay] PairingV3 submit PIN failed: {ex.Message}");
            }
            finally
            {
                if (_isLoading)
                {
                    _isLoading = false;
                    SafeSyncAllVisuals();
                }
            }
        }

        private void RetryPairing()
        {
            if (_disposed || _isLoading)
            {
                return;
            }

            var currentSessionId = CurrentSession?.SessionId;
            switch (_recovery)
            {
                case PairingV3Recovery.RetryStart:
                    StartPairing();
                    break;

                case PairingV3Recovery.RefreshOffer:
                case PairingV3Recovery.RetryCommit:
                    if (!string.IsNullOrEmpty(currentSessionId))
                    {
                        _ = RecoverPairingCoreAsync(currentSessionId);
                    }
                    break;

                case PairingV3Recovery.Restart:
                    if (!string.IsNullOrEmpty(currentSessionId))
                    {
                        _ = RestartPairingCoreAsync(currentSessionId);
                    }
                    break;
            }
        }

        private async Task RecoverPairingCoreAsync(string sessionId)
        {
            _isLoading = true;
            _uiError = null;
            _needsAutoFocus = true;
            try
            {
                SyncAllVisuals();
                var recovered = await _devicesStore.PairingV3RecoverAsync(sessionId);
                if (_disposed)
                {
                    return;
                }

                ApplyResult(recovered);
                FocusPinInput();
            }
            catch (Exception ex)
            {
                Trace.TraceWarning($"[DevicesModalOverlay] PairingV3 recover failed: {ex.Message}");
            }
            finally
            {
                if (_isLoading)
                {
                    _isLoading = false;
                    SafeSyncAllVisuals();
                }
            }
        }

        private async Task RestartPairingCoreAsync(string sessionId)
        {
            _isLoading = true;
            _uiError = null;
            _needsAutoFocus = true;
            try
            {
                SyncAllVisuals();
                var restarted = await _devicesStore.PairingV3RestartAsync(sessionId, _device.AppInstanceId);
                if (_disposed)
                {
                    return;
                }

                ClearPinInput();
                ApplyResult(restarted);
                FocusPinInput();
            }
            catch (Exception ex)
            {
                Trace.TraceWarning($"[DevicesModalOverlay] PairingV3 restart failed: {ex.Message}");
            }
            finally
            {
                if (_isLoading)
                {
                    _isLoading = false;
                    SafeSyncAllVisuals();
                }
            }
        }

        private async Task CancelPairingCoreAsync(PairingSessionViewModel? session, string peerId)
        {
            _isLoading = true;
            try
            {
                SyncAllVisuals();
                if (session is not null)
                {
                    if (session.State.IsTerminal())
                    {
                        _ = await _devicesStore.PairingV3DismissAsync(session.SessionId);
                    }
                    else
                    {
                        _ = await _devicesStore.PairingV3CancelAsync(session.SessionId);
                    }
                }

                _devicesStore.IgnoreVerifyDevice(peerId);
            }
            catch (Exception ex)
            {
                Trace.TraceWarning($"[DevicesModalOverlay] PairingV3 cancel failed: {ex.Message}");
            }
            finally
            {
                if (_isLoading)
                {
                    _isLoading = false;
                    SafeSyncAllVisuals();
                }
            }
        }
    }
}
