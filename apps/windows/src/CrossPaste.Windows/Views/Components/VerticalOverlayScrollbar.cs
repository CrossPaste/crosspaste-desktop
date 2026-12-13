using System.Numerics;
using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.UI.ViewManagement;

namespace CrossPaste.Windows;

/// <summary>
/// Trailing overlay vertical scrollbar matching macOS <c>VerticalOverlayScrollbar.swift</c> and
/// Kotlin <c>PastePanelContent.kt</c>: renders only a sleek pill thumb with no track gutter, stays
/// hidden at rest, fades in during scrolling or hover/drag (lingering for 1000 ms), and supports
/// track click and thumb dragging without stealing window focus.
/// </summary>
internal sealed partial class VerticalOverlayScrollbar : Grid
{
    private const double IdleThumbOpacity = 0.34;
    private const double ActiveThumbOpacity = 0.56;
    private static readonly TimeSpan AutoHideDelay = TimeSpan.FromMilliseconds(PastePanelMetrics.ScrollbarLingerMs);

    private readonly Border _thumbBorder;
    private readonly DispatcherTimer _hideTimer;

    private ScrollViewer? _scrollViewer;
    private FrameworkElement? _contentElement;
    private ThemePalette? _palette;
    private UISettings? _uiSettings;

    private VerticalScrollbarMetrics _lastMetrics;
    private double _lastTrackHeight;
    private double _lastContentOffsetY;
    private double _appliedThumbHeight = -1.0;
    private double _appliedThumbOffsetY = double.NaN;
    private bool _appliedThumbVisible;
    private bool _appliedThumbActive;
    private uint? _appliedThumbOnSurfaceArgb;
    private long _hideDeadlineMs;
    private bool _autoHideScrollBars = true;
    private bool _hasReceivedInitialMetrics;
    private bool _isScrollbarVisible;
    private bool _isHovered;
    private bool _isDragging;
    private double _dragStartPointerY;
    private double _dragStartThumbOffset;
    private uint? _capturedPointerId;

    public VerticalOverlayScrollbar()
    {
        Width = VerticalScrollbarMetrics.HitAreaWidth;
        HorizontalAlignment = HorizontalAlignment.Right;
        VerticalAlignment = VerticalAlignment.Stretch;
        Background = new SolidColorBrush(Colors.Transparent);
        AllowFocusOnInteraction = false;
        IsHitTestVisible = false;

        // Use Composition UIElement.Translation instead of RenderTransform so OpacityTransition
        // composes cleanly without E_ACCESSDENIED and triggers zero layout passes during scroll.
        _thumbBorder = new Border
        {
            Width = VerticalScrollbarMetrics.Thickness,
            CornerRadius = new CornerRadius(VerticalScrollbarMetrics.CornerRadius),
            HorizontalAlignment = HorizontalAlignment.Right,
            VerticalAlignment = VerticalAlignment.Top,
            Margin = new Thickness(0, 0, VerticalScrollbarMetrics.TrailingInset, 0),
            Translation = new Vector3(0f, (float)VerticalScrollbarMetrics.VerticalInset, 0f),
            Opacity = 0.0,
            IsHitTestVisible = false,
            AllowFocusOnInteraction = false,
            OpacityTransition = new ScalarTransition
            {
                Duration = TimeSpan.FromMilliseconds(180),
            },
        };
        Children.Add(_thumbBorder);

        _hideTimer = new DispatcherTimer { Interval = AutoHideDelay };
        _hideTimer.Tick += HideTimer_Tick;

        SizeChanged += (_, _) => SyncFromScrollViewer(revealIfOffsetChanged: false);
        PointerEntered += OnPointerEntered;
        PointerExited += OnPointerExited;
        PointerPressed += OnPointerPressed;
        PointerMoved += OnPointerMoved;
        PointerReleased += OnPointerReleased;
        PointerWheelChanged += OnPointerWheelChanged;
        PointerCaptureLost += OnPointerCaptureLost;
        PointerCanceled += OnPointerCaptureLost;
    }

    public void Attach(ScrollViewer scrollViewer, FrameworkElement? contentElement = null)
    {
        if (ReferenceEquals(_scrollViewer, scrollViewer) && ReferenceEquals(_contentElement, contentElement))
        {
            SyncFromScrollViewer(revealIfOffsetChanged: false);
            return;
        }

        Detach();
        _scrollViewer = scrollViewer;
        _contentElement = contentElement;
        _scrollViewer.ViewChanged += ScrollViewer_ViewChanged;
        _scrollViewer.SizeChanged += ScrollViewer_SizeChanged;
        if (_contentElement is not null)
        {
            _contentElement.SizeChanged += ContentElement_SizeChanged;
        }

        SubscribeSystemScrollbarPreference();
        ResetVisibility();
        SyncFromScrollViewer(revealIfOffsetChanged: false);
    }

