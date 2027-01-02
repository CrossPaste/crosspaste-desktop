using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Documents;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Animation;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Foundation;
using Windows.UI.Text;
using Windows.UI.ViewManagement;
using FontWeights = Microsoft.UI.Text.FontWeights;

namespace CrossPaste.Windows;

/// <summary>
/// 1:1 WinUI 3 port of Kotlin <c>PreSidePreviewView.kt</c> + <c>PasteProgressbar</c>:
/// full-card shimmer skeleton with a top <c>CardTitleHeight</c> bar that switches to a live
/// <c>#FFC3FF93</c> sync progress bar whenever transfer progress is active, and a bottom
/// <c>16 epx</c>-inset <c>16 epx</c>-radius shimmer content block.
/// </summary>
internal sealed partial class PreSidePreviewView : Grid
{
    private readonly Border _topShimmerBar;
    private readonly Grid _progressHost;
    private readonly Border _progressFill;
    private readonly Border _bodyShimmerBlock;
    private readonly RowDefinition _headerRow;
    private readonly LinearGradientBrush _shimmerBrush;
    private readonly Storyboard? _shimmerStoryboard;

    private double _cardSize;
    private double _titleHeight;
    private PasteSyncProgressItem? _progress;
    private bool _isPanelVisible = true;
    private bool _animationsEnabled;

    public PreSidePreviewView(SearchWindowMetrics metrics, ThemePalette palette, PasteSyncProgressItem? progress)
    {
        _cardSize = metrics.CardSize;
        _titleHeight = metrics.CardTitleHeight;
        _progress = progress;
        _animationsEnabled = CheckSystemAnimationsEnabled();

        Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.PasteBackground);

        _headerRow = new RowDefinition { Height = new GridLength(metrics.CardTitleHeight) };
        RowDefinitions.Add(_headerRow);
        RowDefinitions.Add(new RowDefinition { Height = new GridLength(1, GridUnitType.Star) });

        _shimmerBrush = CreateShimmerBrush(palette.Ui.PasteShimmerColor);

        _topShimmerBar = new Border
        {
            Background = _shimmerBrush,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };

        _progressFill = new Border
        {
            Background = ThemeBrushHelper.BrushFromArgb(SyncProgressListenerBridge.ProgressFillArgb),
            HorizontalAlignment = HorizontalAlignment.Left,
            VerticalAlignment = VerticalAlignment.Stretch,
            Width = 0,
        };

