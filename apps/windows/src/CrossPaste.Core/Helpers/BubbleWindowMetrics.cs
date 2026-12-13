using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Computed physical-pixel screen placement and tail alignment fraction for the Bubble Editor
/// (<c>CrossPaste Editor</c>).
/// </summary>
public readonly record struct BubblePlacement(
    PixelRect WindowRect,
    double TailCenterFraction);

/// <summary>
/// Exact 1:1 geometry, placement, and timing constants ported from Kotlin <c>DesktopAppSize.kt</c>
/// and <c>BubbleWindow.kt</c> (<c>480 × 360</c> body, <c>12 epx</c> corner radius,
/// <c>24 × 12</c> bottom tail).
/// </summary>
public static class BubbleWindowMetrics
{
    public const string WindowTitle = "CrossPaste Editor";

    public const double BodyWidth = 480.0;
    public const double BodyHeight = 360.0;
    public const double CornerRadius = 12.0;
    public const double TailWidth = 24.0;
    public const double TailHeight = 12.0;
    public const double WindowWidth = BodyWidth;
    public const double WindowHeight = BodyHeight + TailHeight;

    /// <summary>Gap between the tip of the bubble tail and the top edge of the paste card strip (<c>4 dp</c>).</summary>
    public const double GapAboveCards = 4.0;

    /// <summary>Inner margin inside the bubble body (<c>8 dp</c> in <c>BubbleWindow.kt</c>).</summary>
    public const double BodyContentPadding = 8.0;

    /// <summary>Editor container horizontal and top margins (<c>small2X = 12 dp</c>).</summary>
    public const double EditorHorizontalPadding = 12.0;
    public const double EditorTopPadding = 12.0;

    /// <summary>Bottom clearance inside the editor for the floating toolbar (<c>85 dp</c> in Kotlin).</summary>
    public const double EditorBottomPadding = 85.0;

    /// <summary>Rounded corner radius of the editor container (<c>mediumRoundedCornerShape = 16 dp</c>).</summary>
    public const double EditorCornerRadius = 16.0;

    /// <summary>Duration of one attention flash half-cycle (<c>ATTENTION_FLASH_MS = 90</c> in <c>BubbleWindow.kt</c>).</summary>
    public const int AttentionFlashMs = 90;

    /// <summary>Number of attention flash pulse cycles.</summary>
    public const int AttentionFlashCycles = 2;

    /// <summary>Visible attention flash stroke width (<c>tiny4X = 2 dp</c>; drawn at 2× width under clip).</summary>
    public const double AttentionFlashStrokeWidth = 2.0;

    /// <summary>Startup focus-loss grace period in milliseconds so initial activation never self-dismisses.</summary>
    public const int FocusLossGracePeriodMs = 350;

    /// <summary>Rich-text typing debounce before pushing an undo snapshot (<c>300 ms</c> in Kotlin).</summary>
    public const int RichTextHistoryDebounceMs = 300;

    /// <summary>Minimum and maximum clamped horizontal fraction for the bottom tail tip.</summary>
    public const double MinTailFraction = 0.1;
    public const double MaxTailFraction = 0.9;

    /// <summary>
    /// Exact port of Kotlin <c>bubblePositionX</c> (<c>BubbleWindow.kt</c> &amp;
    /// <c>BubbleWindowPlacementTest.kt</c>).
    /// </summary>
    public static double BubblePositionX(
        double searchX,
        double searchWidth,
        double bubbleWidth = BodyWidth,
        double? itemCenterX = null) =>
        CrosspasteFfiMethods.BubblePositionX(searchX, searchWidth, bubbleWidth, itemCenterX);

    /// <summary>
    /// Computes horizontal fraction (<c>0.1..0.9</c>) of the tail tip within the bubble width so
    /// the tail stays pointed at the edited card even when the bubble clamps to a screen edge.
    /// </summary>
    public static double TailCenterFraction(
        double searchX,
        double bubbleX,
        double bubbleWidth = BodyWidth,
        double? itemCenterX = null) =>
        CrosspasteFfiMethods.BubbleTailCenterFraction(searchX, bubbleX, bubbleWidth, itemCenterX);

    /// <summary>
    /// Computes the horizontal center X of the triangular tail inside a bubble of <paramref name="width"/>,
    /// clamped away from the rounded corners (1:1 with Kotlin <c>BubbleShape.createOutline</c>).
    /// </summary>
    public static double ComputeTailCenterX(
        double width,
        double cornerRadius,
        double tailWidth,
        double tailCenterFraction) =>
        CrosspasteFfiMethods.BubbleTailClampedCenterX(width, cornerRadius, tailWidth, tailCenterFraction);

