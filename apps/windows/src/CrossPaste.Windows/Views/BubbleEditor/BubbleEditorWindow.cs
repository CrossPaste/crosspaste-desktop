using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Input;
using Microsoft.UI.Text;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.ApplicationModel.DataTransfer;
using Windows.Foundation;
using Windows.System;
using Windows.UI.Core;
using WinRT.Interop;
using XamlPath = Microsoft.UI.Xaml.Shapes.Path;

namespace CrossPaste.Windows;

/// <summary>
/// Native WinUI 3 speech-bubble editor window (<c>CrossPaste Editor</c>, <c>480 × 360</c> body +
/// <c>24 × 12</c> downward tail), porting Kotlin <c>BubbleWindow.kt</c>,
/// <c>PasteTextEditContentView.kt</c>, <c>PasteHtmlEditContentView.kt</c>, and
/// <c>EditContentCommon.kt</c> 1:1.
/// </summary>
internal sealed class BubbleEditorWindow : Window
{
    private const VirtualKey VkProcessKey = (VirtualKey)229;

    private readonly BubbleEditorStore _store;
    private readonly LocaleStore _localeStore;
    private readonly IUiDispatcher _dispatcher;
    private readonly nint _ownerSearchHwnd;
    private readonly Func<nint> _getManagementHwnd;

    private readonly nint _hwnd;
    private readonly Grid _rootGrid;
    private readonly XamlPath _backgroundPath;
    private readonly XamlPath _borderPath;
    private readonly XamlPath _attentionFlashPath;
    private readonly Grid _bodyHost;

    private ThemePalette _palette;
    private string? _fontUri;
    private double _tailCenterFraction = 0.5;
    private PixelRect _lastWindowRect;
    private double _lastDpiScale = 1.0;

    private bool _isVisible;
    private bool _isClosing;
    private bool _isClosingForShutdown;
    private bool _ignoreFocusLoss;
    private bool _pendingFocusLossCheck;
    private nint _pendingNextActiveHwnd;
    private CancellationTokenSource? _gracePeriodCts;
    private CancellationTokenSource? _attentionCts;
    private CancellationTokenSource? _richDebounceCts;

    // Active plain-text session controls & history
    private TextBox? _plainTextBox;
    private string _plainOriginalText = string.Empty;
    private TextDeltaHistory? _plainHistory;
    private bool _suppressPlainTextChanged;

    // Active HTML rich-text session controls & history
    private Border? _richEditorContainer;
    private RichEditBox? _richEditBox;
    private RichTextDocument? _richSavedDocument;
    private RichTextDocument? _richCurrentDocument;
    private EditHistoryStack<RichTextDocument>? _richHistory;
    private bool _richInitialDocumentLoaded;
    private bool _richHasSessionBaseline;
    private bool _richHasPendingReadback;
    private string? _richProgrammaticBaselinePlainText;
    private bool _richAppliedThemeIsDark;
    private uint _richAppliedTextArgb;
    private uint? _richAutoForegroundRgb;
    private string? _richAppliedFontUri;
    private int _richPendingCaretPosition;
    private bool _suppressRichTextChanged;

    // Shared toolbar button references for live enable/active updates
    private Border? _toolbarPill;
    private Button? _boldButton;
    private Button? _italicButton;
    private Button? _underlineButton;
    private Button? _strikeButton;
    private Button? _undoButton;
    private Button? _redoButton;
    private Button? _saveFab;
    private CrossPasteIconView? _saveFabIcon;
    private CrossPasteIconView? _undoIcon;
    private CrossPasteIconView? _redoIcon;
    private CrossPasteIconView? _closeIcon;
    private bool _isSaveHovered;

    // Session identity currently mounted into _bodyHost
    private string? _mountedSessionKey;

    public BubbleEditorWindow(
        BubbleEditorStore store,
        LocaleStore localeStore,
        IUiDispatcher dispatcher,
        nint ownerSearchHwnd,
        Func<nint> getManagementHwnd,
        ThemePalette initialPalette,
        string? initialFontUri)
    {
        _store = store;
        _localeStore = localeStore;
        _dispatcher = dispatcher;
        _ownerSearchHwnd = ownerSearchHwnd;
        _getManagementHwnd = getManagementHwnd;
        _palette = initialPalette;
        _fontUri = initialFontUri;

        Title = BubbleWindowMetrics.WindowTitle;

        _backgroundPath = new XamlPath
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };

        _bodyHost = new Grid
        {
            Margin = new Thickness(
                BubbleWindowMetrics.BodyContentPadding,
                BubbleWindowMetrics.BodyContentPadding,
                BubbleWindowMetrics.BodyContentPadding,
                BubbleWindowMetrics.BodyContentPadding + BubbleWindowMetrics.TailHeight),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };

        _borderPath = new XamlPath
        {
            StrokeThickness = 1.0,
            IsHitTestVisible = false,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };

        _attentionFlashPath = new XamlPath
        {
            // Drawn at 2× visible stroke width so the clipped window silhouette shows exact 2 epx.
            StrokeThickness = BubbleWindowMetrics.AttentionFlashStrokeWidth * 2.0,
            Opacity = 0.0,
            IsHitTestVisible = false,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };

        // Keep the outer bubble shell in physical left-to-right coordinates so the XAML bubble
        // silhouette and Win32 GDI SetWindowRgn stay aligned in RTL locales; RTL is applied only
        // to the inner editor host (_bodyHost). Stretch edge-to-edge so fractional DPI rounding
        // never exposes the raw white WinUI window surface along the bubble perimeter.
        _rootGrid = new Grid
        {
            FlowDirection = FlowDirection.LeftToRight,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };
        _rootGrid.Children.Add(_backgroundPath);
        _rootGrid.Children.Add(_bodyHost);
        _rootGrid.Children.Add(_borderPath);
        _rootGrid.Children.Add(_attentionFlashPath);
        _rootGrid.PreviewKeyDown += RootGrid_PreviewKeyDown;

        Content = _rootGrid;

        _hwnd = WindowNative.GetWindowHandle(this);
        ConfigureBubbleWindow();
        Win32Interop.InstallWindowMessageHook(_hwnd, HandleWindowMessage);