    public void Detach()
    {
        StopHideTimer();
        UnsubscribeSystemScrollbarPreference();
        if (_scrollViewer is not null)
        {
            _scrollViewer.ViewChanged -= ScrollViewer_ViewChanged;
            _scrollViewer.SizeChanged -= ScrollViewer_SizeChanged;
            _scrollViewer = null;
        }
        if (_contentElement is not null)
        {
            _contentElement.SizeChanged -= ContentElement_SizeChanged;
            _contentElement = null;
        }
    }

    public void UpdateTheme(ThemePalette palette)
    {
        _palette = palette;
        UpdateThumbVisuals();
    }

    public void ResetVisibility()
    {
        StopHideTimer();
        _hasReceivedInitialMetrics = false;
        _lastContentOffsetY = 0.0;
        _isScrollbarVisible = false;
        _isHovered = false;
        _isDragging = false;
        _capturedPointerId = null;
        UpdateThumbVisuals();
    }

    public void SyncFromScrollViewer(bool revealIfOffsetChanged = true)
    {
        if (_scrollViewer is null)
        {
            return;
        }

        var contentOffsetY = Math.Max(0.0, _scrollViewer.VerticalOffset);
        var viewportHeight = _scrollViewer.ViewportHeight;
        var contentHeight = _scrollViewer.ExtentHeight;
        var trackHeight = Math.Max(0.0, ActualHeight - VerticalScrollbarMetrics.VerticalInset * 2.0);
        if (trackHeight <= 0.0 && viewportHeight > 0.0)
        {
            trackHeight = Math.Max(0.0, viewportHeight - VerticalScrollbarMetrics.VerticalInset * 2.0);
        }

        var offsetChanged = _hasReceivedInitialMetrics && Math.Abs(contentOffsetY - _lastContentOffsetY) > 0.5;
        _lastContentOffsetY = contentOffsetY;
        if (!_hasReceivedInitialMetrics && viewportHeight > 0.0)
        {
            _hasReceivedInitialMetrics = true;
        }

        _lastTrackHeight = trackHeight;
        _lastMetrics = VerticalScrollbarMetrics.Calculate(
            contentOffsetY: contentOffsetY,
            viewportHeight: viewportHeight,
            contentHeight: contentHeight,
            trackHeight: trackHeight);

        if (!_lastMetrics.IsScrollable)
        {
            StopHideTimer();
            _isScrollbarVisible = false;
            _isDragging = false;
            _capturedPointerId = null;
            IsHitTestVisible = false;
            UpdateThumbVisuals();
            return;
        }

        IsHitTestVisible = true;
        if (Math.Abs(_appliedThumbHeight - _lastMetrics.ThumbHeight) > 0.5)
        {
            _appliedThumbHeight = _lastMetrics.ThumbHeight;
            _thumbBorder.Height = _lastMetrics.ThumbHeight;
        }

        var targetY = VerticalScrollbarMetrics.VerticalInset + _lastMetrics.ThumbOffsetY;
        if (double.IsNaN(_appliedThumbOffsetY) || Math.Abs(_appliedThumbOffsetY - targetY) > 0.25)
        {
            _appliedThumbOffsetY = targetY;
            _thumbBorder.Translation = new Vector3(0f, (float)targetY, 0f);
        }

        if (offsetChanged && revealIfOffsetChanged)
        {
            RevealTemporarily();
        }
        else
        {
            UpdateThumbVisuals();
        }
    }

    private void ScrollViewer_ViewChanged(object? sender, ScrollViewerViewChangedEventArgs e)
    {
        SyncFromScrollViewer(revealIfOffsetChanged: true);
    }

    private void ScrollViewer_SizeChanged(object sender, SizeChangedEventArgs e)
    {
        SyncFromScrollViewer(revealIfOffsetChanged: false);
    }

    private void ContentElement_SizeChanged(object sender, SizeChangedEventArgs e)
    {
        SyncFromScrollViewer(revealIfOffsetChanged: false);
    }

    private void SubscribeSystemScrollbarPreference()
    {
        if (_uiSettings is not null)
        {
            return;
        }

        if (!OperatingSystem.IsWindowsVersionAtLeast(10, 0, 18362))
        {
            _autoHideScrollBars = true;
            return;
        }

        try
        {
            _uiSettings = new UISettings();
            _autoHideScrollBars = _uiSettings.AutoHideScrollBars;
            _uiSettings.AutoHideScrollBarsChanged += OnAutoHideScrollBarsChanged;
        }
        catch
        {
            _uiSettings = null;
            _autoHideScrollBars = true;
        }
    }

