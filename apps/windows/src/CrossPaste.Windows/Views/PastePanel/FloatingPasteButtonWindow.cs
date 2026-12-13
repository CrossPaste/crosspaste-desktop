using System.Collections.Concurrent;
using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI.Dispatching;

namespace CrossPaste.Windows;

/// <summary>
/// Strictly non-activating, always-on-top, per-pixel-alpha Win32 layered window for the floating
/// Paste Panel edge button (<c>CrossPaste Paste Panel Button</c>).
///
/// Mirrors Kotlin <c>PastePanelButtonWindow.kt</c> and <c>PastePanelButtonContent.kt</c> 1:1:
/// <list type="bullet">
///   <item>Renders the vertical brand-gradient circle with the centered white CrossPaste glyph at 55% scale.</item>
///   <item>Smoothly animates between <c>0.6</c> idle opacity and <c>1.0</c> while hovered or while the panel is open.</item>
///   <item>Never steals keyboard focus (<c>WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_LAYERED</c> + <c>MA_NOACTIVATE</c>).</item>
///   <item>Distinguishes click vs. drag using DPI-scaled touch slop while tracking global cursor coordinates across monitors.</item>
///   <item>Supports per-monitor DPI rescaling and right-click context menu callbacks.</item>
/// </list>
/// </summary>
internal sealed unsafe class FloatingPasteButtonWindow : IDisposable
{
    private const string WindowClassName = "CrossPasteFloatingPasteButtonWndClass";
    private const double OpacityAnimationDurationMs = 160.0;

    private static readonly ConcurrentDictionary<nint, FloatingPasteButtonWindow> Instances = new();
    private static ushort _registeredClassAtom;

    private readonly DispatcherQueue _dispatcherQueue;
    private readonly DispatcherQueueTimer _opacityTimer;
    private readonly DispatcherQueueTimer _dragPollTimer;

    private nint _hwnd;
    private nint _hBitmap;
    private int _renderedPixelSize;

    private PixelRect _currentRect;
    private double _dpiScale = 1.0;
    private PastePanelButtonSize _buttonSize = PastePanelButtonSize.Normal;
    private bool _isVisible;
    private bool _isHovered;
    private bool _isPanelOpen;
    private bool _trackingMouseLeave;

    private bool _isPointerDown;
    private bool _isDragging;
    private int _dragStartCursorX;
    private int _dragStartCursorY;
    private int _dragStartWindowX;
    private int _dragStartWindowY;

    private double _currentOpacity = PastePanelMetrics.ButtonIdleAlpha;
    private double _startOpacity = PastePanelMetrics.ButtonIdleAlpha;
    private double _targetOpacity = PastePanelMetrics.ButtonIdleAlpha;
    private DateTime _opacityAnimStartUtc;
    private bool _disposed;

    public FloatingPasteButtonWindow(DispatcherQueue dispatcherQueue)
    {
        _dispatcherQueue = dispatcherQueue;
        _opacityTimer = _dispatcherQueue.CreateTimer();
        _opacityTimer.Interval = TimeSpan.FromMilliseconds(16);
        _opacityTimer.IsRepeating = true;
        _opacityTimer.Tick += OnOpacityTimerTick;

        // Win32 SetCapture on a non-activating background window only delivers mouse events while
        // the cursor stays inside the window's visible rect. Poll global cursor & primary-button
        // state only while a press is active so fast drags across the button edge never stall.
        _dragPollTimer = _dispatcherQueue.CreateTimer();
        _dragPollTimer.Interval = TimeSpan.FromMilliseconds(12);
        _dragPollTimer.IsRepeating = true;
        _dragPollTimer.Tick += OnDragPollTimerTick;

        EnsureWindowClassRegistered();
        CreateNativeWindow();
    }

    public event Action? PrimaryClicked;
    public event Action? SecondaryClicked;
    public event Action<PixelRect>? Moved;

    public nint Hwnd => _hwnd;
    public bool IsVisible => _isVisible;
    public PixelRect CurrentRect => _currentRect;
    public double DpiScale => _dpiScale;

