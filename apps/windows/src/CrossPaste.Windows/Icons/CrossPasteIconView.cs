#nullable enable

using System;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Data;
using Microsoft.UI.Xaml.Markup;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using XamlPath = Microsoft.UI.Xaml.Shapes.Path;

namespace CrossPaste.Windows.Icons;

/// <summary>
/// Renders any shared <see cref="CrossPasteIcon"/> in WinUI 3.
/// Monochrome icons render as native vector geometry bound to <see cref="Control.Foreground"/>
/// so they automatically adapt to light/dark themes and button states; multicolor icons render
/// via <see cref="SvgImageSource"/> from shared repository SVG assets.
/// </summary>
public sealed partial class CrossPasteIconView : ContentControl
{
    public static readonly DependencyProperty IconProperty = DependencyProperty.Register(
        nameof(Icon),
        typeof(CrossPasteIcon),
        typeof(CrossPasteIconView),
        new PropertyMetadata(CrossPasteIcon.Search, OnVisualPropertyChanged));

    public static readonly DependencyProperty IconSizeProperty = DependencyProperty.Register(
        nameof(IconSize),
        typeof(double),
        typeof(CrossPasteIconView),
        new PropertyMetadata(16.0, OnVisualPropertyChanged));

    public CrossPasteIconView()
    {
        IsTabStop = false;
        HorizontalContentAlignment = HorizontalAlignment.Center;
        VerticalContentAlignment = VerticalAlignment.Center;
        RebuildVisual();
    }

    public CrossPasteIcon Icon
    {
        get => (CrossPasteIcon)GetValue(IconProperty);
        set => SetValue(IconProperty, value);
    }

    public double IconSize
    {
        get => (double)GetValue(IconSizeProperty);
        set => SetValue(IconSizeProperty, value);
    }

    private static void OnVisualPropertyChanged(DependencyObject d, DependencyPropertyChangedEventArgs e)
    {
        if (d is CrossPasteIconView view)
        {
            view.RebuildVisual();
        }
    }

    private void RebuildVisual()
    {
        var spec = CrossPasteIconCatalog.Get(Icon);
        var size = Math.Max(1.0, IconSize);
        Width = size;
        Height = size;

        switch (spec.Mode)
        {
            case CrossPasteIconMode.MonochromeFill:
            {
                if (spec.FillPaths is null || spec.FillPaths.Length == 0)
                {
                    Content = null;
                    return;
                }

                var canvas = new Canvas
                {
                    Width = 24.0,
                    Height = 24.0,
                };

                for (var i = 0; i < spec.FillPaths.Length; i++)
                {
                    var pathMarkup = spec.FillPaths[i];
                    var geometry = (Geometry)XamlBindingHelper.ConvertValue(typeof(Geometry), pathMarkup);
                    var shape = new XamlPath
                    {
                        Data = geometry,
                        Opacity = spec.FillOpacities is not null && i < spec.FillOpacities.Length
                            ? spec.FillOpacities[i]
                            : 1.0,
                    };
                    shape.SetBinding(
                        Microsoft.UI.Xaml.Shapes.Shape.FillProperty,
                        new Binding
                        {
                            Source = this,
                            Path = new PropertyPath(nameof(Foreground)),
                            Mode = BindingMode.OneWay,
                        });
                    canvas.Children.Add(shape);
                }

                Content = new Viewbox
                {
                    Width = size,
                    Height = size,
                    Stretch = Stretch.Uniform,
                    Child = canvas,
                };
                break;
            }

            case CrossPasteIconMode.MonochromeStroke:
            {
                if (string.IsNullOrEmpty(spec.StrokePath))
                {
                    Content = null;
                    return;
                }

                var geometry = (Geometry)XamlBindingHelper.ConvertValue(typeof(Geometry), spec.StrokePath);
                var shape = new XamlPath
                {
                    Data = geometry,
                    StrokeThickness = spec.StrokeWidth,
                    StrokeStartLineCap = PenLineCap.Round,
                    StrokeEndLineCap = PenLineCap.Round,
                    StrokeLineJoin = PenLineJoin.Round,
                };
                shape.SetBinding(
                    Microsoft.UI.Xaml.Shapes.Shape.StrokeProperty,
                    new Binding
                    {
                        Source = this,
                        Path = new PropertyPath(nameof(Foreground)),
                        Mode = BindingMode.OneWay,
                    });

                var canvas = new Canvas
                {
                    Width = 24.0,
                    Height = 24.0,
                };
                canvas.Children.Add(shape);

                Content = new Viewbox
                {
                    Width = size,
                    Height = size,
                    Stretch = Stretch.Uniform,
                    Child = canvas,
                };
                break;
            }

            case CrossPasteIconMode.Multicolor:
            {
                if (string.IsNullOrEmpty(spec.AssetRelativePath))
                {
                    Content = null;
                    return;
                }

                Content = new Image
                {
                    Width = size,
                    Height = size,
                    Stretch = Stretch.Uniform,
                    Source = new SvgImageSource(new Uri($"ms-appx:///{spec.AssetRelativePath}")),
                };
                break;
            }
        }
    }
}