    /// <summary>
    /// Converts a horizontal coordinate from a container's logical coordinate space into a
    /// physical left-edge coordinate (<c>0</c> = left edge of the container). In RTL layouts,
    /// XAML logical X grows from right to left and must be mirrored before Win32 placement.
    /// </summary>
    public static double ToPhysicalLeftX(double logicalX, double containerWidth, bool isRightToLeft)
    {
        if (!isRightToLeft || containerWidth <= 0)
        {
            return logicalX;
        }

        return containerWidth - logicalX;
    }

    /// <summary>
    /// Computes the Win32 physical-pixel rectangle (top-left origin, Y pointing down) and tail
    /// alignment fraction for the Bubble Editor anchored above <paramref name="searchWindowPixelRect"/>.
    ///
    /// Matches Kotlin <c>BubbleWindow.kt</c>:
    /// <c>bubbleY = searchPos.y - windowSize.height - gap + sideSearchTopBarHeight</c>,
    /// placing the tail tip <c>4 epx</c> above the top edge of the paste card strip.
    /// </summary>
    public static BubblePlacement ComputePlacement(
        PixelRect searchWindowPixelRect,
        double dpiScale,
        double? itemCenterXDip,
        PixelRect? workAreaPixelRect = null)
    {
        var scale = dpiScale > 0 ? dpiScale : 1.0;
        var bubbleWidthPx = Math.Max(1, (int)Math.Round(WindowWidth * scale));
        var bubbleHeightPx = Math.Max(1, (int)Math.Round(WindowHeight * scale));
        var topBarHeightPx = (int)Math.Round(SearchWindowMetrics.TopBarHeight * scale);
        var gapPx = (int)Math.Round(GapAboveCards * scale);

        double? itemCenterXPx = itemCenterXDip is double centerDip ? centerDip * scale : null;
        UiLayoutRect? workAreaRect = workAreaPixelRect is PixelRect work
            ? new UiLayoutRect(work.X, work.Y, work.Width, work.Height)
            : null;
        var placed = CrosspasteFfiMethods.BubblePlacementYDown(
            new UiLayoutRect(
                searchWindowPixelRect.X,
                searchWindowPixelRect.Y,
                searchWindowPixelRect.Width,
                searchWindowPixelRect.Height),
            bubbleWidthPx,
            bubbleHeightPx,
            topBarHeightPx,
            gapPx,
            itemCenterXPx,
            workAreaRect);

        var x = (int)Math.Round(placed.Rect.X);
        var y = (int)Math.Round(placed.Rect.Y);
        return new BubblePlacement(
            WindowRect: new PixelRect(x, y, bubbleWidthPx, bubbleHeightPx),
            TailCenterFraction: placed.TailCenterFraction);
    }
}

/// <summary>
/// Bounded undo/redo history ported 1:1 from Kotlin <c>TextEditHistory.kt</c>, with an optional
/// total memory-weight budget so large pastes (e.g. multi-megabyte logs) cannot retain hundreds
/// of megabytes of duplicate full snapshots.
/// </summary>
public sealed class EditHistoryStack<T>
{
    public const int DefaultMaxSize = 50;

    /// <summary>Default total snapshot byte budget (<c>32 MiB</c>) across retained undo entries.</summary>
    public const long DefaultMaxMemoryBytes = 32L * 1024 * 1024;

    private readonly List<T> _entries;
    private readonly List<long> _weights;
    private readonly IEqualityComparer<T> _comparer;
    private readonly Func<T, long>? _weightSelector;
    private readonly long? _maxTotalWeight;
    private long _totalWeight;
    private int _index;

    public EditHistoryStack(
        T initial,
        int maxSize = DefaultMaxSize,
        IEqualityComparer<T>? comparer = null,
        long? maxTotalWeight = null,
        Func<T, long>? weightSelector = null)
    {
        MaxSize = Math.Max(1, maxSize);
        _comparer = comparer ?? EqualityComparer<T>.Default;
        _maxTotalWeight = maxTotalWeight is long limit && limit > 0 ? limit : null;
        _weightSelector = _maxTotalWeight.HasValue ? weightSelector : null;

        var initialWeight = MeasureWeight(initial);
        _entries = new List<T> { initial };
        _weights = new List<long> { initialWeight };
        _totalWeight = initialWeight;
        _index = 0;
    }

    public int MaxSize { get; }
    public T Current => _entries[_index];
    public bool CanUndo => _index > 0;
    public bool CanRedo => _index < _entries.Count - 1;
    public int Count => _entries.Count;
    public long TotalWeight => _totalWeight;

