using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI.Composition;
using Microsoft.UI.Composition.SystemBackdrops;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Media;
using Windows.UI;

namespace CrossPaste.Windows;

/// <summary>
/// Custom WinUI 3 <see cref="SystemBackdrop"/> backed by <see cref="DesktopAcrylicController"/>
/// that pins <see cref="SystemBackdropConfiguration.IsInputActive"/> to <c>true</c>.
///
/// WinUI's built-in <see cref="DesktopAcrylicBackdrop"/> disables behind-window blur and switches
/// to an opaque fallback color whenever its host window is inactive. Strictly non-activating
/// floating panels (<c>WS_EX_NOACTIVATE</c>) are never active, so keeping <c>IsInputActive = true</c>
/// preserves live frosted-glass translucency at all times — matching macOS
/// <c>NSVisualEffectView.state = .active</c>.
/// </summary>
internal sealed partial class AlwaysActiveDesktopAcrylicBackdrop : SystemBackdrop
{
    // Tuned to match macOS PastePanelListPanel (behind-window blur + GeneralBackground tint):
    // Light mode gets a crisp frosted sheen; dark mode keeps rich translucent depth without muddying text.
    private const float LightTintOpacity = 0.56f;
    private const float LightLuminosityOpacity = 0.72f;
    private const float DarkTintOpacity = 0.62f;
    private const float DarkLuminosityOpacity = 0.78f;

    private DesktopAcrylicController? _controller;
    private SystemBackdropConfiguration? _configuration;

    private bool _isDark;
    private Color _tintColor;
    private float _tintOpacity;
    private float _luminosityOpacity;

    public AlwaysActiveDesktopAcrylicBackdrop(ThemePalette initialPalette)
    {
        StorePalette(initialPalette);
    }

    public bool IsActive => _controller is not null;

    public void UpdateAppearance(ThemePalette palette)
    {
        StorePalette(palette);
        ApplyControllerStyle();
        ApplyConfiguration();
    }

    protected override void OnTargetConnected(
        ICompositionSupportsSystemBackdrop connectedTarget,
        XamlRoot xamlRoot)
    {
        base.OnTargetConnected(connectedTarget, xamlRoot);

        if (_controller is not null)
        {
            return;
        }

        _controller = new DesktopAcrylicController
        {
            Kind = DesktopAcrylicKind.Thin,
        };
        ApplyControllerStyle();

        _configuration = GetDefaultSystemBackdropConfiguration(connectedTarget, xamlRoot);
        ApplyConfiguration();
        _controller.AddSystemBackdropTarget(connectedTarget);
    }

    protected override void OnTargetDisconnected(ICompositionSupportsSystemBackdrop disconnectedTarget)
    {
        base.OnTargetDisconnected(disconnectedTarget);

        if (_controller is not null)
        {
            try
            {
                _controller.RemoveSystemBackdropTarget(disconnectedTarget);
            }
            catch
            {
                // Ignore teardown races when the host window is closing.
            }

            _controller.Dispose();
            _controller = null;
        }

        _configuration = null;
    }

    protected override void OnDefaultSystemBackdropConfigurationChanged(
        ICompositionSupportsSystemBackdrop target,
        XamlRoot xamlRoot)
    {
        // Re-assert IsInputActive = true and the app's explicit ThemeMode whenever Windows
        // notifies a focus/theme change so the floating panel never snaps to a flat fallback fill.
        if (_controller is null)
        {
            return;
        }

        _configuration = GetDefaultSystemBackdropConfiguration(target, xamlRoot);
        ApplyConfiguration();
    }

    private void StorePalette(ThemePalette palette)
    {
        _isDark = palette.IsDark;
        _tintColor = ThemeBrushHelper.ColorFromArgb(palette.Ui.GeneralBackground);
        _tintOpacity = palette.IsDark ? DarkTintOpacity : LightTintOpacity;
        _luminosityOpacity = palette.IsDark ? DarkLuminosityOpacity : LightLuminosityOpacity;
    }

    private void ApplyControllerStyle()
    {
        if (_controller is null)
        {
            return;
        }

        _controller.TintColor = _tintColor;
        _controller.FallbackColor = _tintColor;
        _controller.TintOpacity = _tintOpacity;
        _controller.LuminosityOpacity = _luminosityOpacity;
    }

    private void ApplyConfiguration()
    {
        if (_controller is null || _configuration is null)
        {
            return;
        }

        _configuration.IsInputActive = true;
        _configuration.Theme = _isDark ? SystemBackdropTheme.Dark : SystemBackdropTheme.Light;
        _controller.SetSystemBackdropConfiguration(_configuration);
    }
}
