using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.System;

namespace CrossPaste.Windows;

/// <summary>
/// Full-window centered modal overlay inside <see cref="CrossPasteMainWindow"/> hosting:
/// - Two-step email verification sign-in flow (email input -> 6-box strictly LTR code input)
/// - Removed-from-account alert when the server revoked this device or deleted the account
/// - Remove-device and delete-account destructive confirmation dialogs
/// </summary>
internal sealed partial class AccountModalOverlay : Grid
{
    private enum ActiveMode
    {
        None,
        SignInEmail,
        SignInCode,
        RemovedNotice,
        ConfirmRemoveDevice,
        ConfirmDeleteAccount,
    }

    private readonly LocaleStore _localeStore;
    private readonly AccountStore _accountStore;
    private readonly Border _scrim;
    private readonly Grid _cardHost;

    private ThemePalette _palette;
    private string? _fontUri;
    private ulong _appliedLocaleRevision;
    private bool _wasOpen;
    private bool _detached;

    private ActiveMode _renderedMode = ActiveMode.None;
    private AccountDeviceViewModel? _pendingRemoveDevice;
    private bool _confirmingDeleteAccount;
    private Control? _primaryFocusTarget;

    // Live references for in-place sign-in updates (so TextBox focus & caret stay intact)
    private TextBox? _emailInputBox;
    private DialogButtonHandle? _sendCodeButton;
    private TextBlock? _signInErrorText;
    private bool _suppressEmailChange;

    private TextBox? _hiddenCodeBox;
    private Border[]? _codeDigitBorders;
    private TextBlock[]? _codeDigitTexts;
    private Border[]? _codeDigitCarets;
    private TextBlock? _codeSubtitleText;
    private Button? _changeEmailButton;
    private TextBlock? _changeEmailLabel;
    private Button? _resendCodeButton;
    private TextBlock? _resendCodeLabel;
    private DialogButtonHandle? _verifyCodeButton;
    private bool _codeFieldFocused;
    private bool _suppressCodeChange;

    public AccountModalOverlay(
        LocaleStore localeStore,
        AccountStore accountStore,
        ThemePalette palette,
        string? fontUri)
    {
        _localeStore = localeStore;
        _accountStore = accountStore;
        _palette = palette;
        _fontUri = fontUri;
        _appliedLocaleRevision = localeStore.Snapshot.Revision;

        Visibility = Visibility.Collapsed;
        IsHitTestVisible = false;

        _scrim = new Border
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };
        _scrim.Tapped += (_, _) => HandleBackdropClick();

        _cardHost = new Grid
        {
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            TabFocusNavigation = KeyboardNavigationMode.Cycle,
            XYFocusKeyboardNavigation = XYFocusKeyboardNavigationMode.Enabled,
        };
        _cardHost.PreviewKeyDown += OnOverlayPreviewKeyDown;

        Children.Add(_scrim);
        Children.Add(_cardHost);

