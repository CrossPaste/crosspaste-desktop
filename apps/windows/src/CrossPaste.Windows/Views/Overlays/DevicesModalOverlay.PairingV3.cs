using System.Diagnostics;
using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;

namespace CrossPaste.Windows;

internal sealed partial class DevicesModalOverlay
{
    // =========================================================================
    // PairingV3TrustDeviceDialog (`PairingV3TrustDeviceDialog.kt`) — Layout & Visuals
    // =========================================================================

    private sealed partial class PairingV3DialogController
    {
        private readonly LocaleStore _localeStore;
        private readonly DevicesStore _devicesStore;
        private DeviceUiModel _device;
        private ThemePalette _palette;
        private string? _fontUri;

        private readonly TextBlock _titleText;
        private readonly TextBlock _descText;
        private readonly Border _peerBadge;
        private readonly TextBlock _peerNameText;
        private readonly TextBlock _peerOsText;
        private readonly TextBlock _fingerprintText;
        private readonly Grid _pinRowHost;
        private readonly Border[] _digitBorders = new Border[DevicesInputValidation.PinLength];
        private readonly TextBlock[] _digitTexts = new TextBlock[DevicesInputValidation.PinLength];
        private readonly Border[] _digitCarets = new Border[DevicesInputValidation.PinLength];
        private readonly DispatcherTimer _caretBlinkTimer;
        private readonly TextBox _hiddenPinInput;
        private readonly PointerEventHandler _pinPointerReleasedHandler;
        private readonly TextBlock _errorText;
        private readonly TextBlock _terminalStateText;
        private readonly StackPanel _actionsPanel;

        private DialogButtonHandle _cancelHandle;
        private DialogButtonHandle _primaryHandle;

        private string _pinInput = string.Empty;
        private bool _isLoading;
        private PairingV3UiError? _uiError;
        private PairingV3Recovery _recovery = PairingV3Recovery.None;
        private readonly TokenAutoConfirmGate _autoConfirmGate = new();
        private bool _pinFocused;
        private bool _needsAutoFocus = true;
        private bool _caretVisible = true;
        private bool _suppressPinChange;
        private long? _lastTokenGeneration;
        private bool _disposed;

        public PairingV3DialogController(
            LocaleStore localeStore,
            DevicesStore devicesStore,
            DeviceUiModel device,
            ThemePalette palette,
            string? fontUri)
        {
            _localeStore = localeStore;
            _devicesStore = devicesStore;
            _device = device;
            _palette = palette;
            _fontUri = fontUri;

            var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);

