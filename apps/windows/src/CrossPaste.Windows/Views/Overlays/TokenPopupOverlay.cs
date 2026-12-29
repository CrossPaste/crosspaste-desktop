using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace CrossPaste.Windows;

/// <summary>
/// Top-centered floating stack of incoming Pairing v3 acceptor PIN cards inside the Main Window,
/// matching Kotlin <c>TokenView.kt</c> / <c>PairingV3TokenCards.kt</c> and absorbing macOS #93/#94
/// fixes:
/// - Transparent hit-test pass-through (<c>Background = null</c>) so clicks outside the 320 epx
///   card column pass straight through to the underlying window.
/// - Single card renders directly without a clipping <see cref="ScrollViewer"/>; multi-card stacks
///   add generous padding (<c>ShadowBleedingPadding = 28</c>) so borders/shadows never clip.
/// - Live 250ms countdown &amp; draining progress bar update in-place without rebuilding cards.
/// </summary>
internal sealed partial class TokenPopupOverlay : Grid
{
    private sealed class CardBinding
    {
        public required PairingSessionViewModel Session { get; init; }
        public required TextBlock StateText { get; init; }
        public Border? ProgressFill { get; init; }
        public double ProgressTrackWidth { get; init; }
    }

    private readonly LocaleStore _localeStore;
    private readonly DevicesStore _devicesStore;
    private readonly DispatcherTimer _countdownTimer;
    private readonly List<CardBinding> _activeBindings = new();

    private ThemePalette _palette;
    private string? _fontUri;
    private string _renderedSignature = string.Empty;
    private bool _detached;

    public TokenPopupOverlay(
        LocaleStore localeStore,
        DevicesStore devicesStore,
        ThemePalette palette,
        string? fontUri)
    {
        _localeStore = localeStore;
        _devicesStore = devicesStore;
        _palette = palette;
        _fontUri = fontUri;

        // Background MUST remain null so empty area around the 320 epx card does not intercept clicks.
        Background = null;
        Visibility = Visibility.Collapsed;

        _countdownTimer = new DispatcherTimer
        {
            Interval = TimeSpan.FromMilliseconds(250),
        };
        _countdownTimer.Tick += (_, _) => UpdateCountdowns();

        SizeChanged += (_, _) => UpdateScrollMaxHeight();
        Refresh();
    }

    public bool HasVisibleCards => Visibility == Visibility.Visible;

    public void UpdateAppearance(ThemePalette palette, string? fontUri)
    {
        if (_detached)
        {
            return;
        }

        _palette = palette;
        _fontUri = fontUri;
        _renderedSignature = string.Empty;
        Refresh();
    }

    public void Refresh()
    {
        if (_detached)
        {
            return;
        }

        var visible = PairingTokenCardLogic.VisibleTokenCardSessions(_devicesStore.Snapshot.PairingSessions);
        if (visible.Count == 0)
        {
            _renderedSignature = string.Empty;
            _activeBindings.Clear();
            Children.Clear();
            _countdownTimer.Stop();
            Visibility = Visibility.Collapsed;
            return;
        }

        var signature = BuildSignature(visible);
        if (string.Equals(signature, _renderedSignature, StringComparison.Ordinal))
        {
            UpdateCountdowns();
            return;
        }

        _renderedSignature = signature;
        _activeBindings.Clear();
        Children.Clear();

        var cardStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            HorizontalAlignment = HorizontalAlignment.Center,
        };

        var hasAnyPin = false;
        foreach (var session in visible)
        {
            var (card, binding) = BuildSessionCard(session);
            cardStack.Children.Add(card);
            _activeBindings.Add(binding);
            if (session.State == PairingSessionState.PinAvailable && !string.IsNullOrEmpty(session.Pin))
            {
                hasAnyPin = true;
            }
        }

        if (visible.Count == 1)
        {
            // Common single-card case: render directly without a clipping ScrollViewer.
            cardStack.Margin = new Thickness(0, TokenViewMetrics.TopHeaderOffset, 0, 0);
            cardStack.VerticalAlignment = VerticalAlignment.Top;
            Children.Add(cardStack);
        }
        else
        {
            var pad = TokenViewMetrics.ShadowBleedingPadding;
            cardStack.Padding = new Thickness(pad);
            var scroll = new ScrollViewer
            {
                Width = TokenViewMetrics.CardWidth + pad * 2,
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Top,
                HorizontalScrollMode = ScrollMode.Disabled,
                HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
                VerticalScrollMode = ScrollMode.Auto,
                VerticalScrollBarVisibility = ScrollBarVisibility.Hidden,
                Margin = new Thickness(0, Math.Max(0, TokenViewMetrics.TopHeaderOffset - pad / 2), 0, 8),
                Content = cardStack,
            };
            Children.Add(scroll);
            UpdateScrollMaxHeight();
        }