    public void ShowAt(PixelRect rect, double dpiScale, PastePanelButtonSize size)
    {
        if (_disposed || _hwnd == 0)
        {
            return;
        }

        _dpiScale = dpiScale > 0 ? dpiScale : 1.0;
        _buttonSize = size;
        _currentRect = rect;
        EnsureBitmapForSize(rect.Width);
        PresentCurrentBitmap();
        Win32Interop.ShowWindowNoActivateTopMost(_hwnd, _currentRect);
        _isVisible = true;
    }

    public void UpdateBounds(PixelRect rect, double dpiScale, PastePanelButtonSize size)
    {
        if (_disposed || _hwnd == 0)
        {
            return;
        }

        _dpiScale = dpiScale > 0 ? dpiScale : 1.0;
        _buttonSize = size;
        _currentRect = rect;
        EnsureBitmapForSize(rect.Width);
        PresentCurrentBitmap();

        if (_isVisible)
        {
            Win32Interop.MoveResizeNoActivateTopMost(_hwnd, _currentRect);
        }
    }

    public void Hide()
    {
        if (_disposed || _hwnd == 0)
        {
            return;
        }

        _isVisible = false;
        _isHovered = false;
        _trackingMouseLeave = false;
        CancelPointerInteraction();
        _opacityTimer.Stop();
        _currentOpacity = TargetOpacity;
        _targetOpacity = _currentOpacity;
        Win32Interop.ShowWindow(_hwnd, Win32Interop.SwHide);
    }