    public bool Push(T next)
    {
        if (_comparer.Equals(next, Current))
        {
            return false;
        }

        if (_index < _entries.Count - 1)
        {
            for (var i = _index + 1; i < _weights.Count; i++)
            {
                _totalWeight -= _weights[i];
            }
            var removeCount = _entries.Count - (_index + 1);
            _entries.RemoveRange(_index + 1, removeCount);
            _weights.RemoveRange(_index + 1, removeCount);
        }

        var nextWeight = MeasureWeight(next);
        _entries.Add(next);
        _weights.Add(nextWeight);
        _totalWeight += nextWeight;

        if (_entries.Count > MaxSize)
        {
            var overflow = _entries.Count - MaxSize;
            for (var i = 0; i < overflow; i++)
            {
                _totalWeight -= _weights[i];
            }
            _entries.RemoveRange(0, overflow);
            _weights.RemoveRange(0, overflow);
        }

        if (_maxTotalWeight is long budget)
        {
            // Evict oldest entries until total retained bytes fit within budget (always keeping
            // the current snapshot so the stack is never empty).
            var evictCount = 0;
            while (_entries.Count - evictCount > 1 && _totalWeight > budget)
            {
                _totalWeight -= _weights[evictCount];
                evictCount++;
            }

            if (evictCount > 0)
            {
                _entries.RemoveRange(0, evictCount);
                _weights.RemoveRange(0, evictCount);
            }
        }

        _index = _entries.Count - 1;
        return true;
    }

    public bool TryUndo(out T previous)
    {
        if (!CanUndo)
        {
            previous = Current;
            return false;
        }

        _index--;
        previous = Current;
        return true;
    }

    public bool TryRedo(out T next)
    {
        if (!CanRedo)
        {
            next = Current;
            return false;
        }

        _index++;
        next = Current;
        return true;
    }

    public void ClearRedo()
    {
        if (_index < _entries.Count - 1)
        {
            for (var i = _index + 1; i < _weights.Count; i++)
            {
                _totalWeight -= _weights[i];
            }
            var removeCount = _entries.Count - (_index + 1);
            _entries.RemoveRange(_index + 1, removeCount);
            _weights.RemoveRange(_index + 1, removeCount);
        }
    }

    public void Reset(T state)
    {
        var weight = MeasureWeight(state);
        _entries.Clear();
        _weights.Clear();
        _entries.Add(state);
        _weights.Add(weight);
        _totalWeight = weight;
        _index = 0;
    }

    private long MeasureWeight(T value) =>
        _weightSelector is not null ? Math.Max(0L, _weightSelector(value)) : 0L;
}

/// <summary>
/// Bounded undo/redo history for plain-text editing backed by compact single-edit string deltas
/// (<c>Position</c>, <c>Removed</c>, <c>Inserted</c>).
///
/// Stores only a single copy of the current text plus up to 50 edit deltas capped by a total
/// delta byte budget, so editing even multi-megabyte logs preserves full undo/redo steps using
/// kilobytes instead of hundreds of megabytes of duplicate full-string snapshots.
/// </summary>
public sealed class TextDeltaHistory
{
    public const int DefaultMaxSteps = EditHistoryStack<string>.DefaultMaxSize;
    public const long DefaultMaxDeltaBytes = EditHistoryStack<string>.DefaultMaxMemoryBytes;

    private readonly record struct Delta(int Position, string Removed, string Inserted, long WeightBytes);

    private readonly List<Delta> _deltas = new();
    private readonly long _maxDeltaBytes;
    private long _totalDeltaBytes;
    private int _appliedCount;

    public TextDeltaHistory(
        string initialText,
        int maxSteps = DefaultMaxSteps,
        long maxDeltaBytes = DefaultMaxDeltaBytes)
    {
        Current = initialText ?? string.Empty;
        MaxSteps = Math.Max(1, maxSteps);
        _maxDeltaBytes = Math.Max(1L, maxDeltaBytes);
    }

    public int MaxSteps { get; }
    public string Current { get; private set; }
    public bool CanUndo => _appliedCount > 0;
    public bool CanRedo => _appliedCount < _deltas.Count;
    public int StepCount => _deltas.Count;
    public long TotalDeltaBytes => _totalDeltaBytes;

    public bool Push(string nextText)
    {
        nextText ??= string.Empty;
        if (string.Equals(nextText, Current, StringComparison.Ordinal))
        {
            return false;
        }

        // Discard any redo branch above the current cursor.
        if (_appliedCount < _deltas.Count)
        {
            for (var i = _appliedCount; i < _deltas.Count; i++)
            {
                _totalDeltaBytes -= _deltas[i].WeightBytes;
            }
            _deltas.RemoveRange(_appliedCount, _deltas.Count - _appliedCount);
        }

        var delta = ComputeDelta(Current, nextText);
        Current = nextText;

        _deltas.Add(delta);
        _totalDeltaBytes += delta.WeightBytes;

        if (_deltas.Count > MaxSteps)
        {
            var overflow = _deltas.Count - MaxSteps;
            for (var i = 0; i < overflow; i++)
            {
                _totalDeltaBytes -= _deltas[i].WeightBytes;
            }
            _deltas.RemoveRange(0, overflow);
        }

        // Evict oldest deltas while over budget, always keeping at least the most recent edit
        // when it fits within budget so single-character edits on large texts stay undoable.
        var evictCount = 0;
        while (_deltas.Count - evictCount > 1 && _totalDeltaBytes > _maxDeltaBytes)
        {
            _totalDeltaBytes -= _deltas[evictCount].WeightBytes;
            evictCount++;
        }
        if (evictCount > 0)
        {
            _deltas.RemoveRange(0, evictCount);
        }

        // If a single massive replacement delta alone exceeds the budget, cap it rather than
        // retaining unbounded memory.
        if (_deltas.Count == 1 && _totalDeltaBytes > _maxDeltaBytes)
        {
            _deltas.Clear();
            _totalDeltaBytes = 0;
        }

        _appliedCount = _deltas.Count;
        return true;
    }

