using System.Diagnostics;
using CrossPaste.Core;
using CrossPaste.FFI;
using Microsoft.UI;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;
using Windows.Foundation;
using Windows.UI.ViewManagement;
using XamlPath = Microsoft.UI.Xaml.Shapes.Path;

namespace CrossPaste.Windows;

/// <summary>
/// Brand-gradient CrossPaste logo tile whose clipboard glyph traces itself once each time the view
/// loads, matching Kotlin <c>AnimatedCrossPasteLogo</c> and macOS <c>AnimatedCrossPasteLogoView</c>.
/// </summary>
internal sealed partial class AnimatedCrossPasteLogoView : Grid
{
    private readonly Action? _onDebugToggle;
    private readonly XamlPath[] _strokePaths;
    private readonly PathGeometry[] _fullStrokeGeometries;
    private readonly XamlPath _shoulderPath;
    private readonly Stopwatch _stopwatch = new();

    private bool _isRenderingSubscribed;
    private bool _detached;
    private int _debugTapCount;
    private DateTime _debugFirstTapUtc = DateTime.MinValue;

    public AnimatedCrossPasteLogoView(
        BrandGradient brandGradientColors,
        double size = 64.0,
        Action? onDebugToggle = null)
    {
        _onDebugToggle = onDebugToggle;

        Width = size;
        Height = size;
        HorizontalAlignment = HorizontalAlignment.Center;
        VerticalAlignment = VerticalAlignment.Center;

        var whiteBrush = new SolidColorBrush(Colors.White);
        var canvas = new Canvas
        {
            Width = CrossPasteGlyphSpec.Viewport,
            Height = CrossPasteGlyphSpec.Viewport,
            IsHitTestVisible = false,
        };

        var strokeSpecs = CrossPasteGlyphSpec.Strokes;
        _strokePaths = new XamlPath[strokeSpecs.Count];
        _fullStrokeGeometries = new PathGeometry[strokeSpecs.Count];

        for (var i = 0; i < strokeSpecs.Count; i++)
        {
            var spec = strokeSpecs[i];
            var fullGeometry = CreatePathGeometry(spec.Start, spec.Segments, isClosed: false);
            _fullStrokeGeometries[i] = fullGeometry;

            var strokePath = new XamlPath
            {
                Stroke = whiteBrush,
                StrokeThickness = spec.StrokeWidth,
                StrokeStartLineCap = spec.FlatCapWhenComplete ? PenLineCap.Flat : PenLineCap.Round,
                StrokeEndLineCap = PenLineCap.Round,
                StrokeLineJoin = PenLineJoin.Round,
                Visibility = Visibility.Collapsed,
                IsHitTestVisible = false,
            };
            _strokePaths[i] = strokePath;
            canvas.Children.Add(strokePath);
        }

        _shoulderPath = new XamlPath
        {
            Fill = whiteBrush,
            Data = CreatePathGeometry(
                CrossPasteGlyphSpec.ShoulderStart,
                CrossPasteGlyphSpec.ShoulderSegments,
                isClosed: true),
            Opacity = 0.0,
            Visibility = Visibility.Collapsed,
            IsHitTestVisible = false,
        };
        canvas.Children.Add(_shoulderPath);

        var brandGradient = new LinearGradientBrush
        {
            StartPoint = new Point(0.5, 0.0),
            EndPoint = new Point(0.5, 1.0),
        };
        brandGradient.GradientStops.Add(new GradientStop
        {
            Color = ThemeBrushHelper.ColorFromArgb(brandGradientColors.Top),
            Offset = 0.0,
        });
        brandGradient.GradientStops.Add(new GradientStop
        {
            Color = ThemeBrushHelper.ColorFromArgb(brandGradientColors.Middle),
            Offset = 0.5,
        });
        brandGradient.GradientStops.Add(new GradientStop
        {
            Color = ThemeBrushHelper.ColorFromArgb(brandGradientColors.Bottom),
            Offset = 1.0,
        });

        var cornerRadius = new CornerRadius(size / 4.0);
        var logoTile = new Border
        {
            Width = size,
            Height = size,
            CornerRadius = cornerRadius,
            Background = brandGradient,
            Padding = new Thickness(size * 0.1),
            Child = new Viewbox
            {
                Stretch = Stretch.Uniform,
                Child = canvas,
            },
        };

        var plainButtonStyle = Application.Current.Resources["CrossPastePlainButtonStyle"] as Style;
        var button = new Button
        {
            Style = plainButtonStyle,
            Width = size,
            Height = size,
            CornerRadius = cornerRadius,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            Content = logoTile,
        };
        AutomationProperties.SetName(button, "CrossPaste Logo");
        button.Click += OnLogoButtonClick;
        Children.Add(button);

        Loaded += OnLoaded;
        Unloaded += OnUnloaded;
    }

    public void Detach()
    {
        if (_detached)
        {
            return;
        }

        _detached = true;
        StopAnimation();
        Loaded -= OnLoaded;
        Unloaded -= OnUnloaded;
    }