        Visibility = Visibility.Visible;
        UpdateCountdowns();

        if (hasAnyPin)
        {
            if (!_countdownTimer.IsEnabled)
            {
                _countdownTimer.Start();
            }
        }
        else
        {
            _countdownTimer.Stop();
        }
    }

    public void Detach()
    {
        if (_detached)
        {
            return;
        }

        _detached = true;
        _countdownTimer.Stop();
        _activeBindings.Clear();
        Children.Clear();
        Visibility = Visibility.Collapsed;
    }

    private void UpdateScrollMaxHeight()
    {
        if (Children.Count == 1 && Children[0] is ScrollViewer scroll && ActualHeight > 0)
        {
            scroll.MaxHeight = Math.Max(220, ActualHeight - 24);
        }
    }

    private (Border Card, CardBinding Binding) BuildSessionCard(PairingSessionViewModel session)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_fontUri);
        var hasVisiblePin = session.State == PairingSessionState.PinAvailable && !string.IsNullOrEmpty(session.Pin);

        var displayName = CollapseSingleLine(
            string.IsNullOrWhiteSpace(session.PeerDisplayName)
                ? session.PeerAppInstanceId
                : session.PeerDisplayName);
        var closeHelp = _localeStore.T(session.State.IsTerminal() ? "pairing_v3_dismiss" : "pairing_v3_reject");
        var statusArgb = session.State switch
        {
            PairingSessionState.Trusted => _palette.Scheme.Primary,
            PairingSessionState.Rejected
                or PairingSessionState.Cancelled
                or PairingSessionState.Expired
                or PairingSessionState.Failed => _palette.Scheme.Error,
            _ => _palette.Scheme.OnSurfaceVariant,
        };

        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 0,
            Padding = new Thickness(0, 0, 0, 12),
        };

        // Header row: centered title + trailing close button (`TokenView.kt`)
        var headerGrid = new Grid
        {
            Margin = new Thickness(12, 14, 8, 0),
        };
        headerGrid.Children.Add(new TextBlock
        {
            Text = _localeStore.T("pairing_code"),
            FontFamily = fontFamily,
            FontSize = 22,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(36, 0, 36, 0),
            MaxLines = 1,
            TextTrimming = TextTrimming.CharacterEllipsis,
        });

        var closeBtn = new Button
        {
            Width = 32,
            Height = 32,
            MinWidth = 32,
            MinHeight = 32,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(16),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            HorizontalAlignment = HorizontalAlignment.Right,
            VerticalAlignment = VerticalAlignment.Center,
            Content = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Close,
                IconSize = 16,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            },
        };
        closeBtn.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.08);
        closeBtn.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.14);
        ToolTipService.SetToolTip(closeBtn, closeHelp);
        var sessionId = session.SessionId;
        var isTerminal = session.State.IsTerminal();
        closeBtn.Click += async (_, _) =>
        {
            if (isTerminal)
            {
                _ = await _devicesStore.PairingV3DismissAsync(sessionId);
            }
            else
            {
                _ = await _devicesStore.PairingV3RejectAsync(sessionId);
            }
        };
        headerGrid.Children.Add(closeBtn);
        stack.Children.Add(headerGrid);

        // Requesting device label
        if (!string.IsNullOrEmpty(displayName))
        {
            var isolatedDevice = $"\u2068{displayName}\u2069";
            stack.Children.Add(new TextBlock
            {
                Text = _localeStore.T(
                    "pairing_v3_requesting_device",
                    ("device", isolatedDevice)),
                FontFamily = fontFamily,
                FontSize = 14,
                FontWeight = FontWeights.Medium,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
                HorizontalAlignment = HorizontalAlignment.Center,
                TextAlignment = TextAlignment.Center,
                TextWrapping = TextWrapping.Wrap,
                TextTrimming = TextTrimming.CharacterEllipsis,
                MaxLines = 2,
                Margin = new Thickness(12, 4, 12, 0),
            });
        }

        // Peer key fingerprint
        if (!string.IsNullOrEmpty(session.PeerKeyFingerprintDisplay))
        {
            stack.Children.Add(new TextBlock
            {
                Text = _localeStore.T(
                    "pairing_v3_key_fingerprint",
                    ("fingerprint", session.PeerKeyFingerprintDisplay)),
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                HorizontalAlignment = HorizontalAlignment.Center,
                TextAlignment = TextAlignment.Center,
                TextWrapping = TextWrapping.Wrap,
                Margin = new Thickness(12, 2, 12, 0),
            });
        }

        // State / countdown line
        var stateText = new TextBlock
        {
            Text = hasVisiblePin ? string.Empty : _localeStore.T(session.State.CopyKey()),
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(statusArgb),
            HorizontalAlignment = HorizontalAlignment.Center,
            TextAlignment = TextAlignment.Center,
            TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(12, 2, 12, 0),
        };
        stack.Children.Add(stateText);

        Border? progressFill = null;
        double progressTrackWidth = 0;

        if (hasVisiblePin && session.Pin is string pin)
        {
            // 6-digit OTPCodeBox (`36x48`, `12` radius, `14` spacing -> 6*36 + 5*14 = 286 inside 320 card)
            // Always LeftToRight so RTL locales (e.g. Persian) never reverse the 6-digit PIN order.
            var digitsRow = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                FlowDirection = FlowDirection.LeftToRight,
                Spacing = TokenViewMetrics.DigitBoxSpacing,
                HorizontalAlignment = HorizontalAlignment.Center,
                Margin = new Thickness(12, 12, 12, 14),
            };
            foreach (var ch in pin)
            {
                digitsRow.Children.Add(new Border
                {
                    Width = TokenViewMetrics.DigitBoxWidth,
                    Height = TokenViewMetrics.DigitBoxHeight,
                    CornerRadius = new CornerRadius(TokenViewMetrics.DigitBoxCornerRadius),
                    Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHighest),
                    BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.5),
                    BorderThickness = new Thickness(1),
                    Child = new TextBlock
                    {
                        Text = ch.ToString(),
                        FontFamily = new FontFamily("Consolas, Cascadia Mono, Courier New"),
                        FontSize = 28,
                        Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
                        HorizontalAlignment = HorizontalAlignment.Center,
                        VerticalAlignment = VerticalAlignment.Center,
                    },
                });
            }
            stack.Children.Add(digitsRow);

            // Draining progress bar (`90%` width of inner 296 epx, height `6 epx`, capsule)
            progressTrackWidth = (TokenViewMetrics.CardWidth - 24.0) * TokenViewMetrics.ProgressBarWidthRatio;
            progressFill = new Border
            {
                Width = progressTrackWidth,
                Height = TokenViewMetrics.ProgressBarHeight,
                CornerRadius = new CornerRadius(TokenViewMetrics.ProgressBarHeight / 2.0),
                Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
                HorizontalAlignment = HorizontalAlignment.Left,
            };
            var progressTrack = new Border
            {
                Width = progressTrackWidth,
                Height = TokenViewMetrics.ProgressBarHeight,
                CornerRadius = new CornerRadius(TokenViewMetrics.ProgressBarHeight / 2.0),
                Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceVariant),
                HorizontalAlignment = HorizontalAlignment.Center,
                Child = progressFill,
            };
            stack.Children.Add(progressTrack);
        }

        var card = new Border
        {
            Width = TokenViewMetrics.CardWidth,
            CornerRadius = new CornerRadius(TokenViewMetrics.CardCornerRadius),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainer),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant, _palette.IsDark ? 0.55 : 0.35),
            BorderThickness = new Thickness(1),
            Child = stack,
        };

        var binding = new CardBinding
        {
            Session = session,
            StateText = stateText,
            ProgressFill = progressFill,
            ProgressTrackWidth = progressTrackWidth,
        };
        return (card, binding);
    }

    private void UpdateCountdowns()
    {
        if (_detached || _activeBindings.Count == 0)
        {
            return;
        }

        var nowMillis = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
        foreach (var binding in _activeBindings)
        {
            var session = binding.Session;
            if (session.State != PairingSessionState.PinAvailable || string.IsNullOrEmpty(session.Pin))
            {
                continue;
            }

            var seconds = PairingTokenCardLogic.SecondsUntil(session.PinExpiresAt, nowMillis);
            var progress = PairingTokenCardLogic.PinProgress(seconds);
            binding.StateText.Text = _localeStore.T(
                "pairing_v3_expires_in",
                ("seconds", seconds.ToString()));
            if (binding.ProgressFill is not null)
            {
                binding.ProgressFill.Width = binding.ProgressTrackWidth * progress;
            }
        }
    }

    private static string CollapseSingleLine(string raw)
    {
        if (string.IsNullOrWhiteSpace(raw))
        {
            return string.Empty;
        }

        var parts = raw.Split(
            new[] { '\r', '\n', '\u0085', '\u2028', '\u2029' },
            StringSplitOptions.RemoveEmptyEntries);
        var cleaned = parts
            .Select(static p => p.Trim())
            .Where(static p => p.Length > 0);
        return string.Join(' ', cleaned);
    }

    private static string BuildSignature(IReadOnlyList<PairingSessionViewModel> sessions)
    {
        return string.Join(
            '|',
            sessions.Select(static s =>
                $"{s.SessionId}:{s.State}:{s.TokenGeneration}:{s.Pin}:{s.PinExpiresAt}:{s.PeerDisplayName}:{s.PeerKeyFingerprintDisplay}"));
    }
}