    public bool TryUndo(out string previous)
    {
        if (!CanUndo)
        {
            previous = Current;
            return false;
        }

        var delta = _deltas[_appliedCount - 1];
        _appliedCount--;
        Current = ApplyInverse(Current, delta);
        previous = Current;
        return true;
    }

    public bool TryRedo(out string next)
    {
        if (!CanRedo)
        {
            next = Current;
            return false;
        }

        var delta = _deltas[_appliedCount];
        _appliedCount++;
        Current = ApplyForward(Current, delta);
        next = Current;
        return true;
    }

    public void Reset(string text)
    {
        Current = text ?? string.Empty;
        _deltas.Clear();
        _totalDeltaBytes = 0;
        _appliedCount = 0;
    }

    private static Delta ComputeDelta(string oldText, string newText)
    {
        var oldLen = oldText.Length;
        var newLen = newText.Length;
        var minLen = Math.Min(oldLen, newLen);

        var prefix = 0;
        while (prefix < minLen && oldText[prefix] == newText[prefix])
        {
            prefix++;
        }

        var suffix = 0;
        var maxSuffix = minLen - prefix;
        while (suffix < maxSuffix && oldText[oldLen - 1 - suffix] == newText[newLen - 1 - suffix])
        {
            suffix++;
        }

        var removedLen = oldLen - prefix - suffix;
        var insertedLen = newLen - prefix - suffix;
        var removed = removedLen > 0 ? oldText.Substring(prefix, removedLen) : string.Empty;
        var inserted = insertedLen > 0 ? newText.Substring(prefix, insertedLen) : string.Empty;
        var weight = 64L + ((long)removedLen + insertedLen) * 2L;
        return new Delta(prefix, removed, inserted, weight);
    }

    private static string ApplyForward(string text, Delta delta) =>
        string.Concat(
            text.AsSpan(0, delta.Position),
            delta.Inserted,
            text.AsSpan(delta.Position + delta.Removed.Length));

    private static string ApplyInverse(string text, Delta delta) =>
        string.Concat(
            text.AsSpan(0, delta.Position),
            delta.Removed,
            text.AsSpan(delta.Position + delta.Inserted.Length));
}

/// <summary>
/// Contrast helper matching Kotlin <c>PasteHtmlEditContentView.kt</c>
/// (<c>ColorAccessibility.isDarkColor</c>).
/// </summary>
public static class BubbleColorAccessibility
{
    public static bool IsDarkColor(uint argb) =>
        CrosspasteFfiMethods.IsDarkSrgbLuma(argb);

    /// <summary>
    /// Resolves the HTML editor's effective background and default ink color.
    /// When the paste has no explicit opaque HTML background, falls back to
    /// <see cref="UiPalette.SectionCardBackground"/> so the editor container contrasts cleanly
    /// with the bubble window shell (<see cref="UiPalette.ContentBackground"/>).
    /// </summary>
    public static (uint BackgroundArgb, uint DefaultTextArgb) ResolveHtmlEditorColors(
        int? htmlBackgroundArgb,
        ThemePalette palette)
    {
        var resolved = CrosspasteFfiMethods.ResolveHtmlEditorColors(
            htmlBackgroundArgb,
            palette.Ui.SectionCardBackground,
            palette.Scheme.Background,
            palette.Scheme.OnBackground,
            palette.IsDark,
            compositeTranslucent: false,
            useWcagLuminance: false);
        return (resolved.BackgroundArgb, resolved.DefaultTextArgb);
    }

    /// <summary>
    /// Normalizes Windows CR/CRLF line endings produced by WinUI <c>TextBox</c> into canonical LF
    /// so plain-text change detection and saved clipboard content stay consistent across platforms.
    /// </summary>
    public static string NormalizeLineEndingsToLf(string? text)
    {
        if (string.IsNullOrEmpty(text))
        {
            return string.Empty;
        }

        return text.Replace("\r\n", "\n", StringComparison.Ordinal).Replace('\r', '\n');
    }
}