    private void OnLoaded(object sender, RoutedEventArgs e)
    {
        if (_detached)
        {
            return;
        }

        if (!CheckSystemAnimationsEnabled())
        {
            StopAnimation();
            ApplyProgress(1.0);
            return;
        }

        ApplyProgress(0.0);
        _stopwatch.Restart();
        StartAnimation();
    }

    private void OnUnloaded(object sender, RoutedEventArgs e)
    {
        StopAnimation();
    }

    private void StartAnimation()
    {
        if (_isRenderingSubscribed)
        {
            return;
        }

        CompositionTarget.Rendering += OnCompositionRendering;
        _isRenderingSubscribed = true;
    }

    private void StopAnimation()
    {
        if (!_isRenderingSubscribed)
        {
            return;
        }

        CompositionTarget.Rendering -= OnCompositionRendering;
        _isRenderingSubscribed = false;
        _stopwatch.Stop();
    }

    private void OnCompositionRendering(object? sender, object args)
    {
        if (_detached)
        {
            StopAnimation();
            return;
        }

        var rawFraction = _stopwatch.Elapsed.TotalSeconds / CrossPasteGlyphSpec.TraceDurationSeconds;
        if (rawFraction >= 1.0)
        {
            ApplyProgress(1.0);
            StopAnimation();
            return;
        }

        var eased = CrossPasteGlyphSpec.EvaluateEasing(rawFraction);
        ApplyProgress(eased);
    }

    private void ApplyProgress(double progress)
    {
        var clamped = Math.Clamp(progress, 0.0, 1.0);
        var penAt = clamped * CrossPasteGlyphSpec.TotalLength;
        var strokes = CrossPasteGlyphSpec.Strokes;

        var travelled = 0.0;
        for (var i = 0; i < strokes.Count; i++)
        {
            var spec = strokes[i];
            var path = _strokePaths[i];
            var drawn = Math.Clamp(penAt - travelled, 0.0, spec.Length);
            travelled += spec.Length;

            if (drawn <= 0.0)
            {
                path.Visibility = Visibility.Collapsed;
                continue;
            }

            path.Visibility = Visibility.Visible;
            if (drawn >= spec.Length)
            {
                var completedCap = spec.FlatCapWhenComplete ? PenLineCap.Flat : PenLineCap.Round;
                if (path.StrokeStartLineCap != completedCap)
                {
                    path.StrokeStartLineCap = completedCap;
                }

                if (path.StrokeEndLineCap != completedCap)
                {
                    path.StrokeEndLineCap = completedCap;
                }

                if (!ReferenceEquals(path.Data, _fullStrokeGeometries[i]))
                {
                    path.Data = _fullStrokeGeometries[i];
                }
            }
            else
            {
                if (path.StrokeStartLineCap != PenLineCap.Round)
                {
                    path.StrokeStartLineCap = PenLineCap.Round;
                }

                if (path.StrokeEndLineCap != PenLineCap.Round)
                {
                    path.StrokeEndLineCap = PenLineCap.Round;
                }

                var trimmedSegments = spec.TrimToLength(drawn);
                path.Data = CreatePathGeometry(spec.Start, trimmedSegments, isClosed: false);
            }
        }

        var shoulderAlpha = CrossPasteGlyphSpec.ComputeShoulderAlpha(clamped);
        if (shoulderAlpha > 0.0)
        {
            _shoulderPath.Opacity = shoulderAlpha;
            _shoulderPath.Visibility = Visibility.Visible;
        }
        else
        {
            _shoulderPath.Opacity = 0.0;
            _shoulderPath.Visibility = Visibility.Collapsed;
        }
    }

    private void OnLogoButtonClick(object sender, RoutedEventArgs e)
    {
        if (_onDebugToggle is null)
        {
            return;
        }

        var now = DateTime.UtcNow;
        if ((now - _debugFirstTapUtc).TotalSeconds > 5.0)
        {
            _debugFirstTapUtc = now;
            _debugTapCount = 1;
        }
        else
        {
            _debugTapCount++;
        }

        if (_debugTapCount >= 5)
        {
            _debugTapCount = 0;
            _debugFirstTapUtc = DateTime.MinValue;
            _onDebugToggle();
        }
    }

    private static bool CheckSystemAnimationsEnabled()
    {
        try
        {
            return new UISettings().AnimationsEnabled;
        }
        catch
        {
            return true;
        }
    }

    private static PathGeometry CreatePathGeometry(
        GlyphPoint start,
        IReadOnlyList<GlyphSegment> segments,
        bool isClosed)
    {
        var figure = new PathFigure
        {
            StartPoint = new Point(start.X, start.Y),
            IsClosed = isClosed,
            IsFilled = isClosed,
        };

        foreach (var seg in segments)
        {
            if (seg.IsCubic)
            {
                figure.Segments.Add(new BezierSegment
                {
                    Point1 = new Point(seg.Control1.X, seg.Control1.Y),
                    Point2 = new Point(seg.Control2.X, seg.Control2.Y),
                    Point3 = new Point(seg.End.X, seg.End.Y),
                });
            }
            else
            {
                figure.Segments.Add(new LineSegment
                {
                    Point = new Point(seg.End.X, seg.End.Y),
                });
            }
        }

        var geometry = new PathGeometry();
        geometry.Figures.Add(figure);
        return geometry;
    }
}