        _progressHost = new Grid
        {
            Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Background),
            Visibility = Visibility.Collapsed,
            Children = { _progressFill },
        };

        var topSlot = new Grid
        {
            Children = { _topShimmerBar, _progressHost },
        };
        SetRow(topSlot, 0);
        Children.Add(topSlot);

        _bodyShimmerBlock = new Border
        {
            Margin = new Thickness(16),
            CornerRadius = new CornerRadius(16),
            Background = _shimmerBrush,
        };
        SetRow(_bodyShimmerBlock, 1);
        Children.Add(_bodyShimmerBlock);

        if (_animationsEnabled)
        {
            _shimmerStoryboard = BuildShimmerStoryboard(_shimmerBrush);
        }

        UpdateSyncProgress(progress);
        Loaded += (_, _) => SyncAnimationPlayback();
        Unloaded += (_, _) => _shimmerStoryboard?.Stop();
    }

    public void UpdateThemeAndMetrics(SearchWindowMetrics metrics, ThemePalette palette)
    {
        _cardSize = metrics.CardSize;
        _titleHeight = metrics.CardTitleHeight;
        _headerRow.Height = new GridLength(metrics.CardTitleHeight);
        Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.PasteBackground);
        _progressHost.Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Background);

        var shimmerColor = palette.Ui.PasteShimmerColor;
        if (_shimmerBrush.GradientStops.Count == 3)
        {
            _shimmerBrush.GradientStops[0].Color = ThemeBrushHelper.ColorFromArgb(shimmerColor, 0.30);
            _shimmerBrush.GradientStops[1].Color = ThemeBrushHelper.ColorFromArgb(shimmerColor, 0.85);
            _shimmerBrush.GradientStops[2].Color = ThemeBrushHelper.ColorFromArgb(shimmerColor, 0.30);
        }

        ApplyProgressWidth();
    }

    public void UpdateSyncProgress(PasteSyncProgressItem? progress)
    {
        _progress = progress;
        var fraction = SyncProgressListenerBridge.ComputeProgressFraction(progress);
        if (fraction.HasValue)
        {
            _topShimmerBar.Visibility = Visibility.Collapsed;
            _progressHost.Visibility = Visibility.Visible;
            _progressFill.Width = Math.Max(0.0, _cardSize * fraction.Value);
        }
        else
        {
            _progressHost.Visibility = Visibility.Collapsed;
            _topShimmerBar.Visibility = Visibility.Visible;
        }
    }

    public void SetPanelVisibility(bool isVisible)
    {
        _isPanelVisible = isVisible;
        SyncAnimationPlayback();
    }

    private void ApplyProgressWidth()
    {
        var fraction = SyncProgressListenerBridge.ComputeProgressFraction(_progress);
        if (fraction.HasValue)
        {
            _progressFill.Width = Math.Max(0.0, _cardSize * fraction.Value);
        }
    }

    private void SyncAnimationPlayback()
    {
        if (_shimmerStoryboard is null)
        {
            return;
        }
        if (_isPanelVisible && IsLoaded)
        {
            _shimmerStoryboard.Begin();
        }
        else
        {
            _shimmerStoryboard.Stop();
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

    private static LinearGradientBrush CreateShimmerBrush(uint shimmerArgb)
    {
        var brush = new LinearGradientBrush
        {
            StartPoint = new Point(0, 0.5),
            EndPoint = new Point(1, 0.5),
            RelativeTransform = new TranslateTransform { X = 0 },
        };
        brush.GradientStops.Add(new GradientStop { Color = ThemeBrushHelper.ColorFromArgb(shimmerArgb, 0.30), Offset = 0.0 });
        brush.GradientStops.Add(new GradientStop { Color = ThemeBrushHelper.ColorFromArgb(shimmerArgb, 0.85), Offset = 0.5 });
        brush.GradientStops.Add(new GradientStop { Color = ThemeBrushHelper.ColorFromArgb(shimmerArgb, 0.30), Offset = 1.0 });
        return brush;
    }

    private static Storyboard BuildShimmerStoryboard(LinearGradientBrush brush)
    {
        var anim = new DoubleAnimation
        {
            From = -1.0,
            To = 1.0,
            Duration = new Duration(TimeSpan.FromMilliseconds(1200)),
            RepeatBehavior = RepeatBehavior.Forever,
            // Animating LinearGradientBrush.RelativeTransform is a WinUI dependent animation
            // and is silently skipped unless EnableDependentAnimation is explicitly enabled.
            EnableDependentAnimation = true,
        };
        Storyboard.SetTarget(anim, brush.RelativeTransform);
        Storyboard.SetTargetProperty(anim, "X");

        var sb = new Storyboard();
        sb.Children.Add(anim);
        return sb;
    }
}

/// <summary>
/// UI-thread <see cref="DispatcherTimer"/> frame player for multi-frame images (such as animated
/// WebP) where WinUI <see cref="BitmapImage.IsAnimatedBitmap"/> is <c>false</c>.
/// </summary>
internal sealed class AnimatedFramePlayer : IDisposable
{
    private readonly Image _target;
    private readonly IReadOnlyList<AnimatedImageFrame> _frames;
    private readonly DispatcherTimer _timer;
    private int _frameIndex;
    private bool _disposed;

    public AnimatedFramePlayer(Image target, IReadOnlyList<AnimatedImageFrame> frames)
    {
        _target = target;
        _frames = frames;
        _timer = new DispatcherTimer();
        _timer.Tick += OnTick;
        if (_frames.Count > 0)
        {
            _target.Source = _frames[0].Bitmap;
            _timer.Interval = _frames[0].Delay;
        }
    }

    public void Start()
    {
        if (_disposed || _frames.Count < 2 || _timer.IsEnabled)
        {
            return;
        }
        _timer.Interval = _frames[_frameIndex].Delay;
        _timer.Start();
    }

    public void Stop()
    {
        if (_timer.IsEnabled)
        {
            _timer.Stop();
        }
    }

    public void Dispose()
    {
        if (_disposed)
        {
            return;
        }
        _disposed = true;
        _timer.Stop();
        _timer.Tick -= OnTick;
        _target.Source = null;
    }

    private void OnTick(object? sender, object e)
    {
        if (_disposed || _frames.Count < 2)
        {
            _timer.Stop();
            return;
        }

        _frameIndex = (_frameIndex + 1) % _frames.Count;
        var next = _frames[_frameIndex];
        _target.Source = next.Bitmap;
        if (_timer.Interval != next.Delay)
        {
            _timer.Interval = next.Delay;
        }
    }
}

/// <summary>
/// Modular 1:1 WinUI 3 builders matching Kotlin <c>BottomGradient.kt</c>, <c>UrlBottomSolid.kt</c>,
/// <c>FileBottomSolid.kt</c>, <c>PasteUrlIcon.kt</c>, <c>ImageSidePreviewView.kt</c>,
/// <c>FilesSidePreviewView.kt</c>, and <c>VideoFilePreviewContent.kt</c>.
/// </summary>
internal static class CardVisualBuilders
{
    public const double BottomGradientHeight = 36.0;
    public const double RichTextFontSize = 14.0;
    public const double RichTextLineHeight = 17.5; // 1.25em on 14 epx
    public const double TextCardFontSize = 16.0;
    public const double TextCardLineHeight = 20.0;
    public const double FileIconMassiveSize = 96.0;

    private static readonly UrlMiddleEllipsisFormatter SharedUrlFormatter = new();

    /// <summary>
    /// 1:1 port of Kotlin <c>BottomGradient.kt</c>: 36 epx height, 6-stop vertical fade
    /// (<c>0.2, 0.8, 0.9, 1, 1, 1</c>), 12 epx Medium <c>#8A8A8A8A</c> text with mid-gray contrast guard.
    /// </summary>
    public static Border BuildBottomGradient(string text, uint backgroundArgb, FontFamily? fontFamily = null)
    {
        var gradient = new LinearGradientBrush
        {
            StartPoint = new Point(0.5, 0.0),
            EndPoint = new Point(0.5, 1.0),
        };
        gradient.GradientStops.Add(new GradientStop { Color = ThemeBrushHelper.ColorFromArgb(backgroundArgb, 0.2), Offset = 0.0 });
        gradient.GradientStops.Add(new GradientStop { Color = ThemeBrushHelper.ColorFromArgb(backgroundArgb, 0.8), Offset = 0.2 });
        gradient.GradientStops.Add(new GradientStop { Color = ThemeBrushHelper.ColorFromArgb(backgroundArgb, 0.9), Offset = 0.4 });
        gradient.GradientStops.Add(new GradientStop { Color = ThemeBrushHelper.ColorFromArgb(backgroundArgb, 1.0), Offset = 0.6 });
        gradient.GradientStops.Add(new GradientStop { Color = ThemeBrushHelper.ColorFromArgb(backgroundArgb, 1.0), Offset = 0.8 });
        gradient.GradientStops.Add(new GradientStop { Color = ThemeBrushHelper.ColorFromArgb(backgroundArgb, 1.0), Offset = 1.0 });

        var inkArgb = CardColorAccessibility.ResolveBottomGradientTextArgb(backgroundArgb);
        var label = new TextBlock
        {
            Text = text,
            FontSize = 12,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(inkArgb),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            TextAlignment = TextAlignment.Center,
            MaxLines = 1,
            TextTrimming = TextTrimming.CharacterEllipsis,
        };
        if (fontFamily is not null)
        {
            label.FontFamily = fontFamily;
        }
        return new Border
        {
            Height = BottomGradientHeight,
            VerticalAlignment = VerticalAlignment.Bottom,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            Background = gradient,
            Padding = new Thickness(16, 0, 16, 0),
            IsHitTestVisible = false,
            Child = label,
        };
    }

    /// <summary>
    /// Renders a normalized <see cref="RichTextDocument"/> into a read-only WinUI 3
    /// <see cref="RichTextBlock"/> with 14 epx / 1.25x line height, inline styles, and
    /// <see cref="TextHighlighter"/> background spans.
    /// </summary>
    public static RichTextBlock BuildRichTextBlock(
        RichTextDocument document,
        uint defaultTextArgb,
        FontFamily? fontFamily = null)
    {
        var rtb = new RichTextBlock
        {
            IsTextSelectionEnabled = false,
            FontSize = RichTextFontSize,
            LineHeight = RichTextLineHeight,
            LineStackingStrategy = LineStackingStrategy.BlockLineHeight,
            MaxLines = 9,
            TextTrimming = TextTrimming.CharacterEllipsis,
            TextWrapping = TextWrapping.Wrap,
            Foreground = ThemeBrushHelper.BrushFromArgb(defaultTextArgb),
            Margin = new Thickness(12),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Top,
        };
        if (fontFamily is not null)
        {
            rtb.FontFamily = fontFamily;
        }

        var highlightRangesByBg = new Dictionary<uint, List<TextRange>>();
        var contentOffset = 0;

        for (var pIndex = 0; pIndex < document.Paragraphs.Length; pIndex++)
        {
            var srcPara = document.Paragraphs[pIndex];
            var para = new Paragraph
            {
                LineHeight = RichTextLineHeight,
                LineStackingStrategy = LineStackingStrategy.BlockLineHeight,
                Margin = new Thickness(0),
            };

            if (srcPara.Runs.Length == 0)
            {
                para.Inlines.Add(new Run { Text = " " });
                contentOffset += 1;
            }
            else
            {
                foreach (var srcRun in srcPara.Runs)
                {
                    if (string.IsNullOrEmpty(srcRun.Text))
                    {
                        continue;
                    }

                    var run = new Run { Text = srcRun.Text };
                    var style = srcRun.Style;
                    if (style.Bold)
                    {
                        run.FontWeight = FontWeights.Bold;
                    }
                    if (style.Italic)
                    {
                        run.FontStyle = FontStyle.Italic;
                    }
                    var decorations = TextDecorations.None;
                    if (style.Underline)
                    {
                        decorations |= TextDecorations.Underline;
                    }
                    if (style.Strikethrough)
                    {
                        decorations |= TextDecorations.Strikethrough;
                    }
                    if (decorations != TextDecorations.None)
                    {
                        run.TextDecorations = decorations;
                    }
                    if (style.ForegroundArgb is int fgRaw)
                    {
                        var fgUint = unchecked((uint)fgRaw);
                        if (((fgUint >> 24) & 0xFF) > 0)
                        {
                            run.Foreground = ThemeBrushHelper.BrushFromArgb(fgUint);
                        }
                    }

                    if (style.BackgroundArgb is int bgRaw)
                    {
                        var bgUint = unchecked((uint)bgRaw);
                        if (((bgUint >> 24) & 0xFF) > 0)
                        {
                            if (!highlightRangesByBg.TryGetValue(bgUint, out var list))
                            {
                                list = new List<TextRange>();
                                highlightRangesByBg[bgUint] = list;
                            }
                            list.Add(new TextRange
                            {
                                StartIndex = contentOffset,
                                Length = srcRun.Text.Length,
                            });
                        }
                    }

                    para.Inlines.Add(run);
                    contentOffset += srcRun.Text.Length;
                }
            }

            rtb.Blocks.Add(para);
            // WinUI RichTextBlock TextHighlighter indices count one '\r' break between paragraphs.
            contentOffset += 1;
        }

        foreach (var (bgArgb, ranges) in highlightRangesByBg)
        {
            var highlighter = new TextHighlighter
            {
                Background = ThemeBrushHelper.BrushFromArgb(bgArgb),
            };
            foreach (var range in ranges)
            {
                highlighter.Ranges.Add(range);
            }
            rtb.TextHighlighters.Add(highlighter);
        }

        return rtb;
    }

    // Reusable UI-thread TextBlock probes & cached line heights eliminate per-iteration
    // TextBlock allocations and redundant `"Ag"` height measurements during URL formatting.
    private static TextBlock? _singleLineProbe;
    private static TextBlock? _wrapProbe;
    private static readonly Dictionary<string, double> _singleLineHeightCache = new(StringComparer.Ordinal);

    /// <summary>
    /// Formats a URL for <see cref="BuildUrlBottomSolid"/> using WinUI <see cref="TextBlock"/>
    /// layout measurement and Kotlin's 60% middle-ellipsis algorithm.
    /// </summary>
    public static string FormatUrlMiddleEllipsis(
        string url,
        int maxLines,
        double availableWidth,
        FontFamily? fontFamily = null,
        double fontSize = 12.0)
    {
        var fontKey = $"{fontFamily?.Source ?? "default"}@{fontSize:0.#}";
        return SharedUrlFormatter.Format(
            url,
            maxLines,
            availableWidth,
            measure: (text, lines, width) => MeasureWinUiText(text, lines, width, fontFamily, fontSize, fontKey),
            fontCacheKey: fontKey,
            ellipsisPosition: 0.6,
            fitsSingleLine: (text, width) => FitsSingleLineWinUiText(text, width, fontFamily, fontSize));
    }

    private static TextBlock GetSingleLineProbe(FontFamily? fontFamily, double fontSize)
    {
        var probe = _singleLineProbe ??= new TextBlock { TextWrapping = TextWrapping.NoWrap };
        probe.FontSize = fontSize;
        probe.FontFamily = fontFamily ?? FontFamily.XamlAutoFontFamily;
        return probe;
    }

    private static bool FitsSingleLineWinUiText(
        string text,
        double availableWidth,
        FontFamily? fontFamily,
        double fontSize)
    {
        var probe = GetSingleLineProbe(fontFamily, fontSize);
        probe.Text = text;
        probe.Measure(new Size(double.PositiveInfinity, double.PositiveInfinity));
        return probe.DesiredSize.Width <= availableWidth + 0.5;
    }

    private static double GetSingleLineHeight(FontFamily? fontFamily, double fontSize, string fontKey)
    {
        if (_singleLineHeightCache.TryGetValue(fontKey, out var cached))
        {
            return cached;
        }

        var probe = GetSingleLineProbe(fontFamily, fontSize);
        probe.Text = "Ag";
        probe.Measure(new Size(double.PositiveInfinity, double.PositiveInfinity));
        var h = Math.Max(1.0, probe.DesiredSize.Height);
        if (_singleLineHeightCache.Count >= 64)
        {
            _singleLineHeightCache.Clear();
        }
        _singleLineHeightCache[fontKey] = h;
        return h;
    }

    private static TextLayoutMetrics MeasureWinUiText(
        string text,
        int maxLines,
        double availableWidth,
        FontFamily? fontFamily,
        double fontSize,
        string fontKey)
    {
        if (maxLines == 1)
        {
            var probe = GetSingleLineProbe(fontFamily, fontSize);
            probe.Text = text;
            probe.Measure(new Size(double.PositiveInfinity, double.PositiveInfinity));
            if (probe.DesiredSize.Width <= availableWidth + 0.5)
            {
                return new TextLayoutMetrics(1, false, [text.Length]);
            }

            // Binary search UTF-16 offset that fits on line 1 (only reached for multi-line split callers).
            var lo = 1;
            var hi = text.Length;
            var best = 1;
            while (lo <= hi)
            {
                var mid = (lo + hi) / 2;
                var safeMid = mid < text.Length && char.IsLowSurrogate(text[mid]) ? mid - 1 : mid;
                if (safeMid <= 0)
                {
                    lo = mid + 1;
                    continue;
                }
                probe.Text = text[..safeMid];
                probe.Measure(new Size(double.PositiveInfinity, double.PositiveInfinity));
                if (probe.DesiredSize.Width <= availableWidth + 0.5)
                {
                    best = safeMid;
                    lo = mid + 1;
                }
                else
                {
                    hi = mid - 1;
                }
            }
            return new TextLayoutMetrics(1, true, [best]);
        }

        var singleLineHeight = GetSingleLineHeight(fontFamily, fontSize, fontKey);
        var wrapProbe = _wrapProbe ??= new TextBlock { TextWrapping = TextWrapping.Wrap };
        wrapProbe.FontSize = fontSize;
        wrapProbe.FontFamily = fontFamily ?? FontFamily.XamlAutoFontFamily;
        wrapProbe.Text = text;
        wrapProbe.Measure(new Size(availableWidth, double.PositiveInfinity));
        var estimatedLines = Math.Max(1, (int)Math.Round(wrapProbe.DesiredSize.Height / singleLineHeight));
        var overflow = wrapProbe.DesiredSize.Height > singleLineHeight * (maxLines + 0.35);
        return new TextLayoutMetrics(Math.Min(estimatedLines, maxLines), overflow, overflow ? [] : [text.Length]);
    }

    /// <summary>
    /// 1:1 port of Kotlin <c>PasteUrlIcon(size = xxxxLarge)</c> fallback:
    /// <c>36 × 36</c> rounded-10 container (<c>url</c> pastel bg + <c>18 epx</c> link glyph) in <c>48 × 48</c>.
    /// </summary>
    public static Grid BuildUrlFallbackIcon(ThemePalette palette)
    {
        var urlColors = palette.PasteTypeIcons.Url;
        return new Grid
        {
            Width = 48,
            Height = 48,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            Children =
            {
                new Border
                {
                    Width = 36,
                    Height = 36,
                    CornerRadius = new CornerRadius(10),
                    Background = ThemeBrushHelper.BrushFromArgb(urlColors.BgColor),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center,
                    Child = new CrossPasteIconView
                    {
                        Icon = CrossPasteIcon.Link,
                        IconSize = 18,
                        Foreground = ThemeBrushHelper.BrushFromArgb(urlColors.Color),
                        HorizontalAlignment = HorizontalAlignment.Center,
                        VerticalAlignment = VerticalAlignment.Center,
                    },
                },
            },
        };
    }

    /// <summary>
    /// 1:1 port of Kotlin <c>UrlBottomSolid.kt</c>: 60 epx <c>TopBackground</c> bar, 14 epx Bold
    /// optional OG title, 12 epx <c>OnSurface @ 0.65</c> scheme-stripped middle-ellipsis URL.
    /// </summary>
    public static Border BuildUrlBottomSolid(
        string? title,
        string url,
        double cardWidth,
        ThemePalette palette,
        FontFamily? fontFamily = null)
    {
        var hasTitle = !string.IsNullOrWhiteSpace(title);
        var urlMaxLines = hasTitle ? 1 : 2;
        var availableWidth = Math.Max(1.0, cardWidth - 16.0);
        var formattedUrl = FormatUrlMiddleEllipsis(url, urlMaxLines, availableWidth, fontFamily, fontSize: 12.0);

        var stack = new StackPanel
        {
            VerticalAlignment = VerticalAlignment.Center,
            Spacing = 2,
        };
        if (hasTitle)
        {
            var titleBlock = new TextBlock
            {
                Text = DisplayTextBounds.BoundedLabel(title!),
                FontSize = 14,
                FontWeight = FontWeights.Bold,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
                MaxLines = 1,
                TextTrimming = TextTrimming.CharacterEllipsis,
            };
            if (fontFamily is not null)
            {
                titleBlock.FontFamily = fontFamily;
            }
            stack.Children.Add(titleBlock);
        }

        var urlBlock = new TextBlock
        {
            Text = formattedUrl,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface, 0.65),
            MaxLines = urlMaxLines,
            TextWrapping = urlMaxLines > 1 ? TextWrapping.Wrap : TextWrapping.NoWrap,
            TextTrimming = TextTrimming.CharacterEllipsis,
        };
        if (fontFamily is not null)
        {
            urlBlock.FontFamily = fontFamily;
        }
        stack.Children.Add(urlBlock);

        return new Border
        {
            Height = SearchWindowMetrics.BottomBarHeight,
            VerticalAlignment = VerticalAlignment.Bottom,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.TopBackground),
            Padding = new Thickness(8, 0, 8, 0),
            Child = stack,
        };
    }

    /// <summary>
    /// 1:1 port of Kotlin <c>FileBottomSolid.kt</c>: 60 epx <c>TopBackground</c> bar, 14 epx Bold
    /// optional title, 12 epx <c>OnSurface @ 0.65</c> subtitle (<c>"in_folder · size/Folder/list"</c>).
    /// </summary>
    public static Border BuildFileBottomSolid(
        FileCardDisplayInfo displayInfo,
        ThemePalette palette,
        FontFamily? fontFamily = null)
    {
        var hasTitle = !string.IsNullOrWhiteSpace(displayInfo.Title);
        var subtitleMaxLines = hasTitle ? 1 : 2;

        var stack = new StackPanel
        {
            VerticalAlignment = VerticalAlignment.Center,
            Spacing = 2,
        };
        if (hasTitle)
        {
            var titleBlock = new TextBlock
            {
                Text = DisplayTextBounds.BoundedLabel(displayInfo.Title!),
                FontSize = 14,
                FontWeight = FontWeights.Bold,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
                MaxLines = 1,
                TextTrimming = TextTrimming.CharacterEllipsis,
            };
            if (fontFamily is not null)
            {
                titleBlock.FontFamily = fontFamily;
            }
            stack.Children.Add(titleBlock);
        }

        if (!string.IsNullOrWhiteSpace(displayInfo.Subtitle))
        {
            var subtitleBlock = new TextBlock
            {
                Text = DisplayTextBounds.BoundedLabel(displayInfo.Subtitle),
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface, 0.65),
                MaxLines = subtitleMaxLines,
                TextWrapping = subtitleMaxLines > 1 ? TextWrapping.Wrap : TextWrapping.NoWrap,
                TextTrimming = TextTrimming.CharacterEllipsis,
            };
            if (fontFamily is not null)
            {
                subtitleBlock.FontFamily = fontFamily;
            }
            stack.Children.Add(subtitleBlock);
        }

        return new Border
        {
            Height = SearchWindowMetrics.BottomBarHeight,
            VerticalAlignment = VerticalAlignment.Bottom,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            Background = ThemeBrushHelper.BrushFromArgb(palette.Ui.TopBackground),
            Padding = new Thickness(8),
            Child = stack,
        };
    }

    /// <summary>
    /// Wraps an <see cref="Image"/> in a clipped host applying Kotlin <see cref="SmartImageDisplayStrategy"/>
    /// (<c>FillWidth + TopCenter</c> for long screenshots, <c>Crop + Center</c> for similar ratios,
    /// <c>Fit + Center</c> for disparate ratios).
    /// </summary>
    public static Grid BuildSmartImageHost(
        ImageSource source,
        double srcWidth,
        double srcHeight,
        double containerWidth,
        double containerHeight,
        SmartImageDisplayStrategy? strategy = null) =>
        BuildSmartImageHost(source, srcWidth, srcHeight, containerWidth, containerHeight, out _, strategy);

    public static Grid BuildSmartImageHost(
        ImageSource source,
        double srcWidth,
        double srcHeight,
        double containerWidth,
        double containerHeight,
        out Image image,
        SmartImageDisplayStrategy? strategy = null,
        bool topCropped = false)
    {
        image = new Image { Source = source };
        if (topCropped)
        {
            // Bitmap was pre-cropped to the visible top slice of a FillWidth long screenshot;
            // render at the slice's true aspect ratio anchored at TopCenter without stretching.
            var sliceAspect = srcWidth > 0 ? srcHeight / srcWidth : 1.0;
            image.Width = containerWidth;
            image.Height = Math.Max(containerHeight, containerWidth * sliceAspect);
            image.Stretch = Stretch.UniformToFill;
            image.HorizontalAlignment = HorizontalAlignment.Center;
            image.VerticalAlignment = VerticalAlignment.Top;
        }
        else
        {
            var strat = strategy ?? SmartImageDisplayStrategy.Default;
            var mode = strat.Compute(srcWidth, srcHeight, containerWidth, containerHeight);
            switch (mode.ContentScale)
            {
                case SmartImageContentScale.FillWidth:
                    var aspect = srcWidth > 0 ? srcHeight / srcWidth : 1.0;
                    image.Width = containerWidth;
                    image.Height = Math.Max(containerHeight, containerWidth * aspect);
                    image.Stretch = Stretch.UniformToFill;
                    image.HorizontalAlignment = HorizontalAlignment.Center;
                    image.VerticalAlignment = VerticalAlignment.Top;
                    break;

                case SmartImageContentScale.Crop:
                    image.Stretch = Stretch.UniformToFill;
                    image.HorizontalAlignment = HorizontalAlignment.Center;
                    image.VerticalAlignment = VerticalAlignment.Center;
                    break;

                default:
                    image.Stretch = Stretch.Uniform;
                    image.HorizontalAlignment = HorizontalAlignment.Center;
                    image.VerticalAlignment = VerticalAlignment.Center;
                    break;
            }
        }

        return new Grid
        {
            Width = containerWidth,
            Height = containerHeight,
            Clip = new RectangleGeometry { Rect = new Rect(0, 0, containerWidth, containerHeight) },
            Children = { image },
        };
    }

    /// <summary>
    /// Wraps a vector <see cref="SvgImageSource"/> centered inside the card content bounds while
    /// preserving the SVG's intrinsic aspect ratio.
    /// </summary>
    public static Grid BuildSvgImageHost(
        SvgImageSource source,
        double containerWidth,
        double containerHeight)
    {
        var image = new Image
        {
            Source = source,
            Stretch = Stretch.Uniform,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };
        return new Grid
        {
            Width = containerWidth,
            Height = containerHeight,
            Clip = new RectangleGeometry { Rect = new Rect(0, 0, containerWidth, containerHeight) },
            Children = { image },
        };
    }

    /// <summary>
    /// Material 3 <c>Error</c>/<c>OnError</c> count badge (<c>2..99+</c>) placed top-right with 16 epx inset.
    /// </summary>
    public static Border BuildCountBadge(uint count, ThemePalette palette, FontFamily? fontFamily = null)
    {
        var label = new TextBlock
        {
            Text = ImageCardDisplayHelper.CountBadgeLabel(count),
            FontSize = 11,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnError),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };
        if (fontFamily is not null)
        {
            label.FontFamily = fontFamily;
        }
        return new Border
        {
            MinWidth = 18,
            Height = 18,
            Padding = new Thickness(6, 0, 6, 0),
            CornerRadius = new CornerRadius(9),
            Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Error),
            HorizontalAlignment = HorizontalAlignment.Right,
            VerticalAlignment = VerticalAlignment.Top,
            Margin = new Thickness(0, 16, 16, 0),
            IsHitTestVisible = false,
            Child = label,
        };
    }

    /// <summary>
    /// 1:1 port of Kotlin <c>ImageSidePreviewView.kt</c> (<c>ImageInfoLabels</c> + <c>ImageInfoLabel.kt</c>)
    /// and macOS <c>ImageInfoLabelsView</c>: optional dedicated <c>in_folder</c> pill row above a
    /// centered wrapping <c>FlowRow</c> of format, resolution, and file size pills
    /// (<c>12 epx Medium</c>, <c>white @ 0.90</c>, <c>black @ 0.50</c>, <c>6 epx</c> radius,
    /// <c>8×4</c> padding, <c>12 epx</c> bottom margin).
    /// </summary>
    public static StackPanel BuildImageInfoLabels(
        string? externalFolderLabel,
        IReadOnlyList<string> metadataChips,
        double maxWidth,
        FontFamily? fontFamily = null)
    {
        var spacing = ImageCardDisplayHelper.ImageInfoLabelChipSpacing;
        var outer = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = spacing,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Bottom,
            Margin = new Thickness(8, 0, 8, ImageCardDisplayHelper.ImageInfoLabelBottomMargin),
            IsHitTestVisible = false,
        };

        var available = Math.Max(40.0, maxWidth - 16.0);
        if (!string.IsNullOrWhiteSpace(externalFolderLabel))
        {
            var folderPill = CreateImageInfoPill(externalFolderLabel.Trim(), available, fontFamily);
            folderPill.HorizontalAlignment = HorizontalAlignment.Center;
            outer.Children.Add(folderPill);
        }

        if (metadataChips.Count > 0)
        {
            var currentRow = CreateCenteredRow(spacing);
            var currentRowWidth = 0.0;

            foreach (var chip in metadataChips)
            {
                if (string.IsNullOrWhiteSpace(chip))
                {
                    continue;
                }

                var pill = CreateImageInfoPill(chip, available, fontFamily);
                pill.Measure(new Size(available, double.PositiveInfinity));
                var pillWidth = pill.DesiredSize.Width;

                if (currentRow.Children.Count > 0 && currentRowWidth + spacing + pillWidth > available)
                {
                    outer.Children.Add(currentRow);
                    currentRow = CreateCenteredRow(spacing);
                    currentRowWidth = 0.0;
                }

                currentRow.Children.Add(pill);
                currentRowWidth += (currentRow.Children.Count > 1 ? spacing : 0.0) + pillWidth;
            }

            if (currentRow.Children.Count > 0)
            {
                outer.Children.Add(currentRow);
            }
        }

        return outer;

        static Border CreateImageInfoPill(string text, double maxPillWidth, FontFamily? family)
        {
            var tb = new TextBlock
            {
                Text = text,
                FontSize = ImageCardDisplayHelper.ImageInfoLabelFontSize,
                FontWeight = FontWeights.Medium,
                CharacterSpacing = ImageCardDisplayHelper.ImageInfoLabelCharacterSpacing,
                Foreground = ThemeBrushHelper.BrushFromArgb(0xFFFF_FFFFu, ImageCardDisplayHelper.ImageInfoLabelTextAlpha),
                MaxLines = 1,
                TextTrimming = TextTrimming.CharacterEllipsis,
            };
            if (family is not null)
            {
                tb.FontFamily = family;
            }
            return new Border
            {
                MaxWidth = maxPillWidth,
                Padding = new Thickness(
                    ImageCardDisplayHelper.ImageInfoLabelHorizontalPadding,
                    ImageCardDisplayHelper.ImageInfoLabelVerticalPadding,
                    ImageCardDisplayHelper.ImageInfoLabelHorizontalPadding,
                    ImageCardDisplayHelper.ImageInfoLabelVerticalPadding),
                CornerRadius = new CornerRadius(ImageCardDisplayHelper.ImageInfoLabelCornerRadius),
                Background = ThemeBrushHelper.BrushFromArgb(ImageCardDisplayHelper.ImageInfoLabelBackgroundArgb),
                Child = tb,
            };
        }

        static StackPanel CreateCenteredRow(double chipSpacing) =>
            new()
            {
                Orientation = Orientation.Horizontal,
                Spacing = chipSpacing,
                HorizontalAlignment = HorizontalAlignment.Center,
            };
    }

    /// <summary>
    /// 1:1 port of Kotlin <c>MultiFileIcon</c> stacked 3-layer geometry (<c>size = 96 epx</c>,
    /// <c>scaleStep = 0.07</c>, <c>offsetStep = 0.09</c>, <c>+2°</c> rotation per rear layer,
    /// center compensation) rendering native Windows Shell icons with Material icon fallback.
    /// </summary>
    public static Grid BuildStackedFileIconView(
        IReadOnlyList<WriteableBitmap?> icons,
        int fileCount,
        bool isDirectory,
        ThemePalette palette,
        double size = FileIconMassiveSize)
    {
        const int maxVisible = 3;
        const double scaleStep = 0.07;
        const double offsetStepPercent = 0.09;

        var total = Math.Max(icons.Count, Math.Max(fileCount, 1));
        var visibleCount = Math.Min(total, maxVisible);
        var totalOffset = size * offsetStepPercent * Math.Max(visibleCount - 1, 0);

        var stackGrid = new Grid
        {
            Width = size,
            Height = size,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            RenderTransform = new TranslateTransform
            {
                X = -(totalOffset / 2.0),
                Y = totalOffset / 2.0,
            },
        };

        for (var layerIndex = visibleCount - 1; layerIndex >= 0; layerIndex--)
        {
            var isTop = layerIndex == 0;
            var scale = 1.0 - layerIndex * scaleStep;
            var offsetX = size * offsetStepPercent * layerIndex;
            var offsetY = -(size * offsetStepPercent * layerIndex);
            var bitmap = layerIndex < icons.Count ? icons[layerIndex] : (icons.Count > 0 ? icons[0] : null);

            UIElement layerElement;
            if (bitmap is not null)
            {
                layerElement = new Image
                {
                    Source = bitmap,
                    Width = size,
                    Height = size,
                    Stretch = Stretch.Uniform,
                    Opacity = isTop ? 1.0 : 0.92,
                };
            }
            else
            {
                layerElement = new CrossPasteIconView
                {
                    Icon = isDirectory ? CrossPasteIcon.Folder : CrossPasteIcon.Docs,
                    IconSize = size * 0.68,
                    Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center,
                    Opacity = isTop ? 1.0 : 0.80,
                };
            }

            layerElement.RenderTransformOrigin = new Point(0.5, 0.5);
            layerElement.RenderTransform = new CompositeTransform
            {
                ScaleX = scale,
                ScaleY = scale,
                Rotation = isTop ? 0.0 : layerIndex * 2.0,
                TranslateX = offsetX,
                TranslateY = offsetY,
            };
            stackGrid.Children.Add(layerElement);
        }

        return stackGrid;
    }

    /// <summary>
    /// 1:1 port of Kotlin <c>VideoFilePreviewContent.kt</c> play badge: centered 60 epx
    /// <c>black @ 0.5</c> circle with a 48 epx white <c>Play_arrow</c> glyph.
    /// </summary>
    public static Border BuildVideoPlayOverlay() =>
        new()
        {
            Width = 60,
            Height = 60,
            CornerRadius = new CornerRadius(30),
            Background = ThemeBrushHelper.BrushFromArgb(0x8000_0000u),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            IsHitTestVisible = false,
            Child = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.PlayArrow,
                IconSize = 48,
                Foreground = new SolidColorBrush(Colors.White),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };

    /// <summary>
    /// Centered <c>Broken_image</c> fallback sized proportionally to the image card content height
    /// (matching Kotlin <c>ImageSidePreviewView.kt</c> &amp; macOS <c>BrokenImagePlaceholderView</c>).
    /// </summary>
    public static Grid BuildBrokenImageFallback(double contentHeight, ThemePalette palette) =>
        new()
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
            Children =
            {
                new CrossPasteIconView
                {
                    Icon = CrossPasteIcon.BrokenImage,
                    IconSize = Math.Clamp(contentHeight * 0.25, 32.0, 56.0),
                    Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant, 0.55),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center,
                },
            },
        };
}