        _accountStore.StateChanged += OnAccountStateChanged;
        ApplyScrimBrush();
        Refresh();
    }

    public event Action<bool>? ModalOpenChanged;

    public bool IsModalOpen => ResolveTargetMode() != ActiveMode.None;

    public void ShowRemoveDeviceConfirm(AccountDeviceViewModel device)
    {
        if (_detached)
        {
            return;
        }
        _confirmingDeleteAccount = false;
        _pendingRemoveDevice = device;
        Refresh(forceRebuild: true);
    }

    public void ShowDeleteAccountConfirm()
    {
        if (_detached)
        {
            return;
        }
        _pendingRemoveDevice = null;
        _confirmingDeleteAccount = true;
        Refresh(forceRebuild: true);
    }

    public void DismissLocalConfirms()
    {
        if (_pendingRemoveDevice is not null || _confirmingDeleteAccount)
        {
            _pendingRemoveDevice = null;
            _confirmingDeleteAccount = false;
            Refresh(forceRebuild: true);
        }
    }

    public void UpdateAppearance(ThemePalette palette, string? fontUri)
    {
        _palette = palette;
        _fontUri = fontUri;
        _appliedLocaleRevision = _localeStore.Snapshot.Revision;
        ApplyScrimBrush();
        if (IsModalOpen)
        {
            Refresh(forceRebuild: true);
        }
    }

    public void FocusActiveModal()
    {
        if (_detached || !IsModalOpen)
        {
            return;
        }
        if (_primaryFocusTarget is not null && _primaryFocusTarget.IsEnabled)
        {
            _ = _primaryFocusTarget.Focus(FocusState.Programmatic);
        }
    }

    public void Refresh(bool forceRebuild = false)
    {
        if (_detached)
        {
            return;
        }

        if (!_accountStore.Snapshot.SignedIn
            && (_pendingRemoveDevice is not null || _confirmingDeleteAccount))
        {
            _pendingRemoveDevice = null;
            _confirmingDeleteAccount = false;
        }

        var localeChanged = _appliedLocaleRevision != _localeStore.Snapshot.Revision;
        if (localeChanged)
        {
            _appliedLocaleRevision = _localeStore.Snapshot.Revision;
            forceRebuild = true;
        }

        var nextMode = ResolveTargetMode();
        var isOpen = nextMode != ActiveMode.None;
        Visibility = isOpen ? Visibility.Visible : Visibility.Collapsed;
        IsHitTestVisible = isOpen;

        if (!isOpen)
        {
            ClearRenderedCard();
            _renderedMode = ActiveMode.None;
        }
        else if (!forceRebuild && nextMode == _renderedMode && _cardHost.Children.Count > 0)
        {
            SyncRenderedModeInPlace(nextMode);
        }
        else
        {
            ClearRenderedCard();
            _renderedMode = nextMode;
            var card = nextMode switch
            {
                ActiveMode.SignInEmail => BuildEmailInputCard(),
                ActiveMode.SignInCode => BuildCodeInputCard(),
                ActiveMode.RemovedNotice => BuildRemovedNoticeCard(),
                ActiveMode.ConfirmRemoveDevice when _pendingRemoveDevice is not null =>
                    BuildRemoveDeviceConfirmCard(_pendingRemoveDevice),
                ActiveMode.ConfirmDeleteAccount => BuildDeleteAccountConfirmCard(),
                _ => null,
            };

            if (card is not null)
            {
                _cardHost.Children.Add(card);
                SyncRenderedModeInPlace(nextMode);
                DispatcherQueue.TryEnqueue(FocusActiveModal);
            }
        }

        if (isOpen != _wasOpen)
        {
            _wasOpen = isOpen;
            ModalOpenChanged?.Invoke(isOpen);
        }
    }

    public void Detach()
    {
        if (_detached)
        {
            return;
        }
        _detached = true;
        _accountStore.StateChanged -= OnAccountStateChanged;
        _cardHost.PreviewKeyDown -= OnOverlayPreviewKeyDown;
        ClearRenderedCard();
    }

    private ActiveMode ResolveTargetMode()
    {
        if (_accountStore.IsSignInModalVisible)
        {
            return _accountStore.EmailStep == AccountEmailSignInStep.CodeInput
                ? ActiveMode.SignInCode
                : ActiveMode.SignInEmail;
        }
        if (_pendingRemoveDevice is not null)
        {
            return ActiveMode.ConfirmRemoveDevice;
        }
        if (_confirmingDeleteAccount)
        {
            return ActiveMode.ConfirmDeleteAccount;
        }
        if (_accountStore.Snapshot.RemovedFromAccount)
        {
            return ActiveMode.RemovedNotice;
        }
        return ActiveMode.None;
    }

    private void OnAccountStateChanged()
    {
        if (!_detached)
        {
            Refresh();
        }
    }

    private void ApplyScrimBrush()
    {
        _scrim.Background = new SolidColorBrush(Colors.Black)
        {
            Opacity = _palette.IsDark ? 0.55 : 0.32,
        };
    }

    private void HandleBackdropClick()
    {
        switch (ResolveTargetMode())
        {
            case ActiveMode.SignInEmail:
            case ActiveMode.SignInCode:
                _accountStore.CloseSignInModal();
                break;
            case ActiveMode.RemovedNotice:
                _accountStore.DismissRemovedNotice();
                break;
            case ActiveMode.ConfirmRemoveDevice:
            case ActiveMode.ConfirmDeleteAccount:
                DismissLocalConfirms();
                break;
        }
    }

    private void OnOverlayPreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Escape && IsModalOpen)
        {
            e.Handled = true;
            HandleBackdropClick();
        }
    }

    private void ClearRenderedCard()
    {
        _cardHost.Children.Clear();
        _primaryFocusTarget = null;
        _emailInputBox = null;
        _sendCodeButton = null;
        _signInErrorText = null;
        _hiddenCodeBox = null;
        _codeDigitBorders = null;
        _codeDigitTexts = null;
        _codeDigitCarets = null;
        _codeSubtitleText = null;
        _changeEmailButton = null;
        _changeEmailLabel = null;
        _resendCodeButton = null;
        _resendCodeLabel = null;
        _verifyCodeButton = null;
        _codeFieldFocused = false;
    }

    private void SyncRenderedModeInPlace(ActiveMode mode)
    {
        if (mode == ActiveMode.SignInEmail)
        {
            if (_emailInputBox is not null)
            {
                if (!string.Equals(_emailInputBox.Text, _accountStore.EmailInput, StringComparison.Ordinal))
                {
                    _suppressEmailChange = true;
                    try
                    {
                        _emailInputBox.Text = _accountStore.EmailInput;
                        _emailInputBox.SelectionStart = _emailInputBox.Text.Length;
                    }
                    finally
                    {
                        _suppressEmailChange = false;
                    }
                }
                _emailInputBox.IsEnabled = !_accountStore.SignInBusy;
            }
            if (_sendCodeButton is not null)
            {
                _sendCodeButton.IsEnabled = _accountStore.IsEmailInputValid && !_accountStore.SignInBusy;
                _sendCodeButton.IsLoading = _accountStore.SignInBusy;
            }
            UpdateErrorText(_signInErrorText, _accountStore.SignInError);
        }
        else if (mode == ActiveMode.SignInCode)
        {
            if (_codeSubtitleText is not null)
            {
                _codeSubtitleText.Text = _localeStore.T(
                    "account_email_code_sent_to",
                    ("email", _accountStore.NormalizedEmail));
            }
            if (_hiddenCodeBox is not null)
            {
                if (!string.Equals(_hiddenCodeBox.Text, _accountStore.CodeInput, StringComparison.Ordinal))
                {
                    _suppressCodeChange = true;
                    try
                    {
                        _hiddenCodeBox.Text = _accountStore.CodeInput;
                        _hiddenCodeBox.SelectionStart = _hiddenCodeBox.Text.Length;
                    }
                    finally
                    {
                        _suppressCodeChange = false;
                    }
                }
                _hiddenCodeBox.IsEnabled = !_accountStore.SignInBusy;
            }
            SyncCodeBoxesVisuals();
            if (_changeEmailButton is not null && _changeEmailLabel is not null)
            {
                _changeEmailButton.IsEnabled = !_accountStore.SignInBusy;
                _changeEmailLabel.Foreground = _accountStore.SignInBusy
                    ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant, 0.45)
                    : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary);
            }
            if (_resendCodeButton is not null && _resendCodeLabel is not null)
            {
                var remaining = _accountStore.ResendRemainingSeconds;
                var disabled = _accountStore.SignInBusy || remaining > 0;
                _resendCodeButton.IsEnabled = !disabled;
                _resendCodeLabel.Text = remaining > 0
                    ? _localeStore.T("account_email_resend_countdown", ("seconds", remaining.ToString()))
                    : _localeStore.T("account_email_resend_code");
                _resendCodeLabel.Foreground = disabled
                    ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant, 0.55)
                    : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary);
            }
            if (_verifyCodeButton is not null)
            {
                _verifyCodeButton.IsEnabled = _accountStore.IsCodeInputComplete && !_accountStore.SignInBusy;
                _verifyCodeButton.IsLoading = _accountStore.SignInBusy;
            }
            UpdateErrorText(_signInErrorText, _accountStore.SignInError);
        }
    }

    private static void UpdateErrorText(TextBlock? target, string? message)
    {
        if (target is null)
        {
            return;
        }
        if (string.IsNullOrWhiteSpace(message))
        {
            target.Text = string.Empty;
            target.Visibility = Visibility.Collapsed;
        }
        else
        {
            target.Text = message;
            target.Visibility = Visibility.Visible;
        }
    }

    private Grid BuildModalHeaderBar(bool showBack, Action onBack, Action onClose)
    {
        var bar = new Grid();
        bar.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        bar.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        bar.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        if (showBack)
        {
            var backBtn = CreateChromeIconButton(CrossPasteIcon.ArrowBack, _localeStore.T("back"), onBack);
            Grid.SetColumn(backBtn, 0);
            bar.Children.Add(backBtn);
        }

        var closeBtn = CreateChromeIconButton(CrossPasteIcon.Close, _localeStore.T("close"), onClose);
        Grid.SetColumn(closeBtn, 2);
        bar.Children.Add(closeBtn);
        return bar;
    }

    private Button CreateChromeIconButton(CrossPasteIcon icon, string tooltip, Action onClick)
    {
        var btn = new Button
        {
            Width = 30,
            Height = 30,
            MinWidth = 30,
            MinHeight = 30,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(15),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            Content = new CrossPasteIconView
            {
                Icon = icon,
                IconSize = 18,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            },
        };
        btn.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.08);
        btn.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.14);
        ToolTipService.SetToolTip(btn, tooltip);
        btn.Click += (_, _) => onClick();
        return btn;
    }

    private Border BuildEmailInputCard()
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);

        var headerBar = BuildModalHeaderBar(
            showBack: false,
            onBack: () => { },
            onClose: () => _accountStore.CloseSignInModal());

        var iconBadge = new Border
        {
            Width = 36,
            Height = 36,
            CornerRadius = new CornerRadius(10),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer),
            Child = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Mail,
                IconSize = 20,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnPrimaryContainer),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };

        var titleRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 12,
            VerticalAlignment = VerticalAlignment.Center,
        };
        titleRow.Children.Add(iconBadge);
        titleRow.Children.Add(new TextBlock
        {
            Text = _localeStore.T("account_email_sign_in_title"),
            FontFamily = fontFamily,
            FontSize = 18,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            VerticalAlignment = VerticalAlignment.Center,
            TextWrapping = TextWrapping.Wrap,
        });

        var desc = new TextBlock
        {
            Text = _localeStore.T("account_email_sign_in_message"),
            FontFamily = fontFamily,
            FontSize = 13,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        };

        var fieldHandle = DialogComponents.CreateDialogTextField(
            palette: _palette,
            fontUri: _fontUri,
            label: _localeStore.T("account_provider_email"),
            placeholder: _localeStore.T("account_email_placeholder"),
            initialText: _accountStore.EmailInput,
            onTextChanged: next =>
            {
                if (!_suppressEmailChange)
                {
                    _accountStore.UpdateEmailInput(next);
                }
            },
            onSubmit: () =>
            {
                if (_accountStore.IsEmailInputValid && !_accountStore.SignInBusy)
                {
                    _accountStore.SendEmailCode(isResend: false);
                }
            });
        _emailInputBox = fieldHandle.Input;
        _primaryFocusTarget = fieldHandle.Input;

        var errorText = new TextBlock
        {
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error),
            TextWrapping = TextWrapping.Wrap,
            Visibility = Visibility.Collapsed,
        };
        _signInErrorText = errorText;

        var sendBtn = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("account_email_send_code"),
            CrossPasteDialogButtonType.Filled,
            () => _accountStore.SendEmailCode(isResend: false),
            isEnabled: _accountStore.IsEmailInputValid && !_accountStore.SignInBusy,
            isLoading: _accountStore.SignInBusy);
        _sendCodeButton = sendBtn;

        var actionRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            HorizontalAlignment = HorizontalAlignment.Right,
        };
        actionRow.Children.Add(sendBtn.Button);

        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 14,
        };
        stack.Children.Add(headerBar);
        stack.Children.Add(titleRow);
        stack.Children.Add(desc);
        stack.Children.Add(fieldHandle.Container);
        stack.Children.Add(errorText);
        stack.Children.Add(actionRow);

        return DialogComponents.CreateModalCard(
            _palette,
            stack,
            width: DialogComponents.StandardDialogWidth,
            padding: 24.0);
    }

    private Border BuildCodeInputCard()
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);

        var headerBar = BuildModalHeaderBar(
            showBack: true,
            onBack: () => _accountStore.BackToEmailInput(),
            onClose: () => _accountStore.CloseSignInModal());

        var title = new TextBlock
        {
            Text = _localeStore.T("account_email_code_title"),
            FontFamily = fontFamily,
            FontSize = 18,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        };

        var subtitle = new TextBlock
        {
            Text = _localeStore.T("account_email_code_sent_to", ("email", _accountStore.NormalizedEmail)),
            FontFamily = fontFamily,
            FontSize = 13,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        };
        _codeSubtitleText = subtitle;

        // Strictly LTR 6-box verification code input matching PairingV3DialogController
        var boxesGrid = new Grid
        {
            FlowDirection = FlowDirection.LeftToRight,
        };
        for (var i = 0; i < 6; i++)
        {
            boxesGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(TokenViewMetrics.DigitBoxWidth) });
            if (i < 5)
            {
                boxesGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            }
        }

        _codeDigitBorders = new Border[6];
        _codeDigitTexts = new TextBlock[6];
        _codeDigitCarets = new Border[6];
        for (var i = 0; i < 6; i++)
        {
            var digitText = new TextBlock
            {
                FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
                FontSize = 24,
                FontWeight = FontWeights.SemiBold,
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            };
            var caret = new Border
            {
                Width = 1.5,
                Height = 22,
                CornerRadius = new CornerRadius(0.75),
                Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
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
                Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHighest),
                BorderThickness = new Thickness(1),
                Child = boxContent,
            };
            Grid.SetColumn(box, i * 2);
            boxesGrid.Children.Add(box);
            _codeDigitBorders[i] = box;
            _codeDigitTexts[i] = digitText;
            _codeDigitCarets[i] = caret;
        }

        var codeScope = new InputScope();
        codeScope.Names.Add(new InputScopeName(InputScopeNameValue.Number));

        var hiddenBox = new TextBox
        {
            Style = Application.Current.Resources["CrossPasteHiddenPinTextBoxStyle"] as Style,
            Text = _accountStore.CodeInput,
            FlowDirection = FlowDirection.LeftToRight,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
            Height = TokenViewMetrics.DigitBoxHeight,
            MinWidth = 0,
            MinHeight = TokenViewMetrics.DigitBoxHeight,
            MaxLength = 0,
            Opacity = 0.0,
            InputScope = codeScope,
            SelectionFlyout = null,
            ContextFlyout = null,
            BorderThickness = new Thickness(0),
            Padding = new Thickness(0),
        };
        hiddenBox.GotFocus += (_, _) =>
        {
            _codeFieldFocused = true;
            hiddenBox.SelectionStart = hiddenBox.Text.Length;
            hiddenBox.SelectionLength = 0;
            SyncCodeBoxesVisuals();
        };
        hiddenBox.LostFocus += (_, _) =>
        {
            _codeFieldFocused = false;
            SyncCodeBoxesVisuals();
        };
        hiddenBox.TextChanged += (_, _) =>
        {
            if (_suppressCodeChange)
            {
                return;
            }
            _accountStore.UpdateCodeInput(hiddenBox.Text);
        };
        hiddenBox.KeyDown += (_, e) =>
        {
            if (e.Key == VirtualKey.Enter && _accountStore.IsCodeInputComplete && !_accountStore.SignInBusy)
            {
                e.Handled = true;
                _accountStore.VerifyEmailCode();
            }
        };
        _hiddenCodeBox = hiddenBox;
        _primaryFocusTarget = hiddenBox;

        var codeRowHost = new Grid
        {
            FlowDirection = FlowDirection.LeftToRight,
            Background = new SolidColorBrush(Colors.Transparent),
        };
        codeRowHost.Children.Add(boxesGrid);
        codeRowHost.Children.Add(hiddenBox);
        codeRowHost.Tapped += (_, e) =>
        {
            e.Handled = true;
            if (!_accountStore.SignInBusy)
            {
                _ = hiddenBox.Focus(FocusState.Programmatic);
            }
        };

        var changeEmailLabel = new TextBlock
        {
            Text = _localeStore.T("account_email_change"),
            FontFamily = fontFamily,
            FontSize = 12,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
        };
        var changeEmailBtn = CreateInlineLinkButton(changeEmailLabel, () => _accountStore.BackToEmailInput());
        _changeEmailButton = changeEmailBtn;
        _changeEmailLabel = changeEmailLabel;

        var resendLabel = new TextBlock
        {
            Text = _localeStore.T("account_email_resend_code"),
            FontFamily = fontFamily,
            FontSize = 12,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
        };
        var resendBtn = CreateInlineLinkButton(resendLabel, () => _accountStore.SendEmailCode(isResend: true));
        _resendCodeButton = resendBtn;
        _resendCodeLabel = resendLabel;

        var linksRow = new Grid();
        linksRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        linksRow.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        linksRow.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        Grid.SetColumn(changeEmailBtn, 0);
        Grid.SetColumn(resendBtn, 2);
        linksRow.Children.Add(changeEmailBtn);
        linksRow.Children.Add(resendBtn);

        var errorText = new TextBlock
        {
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error),
            TextWrapping = TextWrapping.Wrap,
            Visibility = Visibility.Collapsed,
        };
        _signInErrorText = errorText;

        var verifyBtn = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("account_sign_in"),
            CrossPasteDialogButtonType.Filled,
            () => _accountStore.VerifyEmailCode(),
            isEnabled: _accountStore.IsCodeInputComplete && !_accountStore.SignInBusy,
            isLoading: _accountStore.SignInBusy);
        _verifyCodeButton = verifyBtn;

        var actionRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            HorizontalAlignment = HorizontalAlignment.Right,
        };
        actionRow.Children.Add(verifyBtn.Button);

        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 14,
        };
        stack.Children.Add(headerBar);
        stack.Children.Add(title);
        stack.Children.Add(subtitle);
        stack.Children.Add(codeRowHost);
        stack.Children.Add(linksRow);
        stack.Children.Add(errorText);
        stack.Children.Add(actionRow);

        return DialogComponents.CreateModalCard(
            _palette,
            stack,
            width: DialogComponents.StandardDialogWidth,
            padding: 24.0);
    }

    private void SyncCodeBoxesVisuals()
    {
        if (_codeDigitBorders is null || _codeDigitTexts is null || _codeDigitCarets is null)
        {
            return;
        }

        var code = _accountStore.CodeInput;
        var hasError = !string.IsNullOrWhiteSpace(_accountStore.SignInError);
        var busy = _accountStore.SignInBusy;
        var activeIndex = Math.Min(code.Length, 5);

        for (var i = 0; i < 6; i++)
        {
            var hasChar = i < code.Length;
            var isActive = _codeFieldFocused && !busy && i == activeIndex;
            _codeDigitTexts[i].Text = hasChar ? code[i].ToString() : string.Empty;
            _codeDigitTexts[i].Foreground = ThemeBrushHelper.BrushFromArgb(
                hasError ? _palette.Scheme.Error : _palette.Scheme.Primary);

            _codeDigitBorders[i].Opacity = busy ? 0.55 : 1.0;
            _codeDigitBorders[i].BorderBrush = ThemeBrushHelper.BrushFromArgb(
                hasError
                    ? _palette.Scheme.Error
                    : (isActive ? _palette.Scheme.Primary : _palette.Scheme.OutlineVariant));
            _codeDigitBorders[i].BorderThickness = new Thickness(hasError || isActive ? 1.5 : 1.0);
            _codeDigitCarets[i].Visibility = (isActive && !hasChar && !hasError)
                ? Visibility.Visible
                : Visibility.Collapsed;
        }
    }

    private Button CreateInlineLinkButton(TextBlock label, Action onClick)
    {
        var btn = new Button
        {
            Padding = new Thickness(4, 2, 4, 2),
            MinWidth = 0,
            MinHeight = 24,
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            Content = label,
        };
        btn.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.08);
        btn.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.14);
        btn.Resources["ButtonBackgroundDisabled"] = new SolidColorBrush(Colors.Transparent);
        btn.Click += (_, _) => onClick();
        return btn;
    }

    private Border BuildRemovedNoticeCard()
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);

        var closeBtn = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("close"),
            CrossPasteDialogButtonType.Filled,
            () => _accountStore.DismissRemovedNotice());
        _primaryFocusTarget = closeBtn.Button;

        var actions = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            HorizontalAlignment = HorizontalAlignment.Right,
        };
        actions.Children.Add(closeBtn.Button);

        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 14,
        };
        stack.Children.Add(new TextBlock
        {
            Text = _localeStore.T("account_removed_title"),
            FontFamily = fontFamily,
            FontSize = 18,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        });
        stack.Children.Add(new TextBlock
        {
            Text = _localeStore.T("account_removed_message"),
            FontFamily = fontFamily,
            FontSize = 13,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });
        stack.Children.Add(actions);

        return DialogComponents.CreateModalCard(_palette, stack, width: 360.0, padding: 24.0);
    }

    private Border BuildRemoveDeviceConfirmCard(AccountDeviceViewModel device) =>
        BuildDestructiveConfirmCard(
            title: _localeStore.T("account_device_remove_confirm_title"),
            message: _localeStore.T("account_device_remove_confirm_message"),
            confirmLabel: _localeStore.T("remove"),
            onConfirm: () =>
            {
                var deviceId = device.DeviceId;
                DismissLocalConfirms();
                _accountStore.RemoveDevice(deviceId);
            });

    private Border BuildDeleteAccountConfirmCard() =>
        BuildDestructiveConfirmCard(
            title: _localeStore.T("account_delete_confirm_title"),
            message: _localeStore.T("account_delete_confirm_message"),
            confirmLabel: _localeStore.T("account_delete"),
            onConfirm: () =>
            {
                DismissLocalConfirms();
                _accountStore.DeleteAccount();
            });

    private Border BuildDestructiveConfirmCard(
        string title,
        string message,
        string confirmLabel,
        Action onConfirm)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);

        var cancelBtn = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            _localeStore.T("cancel"),
            CrossPasteDialogButtonType.Text,
            DismissLocalConfirms);
        var confirmBtn = DialogComponents.CreateDialogButton(
            _palette,
            _fontUri,
            confirmLabel,
            CrossPasteDialogButtonType.Error,
            onConfirm);
        _primaryFocusTarget = cancelBtn.Button;

        var actions = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 8,
            HorizontalAlignment = HorizontalAlignment.Right,
        };
        actions.Children.Add(cancelBtn.Button);
        actions.Children.Add(confirmBtn.Button);

        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 14,
        };
        stack.Children.Add(new TextBlock
        {
            Text = title,
            FontFamily = fontFamily,
            FontSize = 17,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        });
        stack.Children.Add(new TextBlock
        {
            Text = message,
            FontFamily = fontFamily,
            FontSize = 13,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
        });
        stack.Children.Add(actions);

        return DialogComponents.CreateModalCard(_palette, stack, width: 360.0, padding: 24.0);
    }
}
