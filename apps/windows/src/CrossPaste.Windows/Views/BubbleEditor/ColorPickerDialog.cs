using System.Runtime.InteropServices.WindowsRuntime;
using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using Microsoft.UI.Xaml.Shapes;
using Windows.UI;
using Colors = Microsoft.UI.Colors;

namespace CrossPaste.Windows;

/// <summary>
/// Native WinUI 3 color picker dialog for editing a <see cref="PasteKind.Color"/> clipboard card,
/// matching Kotlin <c>DesktopUISupport.openColorPicker</c> and macOS <c>ColorPickerSheetView</c>.
/// </summary>
internal static class ColorPickerDialog
{
    public static async Task<int?> ShowAsync(
        XamlRoot xamlRoot,
        int initialArgb,
        ThemePalette palette,
        LocaleStore localeStore,
        ElementTheme requestedTheme = ElementTheme.Default)
    {
        var selectedArgb = initialArgb;
        var isSyncing = false;
        var isHexInvalid = false;

        var initial = ColorFormatting.FromArgbInt32(initialArgb);
        var initialUiColor = Color.FromArgb(initial.A, initial.R, initial.G, initial.B);

        // Live checkerboard + color swatch preview
        var checkerboardCanvas = new Canvas { IsHitTestVisible = false };
        var swatchFill = new Border
        {
            Background = new SolidColorBrush(initialUiColor),
        };
        var hexOverlayLabel = new TextBlock
        {
            Text = ColorFormatting.ToKotlinRgbaHexString(initialArgb),
            FontFamily = new FontFamily("Consolas"),
            FontSize = 18,
            FontWeight = FontWeights.SemiBold,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };
        var hexOverlayBadge = new Border
        {
            CornerRadius = new CornerRadius(6),
            Padding = new Thickness(10, 3, 10, 3),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            Child = hexOverlayLabel,
        };

        void ApplyHexOverlayStyle(int argb)
        {
            var style = CardColorAccessibility.ResolveCheckerboardTextStyle(
                argb,
                palette.Scheme.SurfaceContainerHigh);
            hexOverlayLabel.Foreground = ThemeBrushHelper.BrushFromArgb(style.TextArgb);
            hexOverlayBadge.Background = style.BadgeBackgroundArgb is uint badgeArgb
                ? ThemeBrushHelper.BrushFromArgb(badgeArgb)
                : new SolidColorBrush(Colors.Transparent);
        }

        ApplyHexOverlayStyle(initialArgb);

        var previewGrid = new Grid { Height = 76 };
        previewGrid.Children.Add(checkerboardCanvas);
        previewGrid.Children.Add(swatchFill);
        previewGrid.Children.Add(hexOverlayBadge);
        previewGrid.SizeChanged += (_, e) => RenderCheckerboard(checkerboardCanvas, e.NewSize.Width, e.NewSize.Height);

        var previewBorder = new Border
        {
            CornerRadius = new CornerRadius(10),
            BorderThickness = new Thickness(1),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant),
            Child = previewGrid,
        };

        var picker = new ColorPicker
        {
            Color = initialUiColor,
            ColorSpectrumShape = ColorSpectrumShape.Box,
            IsColorSpectrumVisible = true,
            IsColorSliderVisible = true,
            IsAlphaEnabled = true,
            IsAlphaSliderVisible = true,
            IsColorPreviewVisible = false,
            IsColorChannelTextInputVisible = false,
            IsAlphaTextInputVisible = false,
            IsHexInputVisible = false,
            IsMoreButtonVisible = false,
            HorizontalAlignment = HorizontalAlignment.Stretch,
        };

        var hexBox = new TextBox
        {
            Text = ColorFormatting.ToRgbaHexString(initialArgb),
            PlaceholderText = "#RRGGBB",
            FontFamily = new FontFamily("Consolas"),
            FontSize = 13,
            HorizontalAlignment = HorizontalAlignment.Stretch,
        };

        var contentStack = new StackPanel
        {
            Spacing = 12,
            Width = 312,
        };
        contentStack.Children.Add(previewBorder);
        contentStack.Children.Add(picker);
        contentStack.Children.Add(hexBox);

        var dialog = new ContentDialog
        {
            XamlRoot = xamlRoot,
            RequestedTheme = requestedTheme,
            FlowDirection = localeStore.IsRightToLeft ? FlowDirection.RightToLeft : FlowDirection.LeftToRight,
            Title = localeStore.T("color_picker"),
            Content = contentStack,
            PrimaryButtonText = localeStore.T("save"),
            CloseButtonText = localeStore.T("cancel"),
            DefaultButton = ContentDialogButton.Primary,
            IsPrimaryButtonEnabled = true,
        };