    private void UnsubscribeSystemScrollbarPreference()
    {
        if (_uiSettings is not null)
        {
            if (OperatingSystem.IsWindowsVersionAtLeast(10, 0, 18362))
            {
                try
                {
                    _uiSettings.AutoHideScrollBarsChanged -= OnAutoHideScrollBarsChanged;
                }
                catch
                {
                    // Ignore WinRT teardown races.
                }
            }
            _uiSettings = null;
        }
    }

    private void OnAutoHideScrollBarsChanged(UISettings sender, UISettingsAutoHideScrollBarsChangedEventArgs args)
    {
        if (!OperatingSystem.IsWindowsVersionAtLeast(10, 0, 18362))
        {
            return;
        }

        bool autoHide;
        try
        {
            autoHide = sender.AutoHideScrollBars;
        }
        catch
        {
            return;
        }

        _ = DispatcherQueue?.TryEnqueue(() => ApplyAutoHideScrollBars(autoHide));
    }

    private void ApplyAutoHideScrollBars(bool autoHide)
    {
        _autoHideScrollBars = autoHide;
        if (!_autoHideScrollBars)
        {
            StopHideTimer();
        }
        else if (_isScrollbarVisible && !_isHovered && !_isDragging)
        {
            RestartHideTimer();
        }

        UpdateThumbVisuals();
    }

    private void HideTimer_Tick(object? sender, object e)
    {
        if (!_autoHideScrollBars || _isHovered || _isDragging)
        {
            StopHideTimer();
            return;
        }

        var remainingMs = _hideDeadlineMs - Environment.TickCount64;
        if (remainingMs > 16)
        {
            _hideTimer.Interval = TimeSpan.FromMilliseconds(remainingMs);
            return;
        }

        StopHideTimer();
        _isScrollbarVisible = false;
        UpdateThumbVisuals();
    }

    private void RevealTemporarily()
    {
        _isScrollbarVisible = true;
        UpdateThumbVisuals();
        if (_autoHideScrollBars && !_isHovered && !_isDragging)
        {
            RestartHideTimer();
        }
    }

    private void RestartHideTimer()
    {
        _hideDeadlineMs = Environment.TickCount64 + (long)AutoHideDelay.TotalMilliseconds;
        if (!_hideTimer.IsEnabled)
        {
            _hideTimer.Interval = AutoHideDelay;
            _hideTimer.Start();
        }
    }

    private void StopHideTimer()
    {
        _hideDeadlineMs = 0;
        if (_hideTimer.IsEnabled)
        {
            _hideTimer.Stop();
        }
    }

    private void UpdateThumbVisuals()
    {
        var isVisible = VerticalScrollbarMetrics.ShouldShowThumb(
            isScrollable: _lastMetrics.IsScrollable,
            autoHideScrollBars: _autoHideScrollBars,
            isTemporarilyVisible: _isScrollbarVisible,
            isHovered: _isHovered,
            isDragging: _isDragging);
        var isActive = _isHovered || _isDragging;

        if (_palette is { } palette)
        {
            var onSurface = palette.Scheme.OnSurface;
            if (_appliedThumbOnSurfaceArgb != onSurface || _appliedThumbActive != isActive)
            {
                _appliedThumbOnSurfaceArgb = onSurface;
                _appliedThumbActive = isActive;
                _thumbBorder.Background = ThemeBrushHelper.BrushFromArgb(
                    onSurface,
                    isActive ? ActiveThumbOpacity : IdleThumbOpacity);
            }
        }

        if (_appliedThumbVisible != isVisible)
        {
            _appliedThumbVisible = isVisible;
            _thumbBorder.Opacity = isVisible ? 1.0 : 0.0;
        }
    }

    private void OnPointerEntered(object sender, PointerRoutedEventArgs e)
    {
        _isHovered = true;
        if (!_lastMetrics.IsScrollable)
        {
            _isScrollbarVisible = false;
            UpdateThumbVisuals();
            return;
        }

        StopHideTimer();
        _isScrollbarVisible = true;
        UpdateThumbVisuals();
    }

    private void OnPointerExited(object sender, PointerRoutedEventArgs e)
    {
        _isHovered = false;
        if (!_lastMetrics.IsScrollable)
        {
            _isScrollbarVisible = false;
            UpdateThumbVisuals();
            return;
        }

        if (_autoHideScrollBars && !_isDragging)
        {
            RestartHideTimer();
        }
        UpdateThumbVisuals();
    }