    public void SetPanelOpen(bool open)
    {
        if (_disposed || _isPanelOpen == open)
        {
            return;
        }

        _isPanelOpen = open;
        AnimateOpacityTo(TargetOpacity);
    }

    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }

        _disposed = true;
        _opacityTimer.Stop();
        _opacityTimer.Tick -= OnOpacityTimerTick;
        _dragPollTimer.Stop();
        _dragPollTimer.Tick -= OnDragPollTimerTick;

        if (_hwnd != 0)
        {
            Instances.TryRemove(_hwnd, out _);
            _ = Win32Interop.DestroyWindow(_hwnd);
            _hwnd = 0;
        }

        DestroyBitmap();
    }

    private double TargetOpacity =>
        (_isHovered || _isPanelOpen) ? 1.0 : PastePanelMetrics.ButtonIdleAlpha;

    private static void EnsureWindowClassRegistered()
    {
        if (_registeredClassAtom != 0)
        {
            return;
        }

        _registeredClassAtom = Win32Interop.RegisterNativeWindowClass(WindowClassName, &StaticWndProc);
    }

    private void CreateNativeWindow()
    {
        var exStyle = (uint)(Win32Interop.WsExLayered
            | Win32Interop.WsExNoActivate
            | Win32Interop.WsExTopMost
            | Win32Interop.WsExToolWindow);
        var style = unchecked((uint)Win32Interop.WsPopup);
        var hInst = Win32Interop.GetModuleHandle(0);

        _hwnd = Win32Interop.CreateWindowEx(
            exStyle,
            WindowClassName,
            PastePanelMetrics.ButtonWindowTitle,
            style,
            0,
            0,
            48,
            48,
            0,
            0,
            hInst,
            0);

        if (_hwnd != 0)
        {
            Instances[_hwnd] = this;
        }
    }

    private void EnsureBitmapForSize(int pixelSize)
    {
        var clamped = Math.Max(16, pixelSize);
        if (_hBitmap != 0 && _renderedPixelSize == clamped)
        {
            return;
        }

        DestroyBitmap();
        var pixels = PastePanelButtonBitmapRenderer.RenderPremultipliedBgra32(clamped);
        _hBitmap = Win32Interop.CreatePremultipliedDibBitmap(clamped, clamped, pixels);
        _renderedPixelSize = _hBitmap != 0 ? clamped : 0;
    }

    private void DestroyBitmap()
    {
        if (_hBitmap != 0)
        {
            _ = Win32Interop.DeleteObject(_hBitmap);
            _hBitmap = 0;
            _renderedPixelSize = 0;
        }
    }

    private void PresentCurrentBitmap()
    {
        if (_hwnd == 0 || _hBitmap == 0)
        {
            return;
        }

        var alphaByte = (byte)Math.Round(Math.Clamp(_currentOpacity, 0.0, 1.0) * 255.0);
        _ = Win32Interop.PresentLayeredBitmap(
            _hwnd,
            _hBitmap,
            _currentRect.X,
            _currentRect.Y,
            _currentRect.Width,
            _currentRect.Height,
            alphaByte);
    }

    private void AnimateOpacityTo(double target)
    {
        if (Math.Abs(target - _targetOpacity) < 0.005 && !_opacityTimer.IsRunning)
        {
            return;
        }

        _startOpacity = _currentOpacity;
        _targetOpacity = target;
        _opacityAnimStartUtc = DateTime.UtcNow;

        if (!_isVisible)
        {
            _currentOpacity = target;
            _opacityTimer.Stop();
            return;
        }

        if (!_opacityTimer.IsRunning)
        {
            _opacityTimer.Start();
        }
    }

    private void OnOpacityTimerTick(DispatcherQueueTimer sender, object args)
    {
        if (_disposed || !_isVisible)
        {
            _opacityTimer.Stop();
            return;
        }

        var elapsed = (DateTime.UtcNow - _opacityAnimStartUtc).TotalMilliseconds;
        var t = Math.Clamp(elapsed / OpacityAnimationDurationMs, 0.0, 1.0);
        // Smooth ease-in-out cubic
        var eased = t < 0.5 ? 4.0 * t * t * t : 1.0 - Math.Pow(-2.0 * t + 2.0, 3.0) / 2.0;
        _currentOpacity = _startOpacity + (_targetOpacity - _startOpacity) * eased;
        PresentCurrentBitmap();

        if (t >= 1.0)
        {
            _currentOpacity = _targetOpacity;
            _opacityTimer.Stop();
        }
    }

    private void CancelPointerInteraction()
    {
        _dragPollTimer.Stop();
        _isPointerDown = false;
        _isDragging = false;
    }

    private void OnDragPollTimerTick(DispatcherQueueTimer sender, object args)
    {
        if (_disposed || !_isPointerDown)
        {
            _dragPollTimer.Stop();
            return;
        }

        var hasCursor = Win32Interop.TryGetCursorPosition(out var cx, out var cy);
        if (hasCursor)
        {
            UpdateDragFromCursor(cx, cy);
        }

        if (!Win32Interop.IsPrimaryMouseButtonDown())
        {
            CompletePointerInteraction(hasCursor && IsPointInsideCurrentRect(cx, cy));
        }
    }

    private bool IsPointInsideCurrentRect(int x, int y) =>
        x >= _currentRect.X
        && x < _currentRect.X + _currentRect.Width
        && y >= _currentRect.Y
        && y < _currentRect.Y + _currentRect.Height;

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvStdcall)])]
    private static nint StaticWndProc(nint hWnd, uint msg, nuint wParam, nint lParam)
    {
        if (Instances.TryGetValue(hWnd, out var instance))
        {
            try
            {
                return instance.HandleMessage(hWnd, msg, wParam, lParam);
            }
            catch
            {
                // Never propagate managed exceptions across a Win32 WndProc boundary.
            }
        }

        return Win32Interop.DefWindowProc(hWnd, msg, wParam, lParam);
    }

    private nint HandleMessage(nint hWnd, uint msg, nuint wParam, nint lParam)
    {
        switch (msg)
        {
            case Win32Interop.WmMouseActivate:
                return Win32Interop.MaNoActivate;

            case Win32Interop.WmSetCursor:
                Win32Interop.SetHandCursor();
                return 1;

            case Win32Interop.WmMouseMove:
                HandleMouseMove();
                return 0;

            case Win32Interop.WmMouseLeave:
                _trackingMouseLeave = false;
                if (_isHovered)
                {
                    _isHovered = false;
                    AnimateOpacityTo(TargetOpacity);
                }
                return 0;

            case Win32Interop.WmLButtonDown:
                HandleLeftButtonDown();
                return 0;

            case Win32Interop.WmLButtonUp:
                HandleLeftButtonUp();
                return 0;

            case Win32Interop.WmRButtonDown:
                return 0;

            case Win32Interop.WmRButtonUp:
                _dispatcherQueue.TryEnqueue(() => SecondaryClicked?.Invoke());
                return 0;

            case Win32Interop.WmDpiChanged:
                HandleDpiChanged(wParam);
                return 0;

            case Win32Interop.WmDestroy:
                Instances.TryRemove(hWnd, out _);
                return 0;
        }

        return Win32Interop.DefWindowProc(hWnd, msg, wParam, lParam);
    }

    private void HandleMouseMove()
    {
        if (!_trackingMouseLeave)
        {
            _trackingMouseLeave = true;
            Win32Interop.TrackWindowMouseLeave(_hwnd);
        }

        if (!_isHovered)
        {
            _isHovered = true;
            AnimateOpacityTo(TargetOpacity);
        }

        if (_isPointerDown)
        {
            UpdateDragFromGlobalCursor();
        }
    }

    private void UpdateDragFromGlobalCursor()
    {
        if (!_isPointerDown || !Win32Interop.TryGetCursorPosition(out var cx, out var cy))
        {
            return;
        }

        UpdateDragFromCursor(cx, cy);
    }

    private void UpdateDragFromCursor(int cx, int cy)
    {
        if (!_isPointerDown)
        {
            return;
        }

        var dx = cx - _dragStartCursorX;
        var dy = cy - _dragStartCursorY;
        if (!_isDragging && PastePanelMetrics.ExceedsDragThreshold(dx, dy, _dpiScale))
        {
            _isDragging = true;
        }

        if (_isDragging)
        {
            var nextX = _dragStartWindowX + dx;
            var nextY = _dragStartWindowY + dy;
            var nextScale = Win32Interop.GetMonitorDpiScaleForPoint(cx, cy, _hwnd);
            var nextSizePx = PastePanelMetrics.ButtonSizePixels(_buttonSize, nextScale);

            if (Math.Abs(nextScale - _dpiScale) > 0.01 || nextSizePx != _currentRect.Width)
            {
                _dpiScale = nextScale;
                _currentRect = new PixelRect(nextX, nextY, nextSizePx, nextSizePx);
                EnsureBitmapForSize(nextSizePx);
                PresentCurrentBitmap();
            }
            else if (nextX != _currentRect.X || nextY != _currentRect.Y)
            {
                _currentRect = _currentRect with { X = nextX, Y = nextY };
                _ = Win32Interop.SetWindowPos(
                    _hwnd,
                    Win32Interop.HwndTopMost,
                    nextX,
                    nextY,
                    0,
                    0,
                    Win32Interop.SwpNoSize | Win32Interop.SwpNoActivate);
            }
        }
    }

    private void HandleLeftButtonDown()
    {
        if (!Win32Interop.TryGetCursorPosition(out var cx, out var cy))
        {
            return;
        }

        _isPointerDown = true;
        _isDragging = false;
        _dragStartCursorX = cx;
        _dragStartCursorY = cy;
        _dragStartWindowX = _currentRect.X;
        _dragStartWindowY = _currentRect.Y;
        if (!_dragPollTimer.IsRunning)
        {
            _dragPollTimer.Start();
        }
    }

    private void HandleLeftButtonUp()
    {
        if (!_isPointerDown)
        {
            return;
        }

        UpdateDragFromGlobalCursor();
        CompletePointerInteraction(releasedInsideWindow: true);
    }

    private void CompletePointerInteraction(bool releasedInsideWindow)
    {
        if (!_isPointerDown)
        {
            return;
        }

        var wasDragging = _isDragging;
        _isPointerDown = false;
        _isDragging = false;
        _dragPollTimer.Stop();

        if (wasDragging)
        {
            var finalRect = _currentRect;
            _dispatcherQueue.TryEnqueue(() => Moved?.Invoke(finalRect));
        }
        else if (releasedInsideWindow)
        {
            _dispatcherQueue.TryEnqueue(() => PrimaryClicked?.Invoke());
        }
    }

    private void HandleDpiChanged(nuint wParam)
    {
        var dpiX = (uint)(wParam & 0xFFFF);
        if (dpiX == 0)
        {
            return;
        }

        var newScale = dpiX / 96.0;
        var newPx = PastePanelMetrics.ButtonSizePixels(_buttonSize, newScale);
        _dpiScale = newScale;
        _currentRect = _currentRect with { Width = newPx, Height = newPx };
        EnsureBitmapForSize(newPx);
        PresentCurrentBitmap();
        if (!_isDragging)
        {
            var updatedRect = _currentRect;
            _dispatcherQueue.TryEnqueue(() => Moved?.Invoke(updatedRect));
        }
    }
}