            // Title row (`PairingV3DialogTitle`: headlineSmall 24px Regular, 16px icon spacing)
            // Use a 2-column Grid with wrapping so long translations (e.g. French/Spanish) wrap
            // cleanly inside the 360px dialog width instead of overflowing a horizontal StackPanel.
            var header = new Grid
            {
                ColumnSpacing = 16,
                Margin = new Thickness(0, 4, 0, 0),
                VerticalAlignment = VerticalAlignment.Center,
            };
            header.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            header.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            var keyIcon = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Key,
                IconSize = 24,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary),
                VerticalAlignment = VerticalAlignment.Center,
            };
            Grid.SetColumn(keyIcon, 0);
            header.Children.Add(keyIcon);
            _titleText = new TextBlock
            {
                Text = localeStore.T("pairing_v3_enter_pin_title"),
                FontFamily = fontFamily,
                FontSize = 24,
                FontWeight = FontWeights.Normal,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
                TextWrapping = TextWrapping.Wrap,
                VerticalAlignment = VerticalAlignment.Center,
            };
            Grid.SetColumn(_titleText, 1);
            header.Children.Add(_titleText);

            // Description (`bodyMedium`: 14px Regular)
            _descText = new TextBlock
            {
                Text = localeStore.T("pairing_v3_enter_pin_desc", ("device", device.DisplayName)),
                FontFamily = fontFamily,
                FontSize = 14,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
                TextWrapping = TextWrapping.Wrap,
            };

            // Peer identity row (`DeviceRowContent(style = tokenDeviceStyle)`: flat on dialog bg,
            // `background`-filled 48×48 platform badge, 16px spacing, trailing monospace fingerprint)
            var peerGrid = new Grid { ColumnSpacing = 16 };
            peerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
            peerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            peerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

            _peerBadge = DevicesPagesBuilder.CreateDevicePlatformBadge(palette, device.PlatformKind, palette.Info.Color);
            _peerBadge.Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Background);
            Grid.SetColumn(_peerBadge, 0);
            peerGrid.Children.Add(_peerBadge);

            var peerInfoStack = new StackPanel
            {
                Orientation = Orientation.Vertical,
                Spacing = 2,
                VerticalAlignment = VerticalAlignment.Center,
            };
            _peerNameText = new TextBlock
            {
                Text = device.DisplayName,
                FontFamily = fontFamily,
                FontSize = 15,
                FontWeight = FontWeights.SemiBold,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnBackground),
                TextTrimming = TextTrimming.CharacterEllipsis,
                MaxLines = 1,
            };
            _peerOsText = new TextBlock
            {
                Text = $"{device.PlatformDisplayName} {device.PlatformVersion}",
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
                TextTrimming = TextTrimming.CharacterEllipsis,
                MaxLines = 1,
            };
            peerInfoStack.Children.Add(_peerNameText);
            peerInfoStack.Children.Add(_peerOsText);
            Grid.SetColumn(peerInfoStack, 1);
            peerGrid.Children.Add(peerInfoStack);

            _fingerprintText = new TextBlock
            {
                FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
                FontSize = 12,
                FontWeight = FontWeights.Medium,
                FlowDirection = FlowDirection.LeftToRight,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
                VerticalAlignment = VerticalAlignment.Center,
                Visibility = Visibility.Collapsed,
            };
            Grid.SetColumn(_fingerprintText, 2);
            peerGrid.Children.Add(_fingerprintText);

            // 6-digit PIN input row (`36x48`, `12` radius, SpaceBetween — 1:1 Kotlin `TokenInputRow.kt`)
            // Always LeftToRight so RTL locales (e.g. Persian) never reverse the 6-digit PIN boxes.
            var boxesGrid = new Grid
            {
                FlowDirection = FlowDirection.LeftToRight,
                IsHitTestVisible = false,
            };
            for (var i = 0; i < DevicesInputValidation.PinLength; i++)
            {
                boxesGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
                if (i < DevicesInputValidation.PinLength - 1)
                {
                    boxesGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
                }

                var digitText = new TextBlock
                {
                    FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
                    FontSize = 28,
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center,
                };
                var caret = new Border
                {
                    Width = 1.5,
                    Height = 28,
                    CornerRadius = new CornerRadius(0.75),
                    Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center,
                    IsHitTestVisible = false,
                    Visibility = Visibility.Collapsed,
                };
                var boxContent = new Grid();
                boxContent.Children.Add(digitText);
                boxContent.Children.Add(caret);
                var box = new Border
                {
                    Width = TokenViewMetrics.DigitBoxWidth,
                    Height = TokenViewMetrics.DigitBoxHeight,
                    CornerRadius = new CornerRadius(TokenViewMetrics.DigitBoxCornerRadius),
                    Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SurfaceContainerHighest),
                    BorderThickness = new Thickness(1),
                    Child = boxContent,
                };
                Grid.SetColumn(box, i * 2);
                boxesGrid.Children.Add(box);
                _digitBorders[i] = box;
                _digitTexts[i] = digitText;
                _digitCarets[i] = caret;
            }

            _caretBlinkTimer = new DispatcherTimer { Interval = TimeSpan.FromMilliseconds(530) };
            _caretBlinkTimer.Tick += (_, _) =>
            {
                if (_disposed)
                {
                    _caretBlinkTimer.Stop();
                    return;
                }

                _caretVisible = !_caretVisible;
                SyncPinBoxesVisuals();
            };

            var pinInputScope = new InputScope();
            pinInputScope.Names.Add(new InputScopeName(InputScopeNameValue.Number));

            _hiddenPinInput = new TextBox
            {
                Style = Application.Current.Resources["CrossPasteHiddenPinTextBoxStyle"] as Style,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                VerticalAlignment = VerticalAlignment.Stretch,
                Height = TokenViewMetrics.DigitBoxHeight,
                MinWidth = 0,
                MinHeight = TokenViewMetrics.DigitBoxHeight,
                MaxLength = 0,
                Opacity = 0.0,
                InputScope = pinInputScope,
                SelectionFlyout = null,
                ContextFlyout = null,
                BorderThickness = new Thickness(0),
                Padding = new Thickness(0),
            };
            _hiddenPinInput.GotFocus += (_, _) =>
            {
                _pinFocused = true;
                _needsAutoFocus = false;
                _caretVisible = true;
                SnapPinSelectionToEnd();
                SyncPinBoxesVisuals();
            };
            _hiddenPinInput.LostFocus += (_, _) =>
            {
                _pinFocused = false;
                _caretVisible = true;
                SyncPinBoxesVisuals();
            };
            _pinPointerReleasedHandler = (_, _) =>
            {
                if (!_disposed && !InputLocked && !IsTerminal)
                {
                    SnapPinSelectionToEnd();
                }
            };
            _hiddenPinInput.AddHandler(UIElement.PointerReleasedEvent, _pinPointerReleasedHandler, handledEventsToo: true);
            _hiddenPinInput.TextChanged += OnHiddenPinTextChanged;
            _hiddenPinInput.KeyDown += OnHiddenPinKeyDown;

            _pinRowHost = new Grid
            {
                Background = new SolidColorBrush(Colors.Transparent),
            };
            _pinRowHost.Children.Add(boxesGrid);
            _pinRowHost.Children.Add(_hiddenPinInput);
            _pinRowHost.Tapped += (_, e) =>
            {
                e.Handled = true;
                FocusPinInput();
            };

            // Error & terminal state feedback
            _errorText = new TextBlock
            {
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Error),
                TextWrapping = TextWrapping.Wrap,
                Visibility = Visibility.Collapsed,
            };
            _terminalStateText = new TextBlock
            {
                FontFamily = fontFamily,
                FontSize = 14,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
                TextWrapping = TextWrapping.Wrap,
                Visibility = Visibility.Collapsed,
            };

            // Action buttons (M3 AlertDialog `28px` below body)
            _cancelHandle = DialogComponents.CreateDialogButton(
                palette,
                fontUri,
                localeStore.T("cancel"),
                CrossPasteDialogButtonType.Text,
                CancelPairing);
            _primaryHandle = DialogComponents.CreateDialogButton(
                palette,
                fontUri,
                localeStore.T("confirm"),
                CrossPasteDialogButtonType.Filled,
                HandlePrimaryAction,
                isEnabled: false);

            _actionsPanel = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 8,
                Margin = new Thickness(0, 28, 0, 0),
                HorizontalAlignment = HorizontalAlignment.Right,
            };
            _actionsPanel.Children.Add(_cancelHandle.Button);
            _actionsPanel.Children.Add(_primaryHandle.Button);

            var bodyStack = new StackPanel
            {
                Orientation = Orientation.Vertical,
                Spacing = 24,
                Margin = new Thickness(0, 20, 0, 0),
            };
            bodyStack.Children.Add(_descText);
            bodyStack.Children.Add(peerGrid);
            bodyStack.Children.Add(_pinRowHost);
            bodyStack.Children.Add(_errorText);
            bodyStack.Children.Add(_terminalStateText);

            var stack = new StackPanel { Orientation = Orientation.Vertical, Spacing = 0 };
            stack.Children.Add(header);
            stack.Children.Add(bodyStack);
            stack.Children.Add(_actionsPanel);

            Root = DialogComponents.CreateModalCard(
                palette,
                stack,
                width: 360.0,
                backgroundArgb: palette.Scheme.SurfaceContainerHigh,
                cornerRadius: 28.0,
                padding: 24.0,
                showBorder: palette.IsDark);
            Root.Loaded += OnLoaded;

            _lastTokenGeneration = CurrentSession?.TokenGeneration;
            SyncAllVisuals();
        }

        public Border Root { get; }
        public bool CanFocusPinInput => !_disposed && !InputLocked && !IsTerminal;

        private PairingSessionViewModel? CurrentSession =>
            _devicesStore.LatestInitiatorSession(_device.AppInstanceId);

        private bool HasSession => CurrentSession is not null;
        private bool IsTerminal => CurrentSession?.State.IsTerminal() == true;
        private bool PinComplete => _pinInput.Length == DevicesInputValidation.PinLength;
        private bool CanRetry => _recovery != PairingV3Recovery.None && (_recovery == PairingV3Recovery.RetryStart || HasSession);
        private bool ShowConfirm => !IsTerminal && _uiError is null;
        private bool CanSubmit => HasSession && !IsTerminal && _uiError is null && _recovery == PairingV3Recovery.None && PinComplete;
        private bool CanAutoSubmit => CanSubmit && !_isLoading;
        private bool InputLocked => _isLoading || !HasSession || _uiError is not null || _recovery != PairingV3Recovery.None;

        public void UpdateFromSnapshot(DevicesSnapshot snapshot, DeviceUiModel updatedDevice)
        {
            if (_disposed)
            {
                return;
            }

            _device = updatedDevice;
            var session = CurrentSession;
            var nextGen = session?.TokenGeneration;
            if (nextGen != _lastTokenGeneration)
            {
                _lastTokenGeneration = nextGen;
                ClearPinInput();
                _uiError = null;
                _recovery = PairingV3Recovery.None;
                _needsAutoFocus = true;
                FocusPinInput();
            }

            SyncAllVisuals();
            TryAutoSubmit();
        }

        public void UpdateAppearance(ThemePalette palette, string? fontUri)
        {
            if (_disposed)
            {
                return;
            }

            _palette = palette;
            _fontUri = fontUri;
            var fontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri);
            _titleText.FontFamily = fontFamily;
            _descText.FontFamily = fontFamily;
            _peerNameText.FontFamily = fontFamily;
            _peerOsText.FontFamily = fontFamily;
            _errorText.FontFamily = fontFamily;
            _terminalStateText.FontFamily = fontFamily;
            Root.Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SurfaceContainerHigh);
            Root.BorderBrush = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant, palette.IsDark ? 0.6 : 0.35);
            Root.BorderThickness = new Thickness(palette.IsDark ? 1 : 0);
            _peerBadge.Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Background);
            SyncAllVisuals();
        }

        public void Dispose(bool cancelActiveSession)
        {
            if (_disposed)
            {
                return;
            }

            _disposed = true;
            _caretBlinkTimer.Stop();
            _hiddenPinInput.RemoveHandler(UIElement.PointerReleasedEvent, _pinPointerReleasedHandler);
            Root.Loaded -= OnLoaded;
            if (cancelActiveSession
                && _devicesStore.LatestActiveInitiatorSession(_device.AppInstanceId) is { } active)
            {
                _devicesStore.PairingV3CancelDetached(active.SessionId);
            }
        }

        private void SafeSyncAllVisuals()
        {
            if (_disposed)
            {
                return;
            }

            try
            {
                SyncAllVisuals();
            }
            catch (Exception ex)
            {
                Trace.TraceWarning($"[DevicesModalOverlay] PairingV3 visual sync failed: {ex.Message}");
            }
        }

        private void ApplyResult(PairingV3UiResult result)
        {
            _isLoading = false;
            switch (result)
            {
                case PairingV3UiResult.SessionReady:
                case PairingV3UiResult.Paired:
                    _uiError = null;
                    _recovery = PairingV3Recovery.None;
                    break;

                case PairingV3UiResult.Error err:
                    _uiError = err.Reason;
                    _recovery = err.Recovery;
                    break;
            }

            SyncAllVisuals();
        }

        private void SyncAllVisuals()
        {
            var session = CurrentSession;

            _peerNameText.Text = _device.DisplayName;
            _peerOsText.Text = $"{_device.PlatformDisplayName} {_device.PlatformVersion}";

            if (!string.IsNullOrEmpty(session?.PeerKeyFingerprintDisplay))
            {
                _fingerprintText.Text = session.PeerKeyFingerprintDisplay;
                _fingerprintText.Visibility = Visibility.Visible;
            }
            else
            {
                _fingerprintText.Visibility = Visibility.Collapsed;
            }

            _pinRowHost.Visibility = IsTerminal ? Visibility.Collapsed : Visibility.Visible;
            _pinRowHost.Opacity = InputLocked ? 0.5 : 1.0;
            _hiddenPinInput.IsEnabled = !InputLocked && !IsTerminal;
            SyncPinBoxesVisuals();

            if (_uiError is PairingV3UiError err)
            {
                _errorText.Text = _localeStore.T(err.CopyKey());
                _errorText.Visibility = Visibility.Visible;
            }
            else
            {
                _errorText.Visibility = Visibility.Collapsed;
            }

            if (session is not null && session.State.IsTerminal())
            {
                _terminalStateText.Text = _localeStore.T(session.State.CopyKey());
                _terminalStateText.Visibility = Visibility.Visible;
            }
            else
            {
                _terminalStateText.Visibility = Visibility.Collapsed;
            }

            _cancelHandle.Title = _localeStore.T(IsTerminal ? "pairing_v3_dismiss" : "cancel");
            _cancelHandle.IsEnabled = !_isLoading;

            if (CanRetry)
            {
                _primaryHandle.Button.Visibility = Visibility.Visible;
                _primaryHandle.Title = _localeStore.T("retry");
                _primaryHandle.IsEnabled = !_isLoading;
                _primaryHandle.IsLoading = _isLoading;
            }
            else if (ShowConfirm)
            {
                _primaryHandle.Button.Visibility = Visibility.Visible;
                _primaryHandle.Title = _localeStore.T("confirm");
                _primaryHandle.IsEnabled = CanSubmit;
                _primaryHandle.IsLoading = _isLoading;
            }
            else
            {
                _primaryHandle.Button.Visibility = Visibility.Collapsed;
            }

            if (!InputLocked && !IsTerminal && _needsAutoFocus)
            {
                FocusPinInput();
            }
        }

        private void SyncPinBoxesVisuals()
        {
            var hasError = _uiError is not null;
            var activeIndex = Math.Min(_pinInput.Length, DevicesInputValidation.PinLength - 1);
            var primaryBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary);
            var anyCaretActive = false;

            for (var i = 0; i < DevicesInputValidation.PinLength; i++)
            {
                var ch = i < _pinInput.Length ? _pinInput[i].ToString() : string.Empty;
                var isActive = _pinFocused && i == activeIndex && !InputLocked;
                var showCaretSlot = isActive && ch.Length == 0 && !hasError;
                if (showCaretSlot)
                {
                    anyCaretActive = true;
                }

                _digitTexts[i].Text = ch;
                _digitTexts[i].Foreground = hasError
                    ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error)
                    : primaryBrush;

                _digitCarets[i].Background = primaryBrush;
                _digitCarets[i].Visibility = showCaretSlot && _caretVisible
                    ? Visibility.Visible
                    : Visibility.Collapsed;

                _digitBorders[i].Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHighest);
                _digitBorders[i].BorderBrush = ThemeBrushHelper.BrushFromArgb(
                    hasError
                        ? _palette.Scheme.Error
                        : (isActive ? _palette.Scheme.Primary : _palette.Scheme.OutlineVariant));
                _digitBorders[i].BorderThickness = new Thickness(isActive || hasError ? 2 : 1);
            }

            if (anyCaretActive)
            {
                if (!_caretBlinkTimer.IsEnabled)
                {
                    _caretBlinkTimer.Start();
                }
            }
            else if (_caretBlinkTimer.IsEnabled)
            {
                _caretBlinkTimer.Stop();
            }
        }
    }
}
