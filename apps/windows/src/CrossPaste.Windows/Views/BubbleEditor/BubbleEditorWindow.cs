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
internal sealed partial class BubbleEditorWindow : Window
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
}