        void UpdatePreview(int argb)
        {
            var c = ColorFormatting.FromArgbInt32(argb);
            swatchFill.Background = new SolidColorBrush(Color.FromArgb(c.A, c.R, c.G, c.B));
            hexOverlayLabel.Text = ColorFormatting.ToKotlinRgbaHexString(argb);
            ApplyHexOverlayStyle(argb);
        }

        picker.ColorChanged += (_, args) =>
        {
            if (isSyncing)
            {
                return;
            }
            var c = args.NewColor;
            var nextArgb = ColorFormatting.PackArgb(c.A, c.R, c.G, c.B);
            if (nextArgb == selectedArgb && !isHexInvalid)
            {
                return;
            }
            isSyncing = true;
            try
            {
                selectedArgb = nextArgb;
                isHexInvalid = false;
                dialog.IsPrimaryButtonEnabled = true;
                hexBox.Text = ColorFormatting.ToRgbaHexString(nextArgb);
                hexBox.ClearValue(Control.BorderBrushProperty);
                UpdatePreview(nextArgb);
            }
            finally
            {
                isSyncing = false;
            }
        };

        hexBox.TextChanged += (_, _) =>
        {
            if (isSyncing)
            {
                return;
            }
            if (ColorFormatting.TryParseHexColor(hexBox.Text, out var parsedArgb))
            {
                isHexInvalid = false;
                dialog.IsPrimaryButtonEnabled = true;
                hexBox.ClearValue(Control.BorderBrushProperty);
                if (parsedArgb != selectedArgb)
                {
                    isSyncing = true;
                    try
                    {
                        selectedArgb = parsedArgb;
                        var c = ColorFormatting.FromArgbInt32(parsedArgb);
                        picker.Color = Color.FromArgb(c.A, c.R, c.G, c.B);
                        UpdatePreview(parsedArgb);
                    }
                    finally
                    {
                        isSyncing = false;
                    }
                }
            }
            else
            {
                isHexInvalid = true;
                dialog.IsPrimaryButtonEnabled = false;
                hexBox.BorderBrush = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Error);
            }
        };

        var result = await dialog.ShowAsync();
        if (result == ContentDialogResult.Primary && !isHexInvalid && selectedArgb != initialArgb)
        {
            return selectedArgb;
        }
        return null;
    }

    internal static void RenderCheckerboard(Canvas canvas, double width, double height)
    {
        canvas.Children.Clear();
        if (width <= 0 || height <= 0)
        {
            return;
        }

        const int tilePx = 8;
        var pixelWidth = Math.Clamp((int)Math.Ceiling(width), 1, 1024);
        var pixelHeight = Math.Clamp((int)Math.Ceiling(height), 1, 1024);
        var pixels = new byte[pixelWidth * pixelHeight * 4];

        // Premultiplied BGRA equivalents of:
        //   light = Color.FromArgb(230, 255, 255, 255) -> (230, 230, 230, 230)
        //   dark  = Color.FromArgb(72, 128, 128, 128)  -> (36, 36, 36, 72)
        const byte lightChannel = 230;
        const byte lightAlpha = 230;
        const byte darkChannel = 36;
        const byte darkAlpha = 72;

        for (var y = 0; y < pixelHeight; y++)
        {
            var rowParity = (y / tilePx) & 1;
            var rowOffset = y * pixelWidth * 4;
            for (var x = 0; x < pixelWidth; x++)
            {
                var isLight = (((x / tilePx) & 1) ^ rowParity) == 0;
                var channel = isLight ? lightChannel : darkChannel;
                var alpha = isLight ? lightAlpha : darkAlpha;
                var idx = rowOffset + x * 4;
                pixels[idx] = channel;
                pixels[idx + 1] = channel;
                pixels[idx + 2] = channel;
                pixels[idx + 3] = alpha;
            }
        }

        var wb = new WriteableBitmap(pixelWidth, pixelHeight);
        using (var stream = wb.PixelBuffer.AsStream())
        {
            stream.Write(pixels, 0, pixels.Length);
        }
        wb.Invalidate();

        var image = new Image
        {
            Source = wb,
            Width = width,
            Height = height,
            Stretch = Stretch.Fill,
            IsHitTestVisible = false,
        };
        Canvas.SetLeft(image, 0);
        Canvas.SetTop(image, 0);
        canvas.Children.Add(image);
    }
}