        _store.StateChanged += OnStoreStateChanged;
        UpdateBubblePaths();
        ApplyAppearance(_palette, _fontUri);
    }

    public nint Hwnd => _hwnd;
    public bool IsWindowVisible => _isVisible;

    /// <summary>
    /// Raised when the user closes the bubble via Esc / Close / Save so the Search Window can
    /// reclaim keyboard focus when <c>restoreSearchFocus</c> is <c>true</c>.
    /// </summary>
    public event Action<bool>? ClosedBubble;

    /// <summary>
    /// Raised when focus moves to an external application (neither Search Window nor Main Window)
    /// so both the bubble and Search Window dismiss together.
    /// </summary>
    public event Action? FocusLostToExternalApp;

    public void ShowForPaste(
        long pasteId,
        ICrossPasteHost host,
        PixelRect searchWindowPixelRect,
        double dpiScale,
        double? itemCenterXDip,
        PixelRect workAreaPixelRect,
        ThemePalette palette,
        string? fontUri)
    {
        if (_isClosingForShutdown)
        {
            return;
        }

        _isClosing = false;
        CancelAttentionAnimation();
        CancelRichDebounce();
        ResetMountedEditorState();

        ApplyAppearance(palette, fontUri);
        UpdateAnchor(searchWindowPixelRect, dpiScale, itemCenterXDip, workAreaPixelRect, showAndActivate: true);

        BeginFocusLossGracePeriod();
        _isVisible = true;
        _store.Open(pasteId, host);
    }

    public void UpdateAnchor(
        PixelRect searchWindowPixelRect,
        double dpiScale,
        double? itemCenterXDip,
        PixelRect workAreaPixelRect,
        bool showAndActivate = false)
    {
        if (_isClosingForShutdown)
        {
            return;
        }

        var placement = BubbleWindowMetrics.ComputePlacement(
            searchWindowPixelRect,
            dpiScale,
            itemCenterXDip,
            workAreaPixelRect);

        _lastWindowRect = placement.WindowRect;
        _lastDpiScale = dpiScale > 0 ? dpiScale : 1.0;
        _tailCenterFraction = placement.TailCenterFraction;
        _store.TailCenterFraction = placement.TailCenterFraction;

        UpdateBubblePaths();

        if (showAndActivate || _isVisible)
        {
            Win32Interop.ApplyBubbleWindowStyle(_hwnd, _ownerSearchHwnd);
            ApplyBubbleRegion(_lastWindowRect, _lastDpiScale, _tailCenterFraction);
            Win32Interop.PositionBubbleWindow(_hwnd, _lastWindowRect, show: showAndActivate, activate: showAndActivate);
            if (showAndActivate)
            {
                Activate();
                // WinUI 3 can re-assert default non-client frame attributes on first activation;
                // re-apply borderless styles and region immediately after Activate().
                Win32Interop.ApplyBubbleWindowStyle(_hwnd, _ownerSearchHwnd);
                ApplyBubbleRegion(_lastWindowRect, _lastDpiScale, _tailCenterFraction);
            }
        }
        else
        {
            ApplyBubbleRegion(_lastWindowRect, _lastDpiScale, _tailCenterFraction);
        }
    }

    public void HideBubble(bool restoreSearchFocus)
    {
        if (!_isVisible && !_store.IsOpen)
        {
            return;
        }

        _isClosing = true;
        CancelGracePeriod();
        CancelAttentionAnimation();
        CancelRichDebounce();
        _ignoreFocusLoss = false;
        _pendingFocusLossCheck = false;
        _pendingNextActiveHwnd = 0;
        _attentionFlashPath.Opacity = 0.0;

        _store.Close();
        ResetMountedEditorState();

        _isVisible = false;
        Win32Interop.ShowWindow(_hwnd, Win32Interop.SwHide);
        _isClosing = false;

        ClosedBubble?.Invoke(restoreSearchFocus);
    }

    /// <summary>
    /// Modal attention cue when the user clicks or types in the blocked Search Window while the
    /// bubble is open: system beep, raise and focus bubble, and pulse outline twice (90 ms each).
    /// </summary>
    public void RequestAttention()
    {
        if (!_isVisible || _isClosingForShutdown)
        {
            return;
        }

        Win32Interop.PlayAttentionBeep();
        Win32Interop.RaiseAndFocusBubbleWindow(_hwnd);
        Activate();
        FocusActiveEditor();

        CancelAttentionAnimation();
        var cts = new CancellationTokenSource();
        _attentionCts = cts;
        _ = RunAttentionFlashAsync(cts.Token);
    }

    public void ApplyAppearance(ThemePalette palette, string? fontUri)
    {
        if (_richEditBox is not null && _richInitialDocumentLoaded && _store.Session is PasteEditSession activeSession)
        {
            var (_, nextTextArgb) = BubbleColorAccessibility.ResolveHtmlEditorColors(
                activeSession.HtmlBackgroundArgb,
                palette);
            var richAppearanceChanged = _richAppliedThemeIsDark != palette.IsDark
                || _richAppliedTextArgb != nextTextArgb
                || !string.Equals(_richAppliedFontUri, fontUri, StringComparison.Ordinal);

            if (richAppearanceChanged)
            {
                // Capture any live edits directly from the native control (even if WinUI's async
                // TextChanged has not been dispatched yet) before theme/font changes replace the
                // RichEditBox instance under the new theme.
                _richPendingCaretPosition = _richEditBox.Document.Selection.StartPosition;
                SyncLiveRichDocumentFromControl(pushToHistory: true);
            }
        }

        _palette = palette;
        _fontUri = fontUri;

        var targetTheme = palette.IsDark ? ElementTheme.Dark : ElementTheme.Light;
        if (_rootGrid.RequestedTheme != targetTheme)
        {
            _rootGrid.RequestedTheme = targetTheme;
        }
        _rootGrid.FlowDirection = FlowDirection.LeftToRight;
        _bodyHost.FlowDirection = _localeStore.IsRightToLeft
            ? FlowDirection.RightToLeft
            : FlowDirection.LeftToRight;

        Win32Interop.ApplyBubbleImmersiveDarkMode(_hwnd, palette.IsDark);

        var bubbleBg = ThemeBrushHelper.BrushFromArgb(palette.Ui.ContentBackground);
        _rootGrid.Background = bubbleBg;
        _backgroundPath.Fill = bubbleBg;
        _borderPath.Stroke = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant, 0.65);
        _attentionFlashPath.Stroke = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary);

        if (_store.IsOpen)
        {
            if (_store.Session is not null)
            {
                RefreshMountedEditorVisuals();
            }
            else
            {
                RenderNonSessionState();
            }
        }
    }

    public void CloseForShutdown()
    {
        if (_isClosingForShutdown)
        {
            return;
        }

        _isClosingForShutdown = true;
        _isVisible = false;
        CancelGracePeriod();
        CancelAttentionAnimation();
        CancelRichDebounce();
        _store.StateChanged -= OnStoreStateChanged;
        _rootGrid.PreviewKeyDown -= RootGrid_PreviewKeyDown;
        Win32Interop.RemoveWindowMessageHook(_hwnd);
        Close();
    }

    // =========================================================================
    // Window Setup & Win32 Focus Handling
    // =========================================================================

    private void ConfigureBubbleWindow()
    {
        var windowId = Microsoft.UI.Win32Interop.GetWindowIdFromWindow(_hwnd);
        var appWindow = AppWindow.GetFromWindowId(windowId);

        if (appWindow.Presenter is OverlappedPresenter presenter)
        {
            presenter.IsAlwaysOnTop = true;
            presenter.IsResizable = false;
            presenter.IsMinimizable = false;
            presenter.IsMaximizable = false;
            presenter.SetBorderAndTitleBar(hasBorder: false, hasTitleBar: false);
        }

        Win32Interop.ApplyBubbleWindowStyle(_hwnd, _ownerSearchHwnd);

        appWindow.Closing += (_, args) =>
        {
            if (!_isClosingForShutdown)
            {
                args.Cancel = true;
                HideBubble(restoreSearchFocus: true);
            }
        };
    }

    private bool HandleWindowMessage(uint msg, nuint wParam, nint lParam)
    {
        if (msg == Win32Interop.WmActivate)
        {
            var activationState = (ushort)(wParam.ToUInt64() & 0xFFFF);
            if (activationState == Win32Interop.WaInactive)
            {
                var nextHwnd = lParam;
                _dispatcher.TryEnqueue(() => HandleDeactivated(nextHwnd));
            }
        }

        return false;
    }

    private void HandleDeactivated(nint nextActiveHwnd)
    {
        if (!_isVisible || _isClosing || _isClosingForShutdown)
        {
            return;
        }

        if (_ignoreFocusLoss)
        {
            _pendingFocusLossCheck = true;
            _pendingNextActiveHwnd = nextActiveHwnd;
            return;
        }

        var foreground = Win32Interop.GetForegroundWindow();
        var effectiveTarget = foreground != 0 ? foreground : nextActiveHwnd;
        if (effectiveTarget == _hwnd
            || effectiveTarget == _ownerSearchHwnd
            || (effectiveTarget != 0 && effectiveTarget == _getManagementHwnd())
            || Win32Interop.IsWindowOwnedByCurrentProcess(effectiveTarget))
        {
            return;
        }

        FocusLostToExternalApp?.Invoke();
    }

    private void BeginFocusLossGracePeriod()
    {
        CancelGracePeriod();
        _ignoreFocusLoss = true;
        _pendingFocusLossCheck = false;
        _pendingNextActiveHwnd = 0;
        var cts = new CancellationTokenSource();
        _gracePeriodCts = cts;
        _ = ClearGracePeriodAsync(cts.Token);
    }

    private async Task ClearGracePeriodAsync(CancellationToken token)
    {
        try
        {
            await Task.Delay(BubbleWindowMetrics.FocusLossGracePeriodMs, token);
            if (token.IsCancellationRequested)
            {
                return;
            }

            _ignoreFocusLoss = false;
            if (_pendingFocusLossCheck)
            {
                var pendingHwnd = _pendingNextActiveHwnd;
                _pendingFocusLossCheck = false;
                _pendingNextActiveHwnd = 0;
                HandleDeactivated(pendingHwnd);
            }
        }
        catch (TaskCanceledException)
        {
        }
    }

    private void CancelGracePeriod()
    {
        _gracePeriodCts?.Cancel();
        _gracePeriodCts?.Dispose();
        _gracePeriodCts = null;
    }

    private async Task RunAttentionFlashAsync(CancellationToken token)
    {
        const int stepMs = 15;
        var halfCycleMs = BubbleWindowMetrics.AttentionFlashMs;
        try
        {
            for (var cycle = 0; cycle < BubbleWindowMetrics.AttentionFlashCycles; cycle++)
            {
                if (token.IsCancellationRequested || !_isVisible)
                {
                    break;
                }

                await AnimateFlashOpacityAsync(0.0, 1.0, halfCycleMs, stepMs, token);
                await AnimateFlashOpacityAsync(1.0, 0.0, halfCycleMs, stepMs, token);
            }
        }
        catch (TaskCanceledException)
        {
        }
        finally
        {
            if (!_isClosingForShutdown)
            {
                _attentionFlashPath.Opacity = 0.0;
            }
        }
    }

    private async Task AnimateFlashOpacityAsync(
        double from,
        double to,
        int durationMs,
        int stepMs,
        CancellationToken token)
    {
        var steps = Math.Max(1, durationMs / stepMs);
        for (var i = 1; i <= steps; i++)
        {
            token.ThrowIfCancellationRequested();
            var t = (double)i / steps;
            _attentionFlashPath.Opacity = from + (to - from) * t;
            await Task.Delay(stepMs, token);
        }
    }

    private void CancelAttentionAnimation()
    {
        _attentionCts?.Cancel();
        _attentionCts?.Dispose();
        _attentionCts = null;
        _attentionFlashPath.Opacity = 0.0;
    }

    private void CancelRichDebounce()
    {
        _richDebounceCts?.Cancel();
        _richDebounceCts?.Dispose();
        _richDebounceCts = null;
    }

    // =========================================================================
    // Speech-Bubble Geometry & GDI Clip Region
    // =========================================================================

    private void UpdateBubblePaths()
    {
        var dipWidth = _lastWindowRect.Width > 0 && _lastDpiScale > 0
            ? _lastWindowRect.Width / _lastDpiScale
            : BubbleWindowMetrics.WindowWidth;
        var dipHeight = _lastWindowRect.Height > 0 && _lastDpiScale > 0
            ? _lastWindowRect.Height / _lastDpiScale
            : BubbleWindowMetrics.WindowHeight;

        _backgroundPath.Data = CreateBubbleGeometry(
            dipWidth,
            dipHeight,
            BubbleWindowMetrics.CornerRadius,
            BubbleWindowMetrics.TailWidth,
            BubbleWindowMetrics.TailHeight,
            _tailCenterFraction,
            inset: 0.0);

        _borderPath.Data = CreateBubbleGeometry(
            dipWidth,
            dipHeight,
            BubbleWindowMetrics.CornerRadius,
            BubbleWindowMetrics.TailWidth,
            BubbleWindowMetrics.TailHeight,
            _tailCenterFraction,
            inset: 0.5);

        _attentionFlashPath.Data = CreateBubbleGeometry(
            dipWidth,
            dipHeight,
            BubbleWindowMetrics.CornerRadius,
            BubbleWindowMetrics.TailWidth,
            BubbleWindowMetrics.TailHeight,
            _tailCenterFraction,
            inset: 0.0);
    }

    private static PathGeometry CreateBubbleGeometry(
        double width,
        double height,
        double cornerRadius,
        double tailWidth,
        double tailHeight,
        double tailCenterFraction,
        double inset = 0.0)
    {
        var left = inset;
        var top = inset;
        var right = Math.Max(left + 1.0, width - inset);
        var bottom = Math.Max(top + 1.0, height - inset);
        var innerWidth = right - left;
        var innerHeight = bottom - top;

        var cr = Math.Min(
            Math.Max(0.0, cornerRadius - inset),
            Math.Min(innerWidth / 2.0, Math.Max(0.0, (innerHeight - tailHeight) / 2.0)));
        var bodyBottom = Math.Max(top + cr * 2.0, bottom - tailHeight);
        var halfTail = tailWidth / 2.0;
        var cx = left + BubbleWindowMetrics.ComputeTailCenterX(innerWidth, cr, tailWidth, tailCenterFraction);

        var figure = new PathFigure
        {
            StartPoint = new Point(left + cr, top),
            IsClosed = true,
            IsFilled = true,
        };

        // Top edge -> top-right corner
        figure.Segments.Add(new LineSegment { Point = new Point(right - cr, top) });
        figure.Segments.Add(new ArcSegment
        {
            Point = new Point(right, top + cr),
            Size = new Size(cr, cr),
            SweepDirection = SweepDirection.Clockwise,
        });

        // Right edge -> bottom-right corner
        figure.Segments.Add(new LineSegment { Point = new Point(right, bodyBottom - cr) });
        figure.Segments.Add(new ArcSegment
        {
            Point = new Point(right - cr, bodyBottom),
            Size = new Size(cr, cr),
            SweepDirection = SweepDirection.Clockwise,
        });

        // Bottom edge right of tail -> tail tip -> bottom edge left of tail
        figure.Segments.Add(new LineSegment { Point = new Point(cx + halfTail, bodyBottom) });
        figure.Segments.Add(new LineSegment { Point = new Point(cx, bottom) });
        figure.Segments.Add(new LineSegment { Point = new Point(cx - halfTail, bodyBottom) });
        figure.Segments.Add(new LineSegment { Point = new Point(left + cr, bodyBottom) });

        // Bottom-left corner -> left edge -> top-left corner
        figure.Segments.Add(new ArcSegment
        {
            Point = new Point(left, bodyBottom - cr),
            Size = new Size(cr, cr),
            SweepDirection = SweepDirection.Clockwise,
        });
        figure.Segments.Add(new LineSegment { Point = new Point(left, top + cr) });
        figure.Segments.Add(new ArcSegment
        {
            Point = new Point(left + cr, top),
            Size = new Size(cr, cr),
            SweepDirection = SweepDirection.Clockwise,
        });

        var geometry = new PathGeometry();
        geometry.Figures.Add(figure);
        return geometry;
    }

    private void ApplyBubbleRegion(PixelRect rect, double dpiScale, double tailCenterFraction)
    {
        var crPx = Math.Max(1, (int)Math.Round(BubbleWindowMetrics.CornerRadius * dpiScale));
        var twPx = Math.Max(2, (int)Math.Round(BubbleWindowMetrics.TailWidth * dpiScale));
        var thPx = Math.Max(1, (int)Math.Round(BubbleWindowMetrics.TailHeight * dpiScale));

        Win32Interop.ApplyBubbleWindowRegion(
            _hwnd,
            rect.Width,
            rect.Height,
            crPx,
            twPx,
            thPx,
            tailCenterFraction);
    }

    // =========================================================================
    // Store Synchronization & Content Mounting
    // =========================================================================

    private void OnStoreStateChanged()
    {
        if (_isClosingForShutdown || !_store.IsOpen)
        {
            return;
        }

        if (_store.Session is PasteEditSession session)
        {
            var key = $"{session.PasteId}-{session.OriginalContentHash}-{session.Kind}";
            if (!string.Equals(_mountedSessionKey, key, StringComparison.Ordinal))
            {
                MountSessionEditor(session, key);
            }
            else
            {
                ApplySavingLock(_store.IsSaving);
                UpdateToolbarButtonStates();
            }
            return;
        }

        RenderNonSessionState();
    }

    private void ApplySavingLock(bool isSaving)
    {
        if (_plainTextBox is not null)
        {
            _plainTextBox.IsReadOnly = isSaving;
        }

        if (_richEditBox is not null)
        {
            _richEditBox.IsReadOnly = isSaving || !_richInitialDocumentLoaded;
        }
    }

    private void RenderNonSessionState()
    {
        ResetMountedEditorState();
        _bodyHost.Children.Clear();

        if (_store.IsLoading)
        {
            _bodyHost.Children.Add(new ProgressRing
            {
                IsActive = true,
                Width = 32,
                Height = 32,
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            });
            return;
        }

        if (!string.IsNullOrEmpty(_store.LoadError))
        {
            var stack = new StackPanel
            {
                Orientation = Orientation.Vertical,
                Spacing = 10,
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
                Padding = new Thickness(24, 0, 24, 0),
            };
            stack.Children.Add(new CrossPasteIconView
            {
                Icon = CrossPasteIcon.WarningFilled,
                IconSize = 24,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error),
                HorizontalAlignment = HorizontalAlignment.Center,
            });
            var errorText = new TextBlock
            {
                Text = _store.LoadError,
                FontSize = 13,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                TextWrapping = TextWrapping.Wrap,
                TextAlignment = TextAlignment.Center,
            };
            ThemeBrushHelper.ApplyFontFamily(errorText, _fontUri);
            stack.Children.Add(errorText);

            var closeBtn = new Button
            {
                Content = _localeStore.T("close"),
                HorizontalAlignment = HorizontalAlignment.Center,
                Padding = new Thickness(14, 6, 14, 6),
                CornerRadius = new CornerRadius(6),
            };
            ThemeBrushHelper.ApplyFontFamily(closeBtn, _fontUri);
            closeBtn.Click += (_, _) => HideBubble(restoreSearchFocus: true);
            stack.Children.Add(closeBtn);

            _bodyHost.Children.Add(stack);
        }
    }

    private void MountSessionEditor(PasteEditSession session, string sessionKey)
    {
        ResetMountedEditorState();
        _mountedSessionKey = sessionKey;
        _bodyHost.Children.Clear();

        if (session.Kind == PasteKind.Text)
        {
            MountPlainTextEditor(session);
        }
        else if (session.Kind == PasteKind.Html)
        {
            MountHtmlRichTextEditor(session);
        }
    }

    private void ResetMountedEditorState()
    {
        CancelRichDebounce();
        _mountedSessionKey = null;
        if (_plainTextBox is not null)
        {
            _plainTextBox.TextChanged -= PlainTextBox_TextChanged;
            _plainTextBox.PreviewKeyDown -= PlainTextBox_PreviewKeyDown;
            _plainTextBox = null;
        }
        _plainHistory = null;
        _plainOriginalText = string.Empty;
        DetachRichEditBox();
        _bodyHost.Children.Clear();
        _richEditorContainer = null;
        _richSavedDocument = null;
        _richCurrentDocument = null;
        _richHistory = null;
        _richInitialDocumentLoaded = false;
        _richHasSessionBaseline = false;
        _richHasPendingReadback = false;
        _richProgrammaticBaselinePlainText = null;
        _richAutoForegroundRgb = null;
        _richAppliedThemeIsDark = false;
        _richAppliedTextArgb = 0;
        _richAppliedFontUri = null;
        _richPendingCaretPosition = 0;
        _toolbarPill = null;
        _boldButton = null;
        _italicButton = null;
        _underlineButton = null;
        _strikeButton = null;
        _undoButton = null;
        _redoButton = null;
        _saveFab = null;
        _saveFabIcon = null;
        _undoIcon = null;
        _redoIcon = null;
        _closeIcon = null;
        _isSaveHovered = false;
    }

    // =========================================================================
    // Plain Text Editor (`PasteTextEditContentView.kt`)
    // =========================================================================

    private void MountPlainTextEditor(PasteEditSession session)
    {
        _plainOriginalText = BubbleColorAccessibility.NormalizeLineEndingsToLf(session.Text);
        _plainHistory = new TextDeltaHistory(_plainOriginalText);

        var textBox = new TextBox
        {
            AcceptsReturn = true,
            TextWrapping = TextWrapping.Wrap,
            FontSize = 15,
            Padding = new Thickness(10, 8, 10, 8),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
            Text = _plainOriginalText,
        };
        ScrollViewer.SetVerticalScrollBarVisibility(textBox, ScrollBarVisibility.Auto);
        ScrollViewer.SetHorizontalScrollBarVisibility(textBox, ScrollBarVisibility.Disabled);
        ThemeBrushHelper.ApplyFontFamily(textBox, _fontUri);
        ApplyBorderlessTextInputResources(textBox, _palette.Scheme.OnSurface);

        // Replace WinUI's default TextCommandBarFlyout so context-menu Undo/Redo share
        // `_plainHistory` instead of mutating TextBox's separate native undo stack.
        textBox.ContextFlyout = BuildPlainTextContextFlyout(textBox);

        textBox.TextChanged += PlainTextBox_TextChanged;
        textBox.PreviewKeyDown += PlainTextBox_PreviewKeyDown;
        textBox.Loaded += (_, _) =>
        {
            textBox.Focus(FocusState.Programmatic);
            textBox.SelectionStart = 0;
            textBox.SelectionLength = 0;
        };

        _plainTextBox = textBox;

        var editorContainer = new Border
        {
            Margin = new Thickness(
                BubbleWindowMetrics.EditorHorizontalPadding,
                BubbleWindowMetrics.EditorTopPadding,
                BubbleWindowMetrics.EditorHorizontalPadding,
                BubbleWindowMetrics.EditorBottomPadding),
            CornerRadius = new CornerRadius(BubbleWindowMetrics.EditorCornerRadius),
            BorderThickness = new Thickness(1),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBackground),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBorder),
            Child = textBox,
        };

        var container = new Grid
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };
        container.Children.Add(editorContainer);
        container.Children.Add(BuildFloatingToolbar(isRichText: false));

        _bodyHost.Children.Add(container);
        ApplySavingLock(_store.IsSaving);
        UpdateToolbarButtonStates();
    }

    private MenuFlyout BuildPlainTextContextFlyout(TextBox textBox)
    {
        var undoItem = new MenuFlyoutItem { Text = _localeStore.T("undo") };
        undoItem.Click += (_, _) => PerformPlainUndo();

        var redoItem = new MenuFlyoutItem { Text = _localeStore.T("redo") };
        redoItem.Click += (_, _) => PerformPlainRedo();

        var cutItem = new MenuFlyoutItem { Text = _localeStore.T("cut") };
        cutItem.Click += (_, _) => CutPlainSelection(textBox);

        var copyItem = new MenuFlyoutItem { Text = _localeStore.T("copy") };
        copyItem.Click += (_, _) => CopyPlainSelection(textBox);

        var pasteItem = new MenuFlyoutItem { Text = _localeStore.T("paste") };
        pasteItem.Click += (_, _) => _ = PastePlainIntoSelectionAsync(textBox);

        var selectAllItem = new MenuFlyoutItem { Text = _localeStore.T("select_all") };
        selectAllItem.Click += (_, _) => textBox.SelectAll();

        var flyout = new MenuFlyout();
        flyout.Items.Add(undoItem);
        flyout.Items.Add(redoItem);
        flyout.Items.Add(new MenuFlyoutSeparator());
        flyout.Items.Add(cutItem);
        flyout.Items.Add(copyItem);
        flyout.Items.Add(pasteItem);
        flyout.Items.Add(new MenuFlyoutSeparator());
        flyout.Items.Add(selectAllItem);

        flyout.Opening += (_, _) =>
        {
            var canEdit = !_store.IsSaving && !textBox.IsReadOnly;
            var hasSelection = textBox.SelectionLength > 0;
            undoItem.IsEnabled = canEdit && (_plainHistory?.CanUndo ?? false);
            redoItem.IsEnabled = canEdit && (_plainHistory?.CanRedo ?? false);
            cutItem.IsEnabled = canEdit && hasSelection;
            copyItem.IsEnabled = hasSelection;
            pasteItem.IsEnabled = canEdit;
            selectAllItem.IsEnabled = (textBox.Text?.Length ?? 0) > 0;
            undoItem.Text = _localeStore.T("undo");
            redoItem.Text = _localeStore.T("redo");
            cutItem.Text = _localeStore.T("cut");
            copyItem.Text = _localeStore.T("copy");
            pasteItem.Text = _localeStore.T("paste");
            selectAllItem.Text = _localeStore.T("select_all");
        };

        return flyout;
    }

    private void CopyPlainSelection(TextBox textBox)
    {
        if (textBox.SelectionLength <= 0 || string.IsNullOrEmpty(textBox.SelectedText))
        {
            return;
        }

        _ = Win32Interop.CopyPlainTextToClipboard(_hwnd, textBox.SelectedText);
    }

    private void CutPlainSelection(TextBox textBox)
    {
        if (_store.IsSaving || textBox.IsReadOnly || textBox.SelectionLength <= 0)
        {
            return;
        }

        var selected = textBox.SelectedText;
        if (string.IsNullOrEmpty(selected))
        {
            return;
        }

        if (!Win32Interop.CopyPlainTextToClipboard(_hwnd, selected))
        {
            return;
        }

        ReplacePlainSelection(textBox, string.Empty);
    }

    private async Task PastePlainIntoSelectionAsync(TextBox textBox)
    {
        if (_store.IsSaving || textBox.IsReadOnly)
        {
            return;
        }

        try
        {
            var content = Clipboard.GetContent();
            if (content is null || !content.Contains(StandardDataFormats.Text))
            {
                return;
            }

            var pasted = await content.GetTextAsync();
            if (_store.IsSaving || textBox.IsReadOnly || _plainTextBox != textBox)
            {
                return;
            }

            if (pasted is not null)
            {
                ReplacePlainSelection(textBox, BubbleColorAccessibility.NormalizeLineEndingsToLf(pasted));
            }
        }
        catch
        {
            // Ignore transient clipboard access errors from competing apps.
        }
    }

    private static void ReplacePlainSelection(TextBox textBox, string replacement)
    {
        var current = textBox.Text ?? string.Empty;
        var start = Math.Clamp(textBox.SelectionStart, 0, current.Length);
        var length = Math.Clamp(textBox.SelectionLength, 0, current.Length - start);
        var updated = string.Concat(current.AsSpan(0, start), replacement, current.AsSpan(start + length));
        textBox.Text = updated;
        textBox.SelectionStart = start + replacement.Length;
        textBox.SelectionLength = 0;
    }

    private void PlainTextBox_TextChanged(object sender, TextChangedEventArgs e)
    {
        if (_suppressPlainTextChanged || _store.IsSaving || _plainTextBox is null || _plainHistory is null)
        {
            return;
        }

        // WinUI TextBox emits CR for Enter in multiline mode; normalize to canonical LF so dirty
        // detection and cross-platform paste text remain consistent.
        var updated = BubbleColorAccessibility.NormalizeLineEndingsToLf(_plainTextBox.Text);
        _plainHistory.Push(updated);
        UpdateToolbarButtonStates();
    }

    private void PlainTextBox_PreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VkProcessKey)
        {
            return;
        }

        if (e.Key == VirtualKey.Escape)
        {
            e.Handled = true;
            HideBubble(restoreSearchFocus: true);
            return;
        }

        var isCtrl = IsModifierDown(VirtualKey.Control);
        var isShift = IsModifierDown(VirtualKey.Shift);
        var isAlt = IsModifierDown(VirtualKey.Menu);

        if (_store.IsSaving)
        {
            if (isCtrl && !isAlt && e.Key is VirtualKey.S or VirtualKey.Z or VirtualKey.Y or VirtualKey.X or VirtualKey.V)
            {
                e.Handled = true;
            }
            return;
        }

        if (isCtrl && !isAlt && !isShift && e.Key == VirtualKey.S)
        {
            e.Handled = true;
            TriggerPlainSave();
            return;
        }

        if (isCtrl && !isAlt && !isShift && e.Key == VirtualKey.Z)
        {
            e.Handled = true;
            PerformPlainUndo();
            return;
        }

        if (isCtrl && !isAlt && ((isShift && e.Key == VirtualKey.Z) || (!isShift && e.Key == VirtualKey.Y)))
        {
            e.Handled = true;
            PerformPlainRedo();
        }
    }

    private bool PlainHasChanges =>
        _plainHistory is not null
        && !string.Equals(_plainHistory.Current, _plainOriginalText, StringComparison.Ordinal)
        && _plainHistory.Current.Length > 0;

    private void PerformPlainUndo()
    {
        if (_store.IsSaving || _plainHistory is null || _plainTextBox is null || !_plainHistory.TryUndo(out var previous))
        {
            return;
        }

        ApplyPlainProgrammaticText(previous);
        UpdateToolbarButtonStates();
    }

    private void PerformPlainRedo()
    {
        if (_store.IsSaving || _plainHistory is null || _plainTextBox is null || !_plainHistory.TryRedo(out var next))
        {
            return;
        }

        ApplyPlainProgrammaticText(next);
        UpdateToolbarButtonStates();
    }

    private void ApplyPlainProgrammaticText(string text)
    {
        if (_plainTextBox is null)
        {
            return;
        }

        _suppressPlainTextChanged = true;
        try
        {
            var prevSelection = _plainTextBox.SelectionStart;
            _plainTextBox.Text = text;
            _plainTextBox.SelectionStart = Math.Clamp(prevSelection, 0, text.Length);
            _plainTextBox.SelectionLength = 0;
        }
        finally
        {
            _suppressPlainTextChanged = false;
        }
    }

    private void TriggerPlainSave()
    {
        if (!PlainHasChanges || _store.IsSaving || _store.Session is not PasteEditSession session || _plainHistory is null)
        {
            return;
        }

        var textToSave = _plainHistory.Current;
        ApplySavingLock(true);
        _store.SaveText(session.PasteId, textToSave, session.OriginalContentHash, saved =>
        {
            if (saved)
            {
                _plainOriginalText = textToSave;
                _plainHistory?.Reset(textToSave);
                HideBubble(restoreSearchFocus: true);
            }
            else
            {
                ApplySavingLock(false);
                UpdateToolbarButtonStates();
            }
        });
    }

    // =========================================================================
    // HTML Rich-Text Editor (`PasteHtmlEditContentView.kt`)
    // =========================================================================

    private void MountHtmlRichTextEditor(PasteEditSession session)
    {
        var initialDoc = RichTextDocumentHelpers.Normalize(session.RichDocument);

        var (bgArgb, textArgb) = BubbleColorAccessibility.ResolveHtmlEditorColors(
            session.HtmlBackgroundArgb,
            _palette);

        _richSavedDocument = initialDoc;
        _richCurrentDocument = initialDoc;
        _richInitialDocumentLoaded = false;
        _richHasSessionBaseline = false;
        _richHasPendingReadback = false;
        _richProgrammaticBaselinePlainText = null;
        _richAutoForegroundRgb = null;
        _richPendingCaretPosition = 0;
        _richHistory = new EditHistoryStack<RichTextDocument>(
            initialDoc,
            maxSize: EditHistoryStack<RichTextDocument>.DefaultMaxSize,
            comparer: RichTextDocumentComparer.Instance,
            maxTotalWeight: EditHistoryStack<RichTextDocument>.DefaultMaxMemoryBytes,
            weightSelector: RichTextDocumentHelpers.EstimateRichTextBytes);

        var editorContainer = new Border
        {
            Margin = new Thickness(
                BubbleWindowMetrics.EditorHorizontalPadding,
                BubbleWindowMetrics.EditorTopPadding,
                BubbleWindowMetrics.EditorHorizontalPadding,
                BubbleWindowMetrics.EditorBottomPadding),
            CornerRadius = new CornerRadius(BubbleWindowMetrics.EditorCornerRadius),
            BorderThickness = new Thickness(1),
            Background = ThemeBrushHelper.BrushFromArgb(bgArgb),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBorder),
        };
        _richEditorContainer = editorContainer;

        MountRichEditControl(
            editorContainer,
            initialDoc,
            textArgb,
            resetSessionBaseline: true,
            restoreCaretPosition: 0);

        var container = new Grid
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };
        container.Children.Add(editorContainer);
        container.Children.Add(BuildFloatingToolbar(isRichText: true));

        _bodyHost.Children.Add(container);
        ApplySavingLock(_store.IsSaving);
        UpdateToolbarButtonStates();
    }

    /// <summary>
    /// Creates and attaches a fresh <see cref="RichEditBox"/> styled for the active theme/font and
    /// loads <paramref name="docToLoad"/> once <c>Loaded</c> fires. Using a single mount path for
    /// both initial open and live theme/font switches avoids WinUI baking stale theme Foreground
    /// colors into uncolored (<c>\cf0</c>) runs while keeping the control read-only until loaded.
    /// </summary>
    private void MountRichEditControl(
        Border editorContainer,
        RichTextDocument docToLoad,
        uint textArgb,
        bool resetSessionBaseline,
        int restoreCaretPosition)
    {
        DetachRichEditBox();

        var defaultTextColor = ThemeBrushHelper.ColorFromArgb(textArgb);
        var richEdit = new RichEditBox
        {
            AcceptsReturn = true,
            TextWrapping = TextWrapping.Wrap,
            FontSize = 15,
            Padding = new Thickness(10, 8, 10, 8),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            Foreground = new SolidColorBrush(defaultTextColor),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
            IsReadOnly = true,
        };
        ScrollViewer.SetVerticalScrollBarVisibility(richEdit, ScrollBarVisibility.Auto);
        ScrollViewer.SetHorizontalScrollBarVisibility(richEdit, ScrollBarVisibility.Disabled);
        ThemeBrushHelper.ApplyFontFamily(richEdit, _fontUri);
        ApplyBorderlessTextInputResources(richEdit, textArgb);

        // Disable TOM's built-in undo stack so our bounded EditHistoryStack is the sole source of
        // truth across both typing and formatting toggles (matching macOS allowsUndo=false).
        richEdit.Document.UndoLimit = 0;

        _richEditBox = richEdit;
        _richInitialDocumentLoaded = false;
        _richHasPendingReadback = false;
        _richAppliedThemeIsDark = _palette.IsDark;
        _richAppliedTextArgb = textArgb;
        _richAppliedFontUri = _fontUri;

        richEdit.PreviewKeyDown += RichEditBox_PreviewKeyDown;
        richEdit.CopyingToClipboard += RichEditBox_CopyingToClipboard;
        richEdit.CuttingToClipboard += RichEditBox_CuttingToClipboard;
        richEdit.Loaded += (_, _) =>
        {
            if (_richEditBox != richEdit || _store.Session is null)
            {
                return;
            }

            var caretPos = 0;
            if (!_richInitialDocumentLoaded)
            {
                // Load RTF only after RichEditBox enters the visual tree and applies its template
                // and theme Foreground so uncolored (\cf0) runs remain uncolored in storage.
                _suppressRichTextChanged = true;
                richEdit.IsReadOnly = false;
                try
                {
                    _richAutoForegroundRgb = RichEditDocumentAdapter.LoadDocument(
                        richEdit,
                        docToLoad,
                        FontUriHelper.FamilyNameFromUri(_fontUri),
                        textArgb);
                    var loadedDoc = RichEditDocumentAdapter.ReadDocument(richEdit, _richAutoForegroundRgb);
                    richEdit.Document.GetText(TextGetOptions.None, out var baselinePlain);

                    if (resetSessionBaseline)
                    {
                        _richSavedDocument = loadedDoc;
                        _richCurrentDocument = loadedDoc;
                        _richHistory = new EditHistoryStack<RichTextDocument>(
                            loadedDoc,
                            maxSize: EditHistoryStack<RichTextDocument>.DefaultMaxSize,
                            comparer: RichTextDocumentComparer.Instance,
                            maxTotalWeight: EditHistoryStack<RichTextDocument>.DefaultMaxMemoryBytes,
                            weightSelector: RichTextDocumentHelpers.EstimateRichTextBytes);
                        _richHasSessionBaseline = true;
                    }
                    else
                    {
                        _richCurrentDocument = loadedDoc;
                    }

                    _richHasPendingReadback = false;
                    _richProgrammaticBaselinePlainText = baselinePlain ?? string.Empty;
                    _richInitialDocumentLoaded = true;

                    var maxPos = Math.Max(0, (baselinePlain?.Length ?? 1) - 1);
                    caretPos = Math.Clamp(restoreCaretPosition, 0, maxPos);
                }
                finally
                {
                    _suppressRichTextChanged = false;
                    ApplySavingLock(_store.IsSaving);
                }

                richEdit.TextChanged += RichEditBox_TextChanged;
                richEdit.SelectionChanged += RichEditBox_SelectionChanged;
            }

            ApplySavingLock(_store.IsSaving);
            richEdit.Focus(FocusState.Programmatic);
            richEdit.Document.Selection.SetRange(caretPos, caretPos);
            UpdateToolbarButtonStates();
        };

        editorContainer.Child = richEdit;
    }

    private void DetachRichEditBox()
    {
        if (_richEditBox is null)
        {
            return;
        }

        _richEditBox.TextChanged -= RichEditBox_TextChanged;
        _richEditBox.SelectionChanged -= RichEditBox_SelectionChanged;
        _richEditBox.PreviewKeyDown -= RichEditBox_PreviewKeyDown;
        _richEditBox.CopyingToClipboard -= RichEditBox_CopyingToClipboard;
        _richEditBox.CuttingToClipboard -= RichEditBox_CuttingToClipboard;
        _richEditBox = null;
    }

    private void RichEditBox_TextChanged(object sender, RoutedEventArgs e)
    {
        if (_suppressRichTextChanged
            || _store.IsSaving
            || _richEditBox is null
            || !_richInitialDocumentLoaded)
        {
            return;
        }

        // WinUI RichEditBox fires TextChanged asynchronously after programmatic SetText(FormatRtf)
        // returns (and rapid Undo/Redo can queue multiple echoes). When plain text still matches
        // the programmatic baseline, verify the full styled document before ignoring the event so
        // same-text rich-text replacements/pastes still record formatting changes and enable Save,
        // while genuine no-op echoes leave the redo stack untouched.
        if (_richProgrammaticBaselinePlainText is string baseline)
        {
            _richEditBox.Document.GetText(TextGetOptions.None, out var currentPlain);
            if (string.Equals(currentPlain ?? string.Empty, baseline, StringComparison.Ordinal))
            {
                var updated = RichEditDocumentAdapter.ReadDocument(_richEditBox, _richAutoForegroundRgb);
                if (_richCurrentDocument is not null
                    && RichTextDocumentComparer.Instance.Equals(updated, _richCurrentDocument))
                {
                    return;
                }

                _richProgrammaticBaselinePlainText = null;
                CancelRichDebounce();
                _richHasPendingReadback = false;
                _richHistory?.ClearRedo();
                _richCurrentDocument = updated;
                _richHistory?.Push(updated);
                UpdateToolbarButtonStates();
                return;
            }
            _richProgrammaticBaselinePlainText = null;
        }

        // Defer full RTF readback until typing pauses (300 ms debounce), matching Kotlin
        // `PasteHtmlEditContentView.kt` so keystrokes never block the UI thread on large documents.
        // Do not clear redo eagerly before readback confirms the document actually diverged.
        _richHasPendingReadback = true;
        ScheduleRichHistoryDebounce();
        UpdateToolbarButtonStates();
    }

    private void RichEditBox_SelectionChanged(object sender, RoutedEventArgs e)
    {
        if (!_suppressRichTextChanged)
        {
            UpdateRichFormatButtonHighlights();
        }
    }

    private void RichEditBox_CopyingToClipboard(
        RichEditBox sender,
        TextControlCopyingToClipboardEventArgs args)
    {
        if (TryWriteSanitizedRichSelectionToClipboard(sender))
        {
            args.Handled = true;
        }
    }

    private void RichEditBox_CuttingToClipboard(
        RichEditBox sender,
        TextControlCuttingToClipboardEventArgs args)
    {
        if (_store.IsSaving || sender.IsReadOnly)
        {
            args.Handled = true;
            return;
        }

        if (!TryWriteSanitizedRichSelectionToClipboard(sender))
        {
            return;
        }

        args.Handled = true;
        if (_richHasPendingReadback)
        {
            FlushPendingRichReadback(pushToHistory: true);
        }

        _suppressRichTextChanged = true;
        try
        {
            sender.Document.Selection.SetText(TextSetOptions.None, string.Empty);
        }
        finally
        {
            _suppressRichTextChanged = false;
        }

        SyncLiveRichDocumentFromControl(pushToHistory: true);
        UpdateToolbarButtonStates();
    }

    /// <summary>
    /// Copies the selected rich text to the system clipboard with the editor's temporary
    /// auto-foreground display color stripped back to <c>\cf0</c> so pasting into light/dark
    /// target applications never leaks theme-colored text.
    /// </summary>
    private bool TryWriteSanitizedRichSelectionToClipboard(RichEditBox editor)
    {
        if (_richAutoForegroundRgb is not uint autoRgb)
        {
            return false;
        }

        var selection = editor.Document.Selection;
        if (selection.StartPosition == selection.EndPosition)
        {
            return false;
        }

        selection.GetText(TextGetOptions.UseCrlf, out var plainText);
        selection.GetText(TextGetOptions.FormatRtf, out var rawRtf);
        var sanitizedRtf = RichTextRtfCodec.StripAutoForegroundFromRtf(rawRtf, autoRgb);

        try
        {
            var package = new DataPackage
            {
                RequestedOperation = DataPackageOperation.Copy,
            };
            if (!string.IsNullOrEmpty(plainText))
            {
                package.SetText(plainText);
            }
            if (!string.IsNullOrEmpty(sanitizedRtf))
            {
                package.SetRtf(sanitizedRtf);
            }
            Clipboard.SetContent(package);
            Clipboard.Flush();
            return true;
        }
        catch
        {
            return false;
        }
    }

    private void RichEditBox_PreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VkProcessKey)
        {
            return;
        }

        if (e.Key == VirtualKey.Escape)
        {
            e.Handled = true;
            HideBubble(restoreSearchFocus: true);
            return;
        }

        var isCtrl = IsModifierDown(VirtualKey.Control);
        var isShift = IsModifierDown(VirtualKey.Shift);
        var isAlt = IsModifierDown(VirtualKey.Menu);

        if (_store.IsSaving || !_richInitialDocumentLoaded)
        {
            if (isCtrl && !isAlt
                && e.Key is VirtualKey.S or VirtualKey.Z or VirtualKey.Y
                    or VirtualKey.B or VirtualKey.I or VirtualKey.U
                    or VirtualKey.X or VirtualKey.V)
            {
                e.Handled = true;
            }
            return;
        }

        if (isCtrl && !isAlt && !isShift)
        {
            switch (e.Key)
            {
                case VirtualKey.S:
                    e.Handled = true;
                    TriggerRichSave();
                    return;
                case VirtualKey.Z:
                    e.Handled = true;
                    PerformRichUndo();
                    return;
                case VirtualKey.Y:
                    e.Handled = true;
                    PerformRichRedo();
                    return;
                case VirtualKey.B:
                    e.Handled = true;
                    ToggleRichFormat(RichTextFormatToggle.Bold);
                    return;
                case VirtualKey.I:
                    e.Handled = true;
                    ToggleRichFormat(RichTextFormatToggle.Italic);
                    return;
                case VirtualKey.U:
                    e.Handled = true;
                    ToggleRichFormat(RichTextFormatToggle.Underline);
                    return;
            }
        }
        else if (isCtrl && !isAlt && isShift && e.Key == VirtualKey.Z)
        {
            e.Handled = true;
            PerformRichRedo();
        }
    }

    private bool RichHasChanges =>
        _richHasPendingReadback
        || (_richCurrentDocument is not null
            && _richSavedDocument is not null
            && !RichTextDocumentComparer.Instance.Equals(_richCurrentDocument, _richSavedDocument));

    private bool RichCanUndo =>
        _richHistory is not null
        && (_richHasPendingReadback
            || _richHistory.CanUndo
            || (_richCurrentDocument is not null
                && !RichTextDocumentComparer.Instance.Equals(_richCurrentDocument, _richHistory.Current)));

    private bool RichCanRedo =>
        !_richHasPendingReadback
        && _richHistory is not null
        && _richHistory.CanRedo
        && _richCurrentDocument is not null
        && RichTextDocumentComparer.Instance.Equals(_richCurrentDocument, _richHistory.Current);

    private void ScheduleRichHistoryDebounce()
    {
        CancelRichDebounce();
        var cts = new CancellationTokenSource();
        _richDebounceCts = cts;
        _ = DebounceRichHistoryAsync(cts.Token);
    }

    private async Task DebounceRichHistoryAsync(CancellationToken token)
    {
        try
        {
            await Task.Delay(BubbleWindowMetrics.RichTextHistoryDebounceMs, token);
            if (!token.IsCancellationRequested)
            {
                FlushPendingRichReadback(pushToHistory: true);
                UpdateToolbarButtonStates();
            }
        }
        catch (TaskCanceledException)
        {
        }
    }

    private void FlushPendingRichReadback(bool pushToHistory)
    {
        if (!_richHasPendingReadback)
        {
            return;
        }

        SyncLiveRichDocumentFromControl(pushToHistory);
    }

    private void SyncLiveRichDocumentFromControl(bool pushToHistory)
    {
        if (!_richInitialDocumentLoaded || _richEditBox is null)
        {
            return;
        }

        CancelRichDebounce();
        _richHasPendingReadback = false;

        var updated = RichEditDocumentAdapter.ReadDocument(_richEditBox, _richAutoForegroundRgb);
        if (_richCurrentDocument is null
            || !RichTextDocumentComparer.Instance.Equals(updated, _richCurrentDocument))
        {
            _richProgrammaticBaselinePlainText = null;
            _richHistory?.ClearRedo();
            _richCurrentDocument = updated;
        }

        if (pushToHistory && _richCurrentDocument is not null)
        {
            _richHistory?.Push(_richCurrentDocument);
        }
    }

    private void ToggleRichFormat(RichTextFormatToggle toggle)
    {
        if (_store.IsSaving || _richEditBox is null || !_richInitialDocumentLoaded)
        {
            return;
        }

        // Capture any pending typed text into the current snapshot before applying formatting so
        // Undo steps cleanly back to the pre-format text.
        if (_richHasPendingReadback)
        {
            FlushPendingRichReadback(pushToHistory: true);
        }

        bool modified;
        _suppressRichTextChanged = true;
        try
        {
            modified = RichEditDocumentAdapter.ToggleFormatting(_richEditBox, toggle);
        }
        finally
        {
            _suppressRichTextChanged = false;
        }

        if (modified)
        {
            CancelRichDebounce();
            _richHasPendingReadback = false;
            _richProgrammaticBaselinePlainText = null;
            var updated = RichEditDocumentAdapter.ReadDocument(_richEditBox, _richAutoForegroundRgb);
            _richHistory?.ClearRedo();
            _richCurrentDocument = updated;
            _richHistory?.Push(updated);
            UpdateToolbarButtonStates();
        }
        else
        {
            UpdateRichFormatButtonHighlights();
        }
    }

    private void PerformRichUndo()
    {
        if (_store.IsSaving || _richHistory is null || _richEditBox is null || !_richInitialDocumentLoaded)
        {
            return;
        }

        FlushPendingRichReadback(pushToHistory: false);
        CancelRichDebounce();
        if (_richCurrentDocument is not null
            && !RichTextDocumentComparer.Instance.Equals(_richCurrentDocument, _richHistory.Current))
        {
            _richHistory.Push(_richCurrentDocument);
        }

        if (!_richHistory.TryUndo(out var previous))
        {
            return;
        }

        _richCurrentDocument = previous;
        ApplyRichProgrammaticDocument(previous);
        UpdateToolbarButtonStates();
    }

    private void PerformRichRedo()
    {
        if (_store.IsSaving || _richHistory is null || _richEditBox is null || !_richInitialDocumentLoaded)
        {
            return;
        }

        FlushPendingRichReadback(pushToHistory: false);
        if (!RichCanRedo)
        {
            UpdateToolbarButtonStates();
            return;
        }

        CancelRichDebounce();
        if (!_richHistory.TryRedo(out var next))
        {
            return;
        }

        _richCurrentDocument = next;
        ApplyRichProgrammaticDocument(next);
        UpdateToolbarButtonStates();
    }

    private void ApplyRichProgrammaticDocument(RichTextDocument doc)
    {
        if (_richEditBox is null)
        {
            return;
        }

        var wasReadOnly = _richEditBox.IsReadOnly;
        _suppressRichTextChanged = true;
        if (wasReadOnly)
        {
            _richEditBox.IsReadOnly = false;
        }
        try
        {
            var prevStart = _richEditBox.Document.Selection.StartPosition;
            _richAutoForegroundRgb = RichEditDocumentAdapter.LoadDocument(
                _richEditBox,
                doc,
                FontUriHelper.FamilyNameFromUri(_fontUri),
                _richAppliedTextArgb);
            _richEditBox.Document.GetText(TextGetOptions.None, out var fullText);
            _richProgrammaticBaselinePlainText = fullText ?? string.Empty;
            var maxPos = Math.Max(0, (fullText?.Length ?? 1) - 1);
            var clamped = Math.Clamp(prevStart, 0, maxPos);
            _richEditBox.Document.Selection.SetRange(clamped, clamped);
        }
        finally
        {
            if (wasReadOnly)
            {
                _richEditBox.IsReadOnly = true;
            }
            _suppressRichTextChanged = false;
        }
    }

    private void TriggerRichSave()
    {
        if (_store.IsSaving || !_richInitialDocumentLoaded || _store.Session is not PasteEditSession session)
        {
            return;
        }

        FlushPendingRichReadback(pushToHistory: false);
        if (!RichHasChanges || _richCurrentDocument is null)
        {
            UpdateToolbarButtonStates();
            return;
        }

        CancelRichDebounce();
        var docToSave = _richCurrentDocument;
        ApplySavingLock(true);
        _store.SaveRichText(session.PasteId, docToSave, session.OriginalContentHash, saved =>
        {
            if (saved)
            {
                _richSavedDocument = docToSave;
                _richHistory?.Reset(docToSave);
                HideBubble(restoreSearchFocus: true);
            }
            else
            {
                ApplySavingLock(false);
                UpdateToolbarButtonStates();
            }
        });
    }

    // =========================================================================
    // Floating Toolbar & Save FAB (`EditContentCommon.kt`)
    // =========================================================================

    private StackPanel BuildFloatingToolbar(bool isRichText)
    {
        var toolbarRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 2,
            VerticalAlignment = VerticalAlignment.Center,
        };

        if (isRichText)
        {
            _boldButton = CreateToolbarIconButton(
                CrossPasteIcon.FormatBold,
                $"{_localeStore.T("format_bold")} (Ctrl+B)",
                () => ToggleRichFormat(RichTextFormatToggle.Bold));
            _italicButton = CreateToolbarIconButton(
                CrossPasteIcon.FormatItalic,
                $"{_localeStore.T("format_italic")} (Ctrl+I)",
                () => ToggleRichFormat(RichTextFormatToggle.Italic));
            _underlineButton = CreateToolbarIconButton(
                CrossPasteIcon.FormatUnderlined,
                $"{_localeStore.T("format_underline")} (Ctrl+U)",
                () => ToggleRichFormat(RichTextFormatToggle.Underline));
            _strikeButton = CreateToolbarIconButton(
                CrossPasteIcon.FormatStrikethrough,
                _localeStore.T("format_strikethrough"),
                () => ToggleRichFormat(RichTextFormatToggle.Strikethrough));

            toolbarRow.Children.Add(_boldButton);
            toolbarRow.Children.Add(_italicButton);
            toolbarRow.Children.Add(_underlineButton);
            toolbarRow.Children.Add(_strikeButton);
        }

        (_undoButton, _undoIcon) = CreateToolbarIconButtonWithIcon(
            CrossPasteIcon.Undo,
            $"{_localeStore.T("undo")} (Ctrl+Z)",
            () =>
            {
                if (isRichText) PerformRichUndo();
                else PerformPlainUndo();
            });
        (_redoButton, _redoIcon) = CreateToolbarIconButtonWithIcon(
            CrossPasteIcon.Redo,
            $"{_localeStore.T("redo")} (Ctrl+Shift+Z)",
            () =>
            {
                if (isRichText) PerformRichRedo();
                else PerformPlainRedo();
            });
        var (closeButton, closeIcon) = CreateToolbarIconButtonWithIcon(
            CrossPasteIcon.Close,
            _localeStore.T("close"),
            () => HideBubble(restoreSearchFocus: true));
        _closeIcon = closeIcon;

        toolbarRow.Children.Add(_undoButton);
        toolbarRow.Children.Add(_redoButton);
        toolbarRow.Children.Add(closeButton);

        _toolbarPill = new Border
        {
            Padding = new Thickness(8, 6, 8, 6),
            CornerRadius = new CornerRadius(23),
            BorderThickness = new Thickness(1),
            Background = ThemeBrushHelper.BrushFromArgb(
                _palette.IsDark ? _palette.Scheme.SurfaceContainerHighest : _palette.Ui.SectionCardBackground),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant, 0.75),
            VerticalAlignment = VerticalAlignment.Center,
            Child = toolbarRow,
        };

        _saveFabIcon = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Save,
            IconSize = 22,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };

        _saveFab = new Button
        {
            Width = 52,
            Height = 52,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(16),
            BorderThickness = new Thickness(0),
            IsTabStop = false,
            AllowFocusOnInteraction = false,
            Content = _saveFabIcon,
        };
        ToolTipService.SetToolTip(_saveFab, $"{_localeStore.T("save")} (Ctrl+S)");
        _saveFab.PointerEntered += (_, _) =>
        {
            _isSaveHovered = true;
            UpdateSaveFabVisuals();
        };
        _saveFab.PointerExited += (_, _) =>
        {
            _isSaveHovered = false;
            UpdateSaveFabVisuals();
        };
        _saveFab.Click += (_, _) =>
        {
            if (isRichText) TriggerRichSave();
            else TriggerPlainSave();
        };

        var outerRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 10,
            HorizontalAlignment = HorizontalAlignment.Right,
            VerticalAlignment = VerticalAlignment.Bottom,
            Margin = new Thickness(0, 0, 12, 12),
        };
        outerRow.Children.Add(_toolbarPill);
        outerRow.Children.Add(_saveFab);
        return outerRow;
    }

    private Button CreateToolbarIconButton(CrossPasteIcon icon, string tooltip, Action onClick)
    {
        var (btn, _) = CreateToolbarIconButtonWithIcon(icon, tooltip, onClick);
        return btn;
    }

    private (Button Button, CrossPasteIconView IconView) CreateToolbarIconButtonWithIcon(
        CrossPasteIcon icon,
        string tooltip,
        Action onClick)
    {
        var iconView = new CrossPasteIconView
        {
            Icon = icon,
            IconSize = 18,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };

        var btn = new Button
        {
            Width = 34,
            Height = 34,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(17),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            IsTabStop = false,
            AllowFocusOnInteraction = false,
            Content = iconView,
        };
        ToolTipService.SetToolTip(btn, tooltip);
        btn.Click += (_, _) => onClick();
        return (btn, iconView);
    }

    private void UpdateToolbarButtonStates()
    {
        var isSaving = _store.IsSaving;
        var isRich = _richEditBox is not null;
        var canEdit = !isSaving && (!isRich || _richInitialDocumentLoaded);
        var canUndo = canEdit && (isRich ? RichCanUndo : (_plainHistory?.CanUndo ?? false));
        var canRedo = canEdit && (isRich ? RichCanRedo : (_plainHistory?.CanRedo ?? false));

        if (_boldButton is not null) _boldButton.IsEnabled = canEdit;
        if (_italicButton is not null) _italicButton.IsEnabled = canEdit;
        if (_underlineButton is not null) _underlineButton.IsEnabled = canEdit;
        if (_strikeButton is not null) _strikeButton.IsEnabled = canEdit;

        if (_undoButton is not null && _undoIcon is not null)
        {
            _undoButton.IsEnabled = canUndo;
            _undoIcon.Foreground = canUndo
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface)
                : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant, 0.35);
        }

        if (_redoButton is not null && _redoIcon is not null)
        {
            _redoButton.IsEnabled = canRedo;
            _redoIcon.Foreground = canRedo
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface)
                : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant, 0.35);
        }

        UpdateSaveFabVisuals();
        if (isRich)
        {
            UpdateRichFormatButtonHighlights();
        }
    }

    private void UpdateSaveFabVisuals()
    {
        if (_saveFab is null || _saveFabIcon is null)
        {
            return;
        }

        var hasChanges = (_richEditBox is not null
            ? (_richInitialDocumentLoaded && RichHasChanges)
            : PlainHasChanges) && !_store.IsSaving;
        _saveFab.IsEnabled = hasChanges;

        var bg = hasChanges
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer, _isSaveHovered ? 0.92 : 1.0)
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceVariant);
        var fg = hasChanges
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnPrimaryContainer)
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant, 0.30);

        _saveFab.Background = bg;
        _saveFab.Resources["ButtonBackgroundPointerOver"] = bg;
        _saveFab.Resources["ButtonBackgroundPressed"] = bg;
        _saveFab.Resources["ButtonBackgroundDisabled"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceVariant);
        _saveFabIcon.Foreground = fg;
    }

    private void UpdateRichFormatButtonHighlights()
    {
        if (_richEditBox is null || !_richInitialDocumentLoaded)
        {
            return;
        }

        var state = RichEditDocumentAdapter.GetActiveFormattingState(_richEditBox);
        var isSaving = _store.IsSaving;
        ApplyFormatToggleButtonVisual(_boldButton, state.Bold, isSaving);
        ApplyFormatToggleButtonVisual(_italicButton, state.Italic, isSaving);
        ApplyFormatToggleButtonVisual(_underlineButton, state.Underline, isSaving);
        ApplyFormatToggleButtonVisual(_strikeButton, state.Strikethrough, isSaving);
    }

    private void ApplyFormatToggleButtonVisual(Button? button, bool active, bool isSaving)
    {
        if (button is null)
        {
            return;
        }

        button.Background = active && !isSaving
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer)
            : new SolidColorBrush(Colors.Transparent);

        if (button.Content is CrossPasteIconView iconView)
        {
            iconView.Foreground = isSaving
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant, 0.35)
                : ThemeBrushHelper.BrushFromArgb(
                    active ? _palette.Scheme.OnPrimaryContainer : _palette.Scheme.OnSurface);
        }
    }

    private void RefreshMountedEditorVisuals()
    {
        if (_plainTextBox is not null)
        {
            ThemeBrushHelper.ApplyFontFamily(_plainTextBox, _fontUri);
            _plainTextBox.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
            ApplyBorderlessTextInputResources(_plainTextBox, _palette.Scheme.OnSurface);
            if (_plainTextBox.Parent is Border plainBorder)
            {
                plainBorder.Background = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBackground);
                plainBorder.BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBorder);
            }
        }
        else if (_richEditorContainer is not null && _store.Session is PasteEditSession session)
        {
            var (bgArgb, textArgb) = BubbleColorAccessibility.ResolveHtmlEditorColors(
                session.HtmlBackgroundArgb,
                _palette);

            _richEditorContainer.Background = ThemeBrushHelper.BrushFromArgb(bgArgb);
            _richEditorContainer.BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBorder);

            var richAppearanceChanged = _richAppliedThemeIsDark != _palette.IsDark
                || _richAppliedTextArgb != textArgb
                || !string.Equals(_richAppliedFontUri, _fontUri, StringComparison.Ordinal);

            if (richAppearanceChanged)
            {
                // Remount a fresh RichEditBox under the new theme using the same read-only Loaded
                // path as initial open so WinUI never bakes theme colors into uncolored runs and
                // no input can race with an async theme reload.
                MountRichEditControl(
                    _richEditorContainer,
                    _richCurrentDocument ?? RichTextDocumentHelpers.EmptyDocument(),
                    textArgb,
                    resetSessionBaseline: !_richHasSessionBaseline,
                    restoreCaretPosition: _richPendingCaretPosition);
            }
        }

        if (_toolbarPill is not null)
        {
            _toolbarPill.Background = ThemeBrushHelper.BrushFromArgb(
                _palette.IsDark ? _palette.Scheme.SurfaceContainerHighest : _palette.Ui.SectionCardBackground);
            _toolbarPill.BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant, 0.75);
        }

        if (_closeIcon is not null)
        {
            _closeIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        }

        if (_saveFab is not null)
        {
            ToolTipService.SetToolTip(_saveFab, $"{_localeStore.T("save")} (Ctrl+S)");
        }

        ApplySavingLock(_store.IsSaving);
        UpdateToolbarButtonStates();
    }

    private void FocusActiveEditor()
    {
        if (_plainTextBox is not null)
        {
            _plainTextBox.Focus(FocusState.Programmatic);
        }
        else if (_richEditBox is not null)
        {
            _richEditBox.Focus(FocusState.Programmatic);
        }
    }

    private void RootGrid_PreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VkProcessKey)
        {
            return;
        }

        if (e.Key == VirtualKey.Escape)
        {
            e.Handled = true;
            HideBubble(restoreSearchFocus: true);
        }
    }

    private static void ApplyBorderlessTextInputResources(Control control, uint textColorArgb)
    {
        control.UseSystemFocusVisuals = false;
        var transparent = new SolidColorBrush(Colors.Transparent);
        var textBrush = ThemeBrushHelper.BrushFromArgb(textColorArgb);

        control.Resources["TextControlBackground"] = transparent;
        control.Resources["TextControlBackgroundPointerOver"] = transparent;
        control.Resources["TextControlBackgroundFocused"] = transparent;
        control.Resources["TextControlBackgroundDisabled"] = transparent;

        control.Resources["TextControlBorderBrush"] = transparent;
        control.Resources["TextControlBorderBrushPointerOver"] = transparent;
        control.Resources["TextControlBorderBrushFocused"] = transparent;
        control.Resources["TextControlBorderBrushDisabled"] = transparent;
        control.Resources["TextControlBorderThemeThicknessFocused"] = new Thickness(0);

        control.Resources["TextControlForeground"] = textBrush;
        control.Resources["TextControlForegroundPointerOver"] = textBrush;
        control.Resources["TextControlForegroundFocused"] = textBrush;
    }

    private static bool IsModifierDown(VirtualKey key)
    {
        var state = InputKeyboardSource.GetKeyStateForCurrentThread(key);
        return (state & CoreVirtualKeyStates.Down) == CoreVirtualKeyStates.Down;
    }
}