    private void OnPointerPressed(object sender, PointerRoutedEventArgs e)
    {
        if (_scrollViewer is null || !_lastMetrics.IsScrollable)
        {
            return;
        }

        var point = e.GetCurrentPoint(this);
        if (!point.Properties.IsLeftButtonPressed)
        {
            return;
        }

        e.Handled = true;
        _isDragging = true;
        _isScrollbarVisible = true;
        StopHideTimer();

        if (CapturePointer(e.Pointer))
        {
            _capturedPointerId = e.Pointer.PointerId;
        }

        var localY = point.Position.Y - VerticalScrollbarMetrics.VerticalInset;
        var thumbStart = _lastMetrics.ThumbOffsetY;
        var thumbEnd = _lastMetrics.ThumbOffsetY + _lastMetrics.ThumbHeight;
        if (localY >= thumbStart && localY <= thumbEnd)
        {
            _dragStartThumbOffset = thumbStart;
        }
        else
        {
            var centeredThumbOffset = Math.Clamp(
                localY - _lastMetrics.ThumbHeight / 2.0,
                0.0,
                Math.Max(0.0, _lastTrackHeight - _lastMetrics.ThumbHeight));
            _dragStartThumbOffset = centeredThumbOffset;
            ScrollToThumbOffset(centeredThumbOffset);
        }

        _dragStartPointerY = localY;
        UpdateThumbVisuals();
    }

    private void OnPointerMoved(object sender, PointerRoutedEventArgs e)
    {
        if (!_isDragging || _scrollViewer is null || !_lastMetrics.IsScrollable)
        {
            return;
        }

        e.Handled = true;
        var localY = e.GetCurrentPoint(this).Position.Y - VerticalScrollbarMetrics.VerticalInset;
        var delta = localY - _dragStartPointerY;
        ScrollToThumbOffset(_dragStartThumbOffset + delta);
    }

    private void OnPointerReleased(object sender, PointerRoutedEventArgs e)
    {
        if (!_isDragging)
        {
            return;
        }

        e.Handled = true;
        if (_capturedPointerId == e.Pointer.PointerId)
        {
            ReleasePointerCapture(e.Pointer);
            _capturedPointerId = null;
        }

        EndDrag();
    }

    private void OnPointerWheelChanged(object sender, PointerRoutedEventArgs e)
    {
        if (_scrollViewer is null || !_lastMetrics.IsScrollable || _isDragging)
        {
            return;
        }

        var props = e.GetCurrentPoint(this).Properties;
        if (props.IsHorizontalMouseWheel || props.MouseWheelDelta == 0)
        {
            return;
        }

        var maxScrollOffset = Math.Max(0.0, _scrollViewer.ScrollableHeight);
        if (maxScrollOffset <= 0.0)
        {
            return;
        }

        var currentOffset = Math.Max(0.0, _scrollViewer.VerticalOffset);
        var stepPerDetent = VerticalScrollbarMetrics.WheelScrollStepDip(_scrollViewer.ViewportHeight);
        var nextOffset = VerticalScrollbarMetrics.NextOffsetForWheelDelta(
            currentOffsetY: currentOffset,
            mouseWheelDelta: props.MouseWheelDelta,
            maxScrollOffset: maxScrollOffset,
            stepPerDetent: stepPerDetent);

        e.Handled = true;
        if (Math.Abs(nextOffset - currentOffset) > 0.25)
        {
            _scrollViewer.ChangeView(null, nextOffset, null, disableAnimation: true);
            SyncFromScrollViewer(revealIfOffsetChanged: true);
        }
        else
        {
            RevealTemporarily();
        }
    }

    private void OnPointerCaptureLost(object sender, PointerRoutedEventArgs e)
    {
        _capturedPointerId = null;
        if (_isDragging)
        {
            EndDrag();
        }
    }

    private void EndDrag()
    {
        _isDragging = false;
        if (_autoHideScrollBars && !_isHovered && _lastMetrics.IsScrollable)
        {
            RestartHideTimer();
        }
        UpdateThumbVisuals();
    }

    private void ScrollToThumbOffset(double nextThumbOffset)
    {
        if (_scrollViewer is null || !_lastMetrics.IsScrollable)
        {
            return;
        }

        var targetOffset = VerticalScrollbarMetrics.ContentOffsetYForThumbOffset(
            thumbOffsetY: nextThumbOffset,
            thumbHeight: _lastMetrics.ThumbHeight,
            trackHeight: _lastTrackHeight,
            maxScrollOffset: _lastMetrics.MaxScrollOffset);
        _scrollViewer.ChangeView(null, targetOffset, null, disableAnimation: true);
        SyncFromScrollViewer(revealIfOffsetChanged: false);
    }
}
