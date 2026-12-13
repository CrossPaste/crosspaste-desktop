using CrossPaste.FFI;

namespace CrossPaste.Core;

public enum SearchFocusZone
{
    SearchInput,
    TypeFilter,
    TagBar,
    Settings,
    PasteList,
}

public enum SearchKeyPhase
{
    Preview,
    Bubble,
}

public enum SearchKeyCode
{
    Tab,
    Enter,
    Space,
    Left,
    Right,
    Up,
    Down,
    LetterN,
    LetterP,
    Escape,
    Other,
}

public readonly record struct SearchKeyStroke(
    SearchKeyCode Key,
    bool IsCtrlPressed = false,
    bool IsShiftPressed = false,
    bool IsAltPressed = false,
    bool IsMetaPressed = false)
{
    public bool HasNoModifier =>
        !IsCtrlPressed && !IsShiftPressed && !IsAltPressed && !IsMetaPressed;
}

public readonly record struct SearchKeyState(
    SearchFocusZone Zone,
    bool IsSearchCaretAtEnd = true,
    bool IsSearchEmpty = true,
    bool IsTypeMenuOpen = false,
    bool IsRightToLeft = false,
    bool IsComposing = false);

public enum SearchWindowKeyAction
{
    Paste,
    SelectPrev,
    SelectNext,
    OpenTypeMenu,
    HighlightPrevType,
    HighlightNextType,
    ConfirmType,
    HighlightPrevTag,
    HighlightNextTag,
    ActivateTag,
    OpenSettings,
    FocusSearchInput,
    FocusTypeFilter,
    FocusTagBar,
    FocusTagBarEnd,
    FocusSettings,
    FocusPasteList,
    Consume,
}

/// <summary>
/// 1:1 port of Kotlin <c>resolveSearchWindowKey</c> (<c>SearchWindowKeys.kt</c>).
/// </summary>
public static class SearchWindowKeyRouter
{
    private static readonly (SearchFocusZone Zone, SearchWindowKeyAction Action)[] TabOrder =
    [
        (SearchFocusZone.SearchInput, SearchWindowKeyAction.FocusSearchInput),
        (SearchFocusZone.TypeFilter, SearchWindowKeyAction.FocusTypeFilter),
        (SearchFocusZone.TagBar, SearchWindowKeyAction.FocusTagBar),
        (SearchFocusZone.Settings, SearchWindowKeyAction.FocusSettings),
        (SearchFocusZone.PasteList, SearchWindowKeyAction.FocusPasteList),
    ];

    public static SearchWindowKeyAction? Resolve(
        SearchKeyPhase phase,
        SearchKeyState state,
        SearchKeyStroke stroke)
    {
        if (state.IsComposing)
        {
            return null;
        }

        return phase switch
        {
            SearchKeyPhase.Preview => ResolveTabKey(state.Zone, stroke) ?? ResolvePreviewKey(state, stroke),
            SearchKeyPhase.Bubble => ResolveBubbleKey(state, stroke),
            _ => null,
        };
    }

    private static SearchKeyCode LogicalKey(SearchKeyCode key, bool isRightToLeft)
    {
        if (!isRightToLeft)
        {
            return key;
        }
        return key switch
        {
            SearchKeyCode.Left => SearchKeyCode.Right,
            SearchKeyCode.Right => SearchKeyCode.Left,
            _ => key,
        };
    }

    private static SearchWindowKeyAction? ResolveTabKey(SearchFocusZone zone, SearchKeyStroke stroke)
    {
        if (stroke.Key != SearchKeyCode.Tab || stroke.IsCtrlPressed || stroke.IsAltPressed || stroke.IsMetaPressed)
        {
            return null;
        }

        var index = Array.FindIndex(TabOrder, entry => entry.Zone == zone);
        if (index < 0)
        {
            return null;
        }

        var step = stroke.IsShiftPressed ? TabOrder.Length - 1 : 1;
        var target = TabOrder[(index + step) % TabOrder.Length].Action;
        if (stroke.IsShiftPressed && target == SearchWindowKeyAction.FocusTagBar)
        {
            return SearchWindowKeyAction.FocusTagBarEnd;
        }

        return target;
    }

    private static SearchWindowKeyAction? ResolvePreviewKey(SearchKeyState state, SearchKeyStroke stroke)
    {
        var key = LogicalKey(stroke.Key, state.IsRightToLeft);
        switch (state.Zone)
        {
            case SearchFocusZone.SearchInput:
                if (key == SearchKeyCode.Down)
                {
                    return SearchWindowKeyAction.FocusPasteList;
                }
                var canLeaveSearchInput = state.IsRightToLeft ? state.IsSearchEmpty : state.IsSearchCaretAtEnd;
                if (key == SearchKeyCode.Right && stroke.HasNoModifier && canLeaveSearchInput)
                {
                    return SearchWindowKeyAction.FocusTypeFilter;
                }
                return null;

            case SearchFocusZone.TypeFilter:
                return state.IsTypeMenuOpen
                    ? ResolveTypeMenuKey(stroke)
                    : ResolveTypeFilterKey(key);

            case SearchFocusZone.TagBar:
                return key switch
                {
                    SearchKeyCode.Left => SearchWindowKeyAction.HighlightPrevTag,
                    SearchKeyCode.Right => SearchWindowKeyAction.HighlightNextTag,
                    SearchKeyCode.Enter or SearchKeyCode.Space => SearchWindowKeyAction.ActivateTag,
                    SearchKeyCode.Down => SearchWindowKeyAction.FocusPasteList,
                    _ => null,
                };

            case SearchFocusZone.Settings:
                return key switch
                {
                    SearchKeyCode.Left => SearchWindowKeyAction.FocusTagBarEnd,
                    SearchKeyCode.Enter or SearchKeyCode.Space => SearchWindowKeyAction.OpenSettings,
                    SearchKeyCode.Down => SearchWindowKeyAction.FocusPasteList,
                    _ => null,
                };

            case SearchFocusZone.PasteList:
            default:
                return null;
        }
    }

    private static SearchWindowKeyAction ResolveTypeFilterKey(SearchKeyCode key) => key switch
    {
        SearchKeyCode.Enter or SearchKeyCode.Space => SearchWindowKeyAction.OpenTypeMenu,
        SearchKeyCode.Left or SearchKeyCode.Up => SearchWindowKeyAction.FocusSearchInput,
        SearchKeyCode.Right => SearchWindowKeyAction.FocusTagBar,
        SearchKeyCode.Down => SearchWindowKeyAction.FocusPasteList,
        _ => SearchWindowKeyAction.Consume,
    };

    private static SearchWindowKeyAction ResolveTypeMenuKey(SearchKeyStroke stroke) => stroke.Key switch
    {
        SearchKeyCode.Up => SearchWindowKeyAction.HighlightPrevType,
        SearchKeyCode.Down => SearchWindowKeyAction.HighlightNextType,
        SearchKeyCode.Enter or SearchKeyCode.Space => SearchWindowKeyAction.ConfirmType,
        _ => SearchWindowKeyAction.Consume,
    };

    private static SearchWindowKeyAction? ResolveBubbleKey(SearchKeyState state, SearchKeyStroke stroke)
    {
        if (state.Zone is SearchFocusZone.TypeFilter or SearchFocusZone.TagBar or SearchFocusZone.Settings)
        {
            return null;
        }

        var key = LogicalKey(stroke.Key, state.IsRightToLeft);
        return key switch
        {
            SearchKeyCode.Enter => !stroke.IsCtrlPressed && !stroke.IsAltPressed && !stroke.IsMetaPressed
                ? SearchWindowKeyAction.Paste
                : null,
            SearchKeyCode.Up => stroke.HasNoModifier ? SearchWindowKeyAction.FocusSearchInput : null,
            SearchKeyCode.Left => stroke.HasNoModifier ? SearchWindowKeyAction.SelectPrev : null,
            SearchKeyCode.Right => stroke.HasNoModifier ? SearchWindowKeyAction.SelectNext : null,
            SearchKeyCode.LetterN => stroke.IsCtrlPressed && !stroke.IsShiftPressed && !stroke.IsAltPressed && !stroke.IsMetaPressed
                ? SearchWindowKeyAction.SelectNext
                : null,
            SearchKeyCode.LetterP => stroke.IsCtrlPressed && !stroke.IsShiftPressed && !stroke.IsAltPressed && !stroke.IsMetaPressed
                ? SearchWindowKeyAction.SelectPrev
                : null,
            _ => null,
        };
    }
}

/// <summary>
/// Tracks active IME composition inside the Search Window input so shortcut/navigation key
/// handlers never intercept Escape, Tab, arrows, Enter, or HideWindow while composing, and
/// live search query submission waits until composition commits.
/// </summary>
public sealed class SearchImeCompositionGuard
{
    /// <summary>Win32 <c>VK_PROCESSKEY</c> (0xE5), sent when the IME consumes a keystroke.</summary>
    public const int VkProcessKey = 0xE5;

    private bool _isComposing;
    private bool _hasDeferredQuery;
    private bool _suppressCurrentBubbleKey;

    public bool IsComposing => _isComposing;
    public bool HasDeferredQuery => _hasDeferredQuery;

    public void OnCompositionStarted()
    {
        _isComposing = true;
        _hasDeferredQuery = false;
    }

    /// <summary>
    /// Returns <c>true</c> when a live search query should be submitted immediately, or
    /// <c>false</c> while IME composition is active (deferring submission until commit).
    /// </summary>
    public bool ShouldSubmitOnTextChanged()
    {
        if (_isComposing)
        {
            _hasDeferredQuery = true;
            return false;
        }

        return true;
    }

    /// <summary>
    /// Ends IME composition and returns <c>true</c> if text changed during composition and a
    /// deferred search query should now be submitted.
    /// </summary>
    public bool OnCompositionEnded()
    {
        _isComposing = false;
        var shouldSubmit = _hasDeferredQuery;
        _hasDeferredQuery = false;
        return shouldSubmit;
    }

    /// <summary>
    /// Evaluates a preview key-down event in the Search Window. Returns <c>true</c> when the key
    /// belongs to active IME composition and must bypass Search Window shortcuts/navigation.
    /// Records the result so if the same keystroke commits composition and bubbles to KeyDown,
    /// the bubble phase also skips shortcut handling.
    /// </summary>
    public bool OnPreviewKeyDown(bool isSearchBoxFocused, int virtualKey, int originalVirtualKey)
    {
        var isProcessKey = virtualKey == VkProcessKey || originalVirtualKey == VkProcessKey;
        var shouldGuard = _isComposing || (isSearchBoxFocused && isProcessKey);
        _suppressCurrentBubbleKey = shouldGuard;
        return shouldGuard;
    }

    /// <summary>
    /// Evaluates the matching bubble KeyDown phase and returns <c>true</c> when shortcut routing
    /// must be skipped because IME composition is active or the preview phase belonged to IME.
    /// </summary>
    public bool ShouldSuppressBubbleKeyDown()
    {
        var suppressed = _suppressCurrentBubbleKey;
        _suppressCurrentBubbleKey = false;
        return suppressed || _isComposing;
    }

    public void Reset()
    {
        _isComposing = false;
        _hasDeferredQuery = false;
        _suppressCurrentBubbleKey = false;
    }
}

/// <summary>
/// Serializes commits of a single inline card title edit session so Enter and LostFocus cannot
/// double-commit; blank text reverts immediately, and save failures unlock for retry.
/// Matches Kotlin <c>TitleEditCommitter.kt</c>.
/// </summary>
public sealed class TitleEditCommitter
{
    private bool _committing;

    public void Reset() => _committing = false;

    public async Task CommitAsync(
        string text,
        string originalTitle,
        Func<string, Task<bool>> updateNameAsync,
        Action onRevert,
        Action<string> onSaved,
        Action onFailure)
    {
        if (_committing)
        {
            return;
        }
        _committing = true;

        string trimmed;
        switch (CrosspasteFfiMethods.DecideTitleEdit(originalTitle ?? string.Empty, text ?? string.Empty))
        {
            case UiTitleEditDecision.Revert:
                _committing = false;
                onRevert();
                return;
            case UiTitleEditDecision.Unchanged unchanged:
                _committing = false;
                onSaved(unchanged.Title);
                return;
            case UiTitleEditDecision.Commit commit:
                trimmed = commit.Title;
                break;
            default:
                _committing = false;
                onRevert();
                return;
        }

        bool succeeded;
        try
        {
            succeeded = await updateNameAsync(trimmed);
        }
        catch
        {
            succeeded = false;
        }

        _committing = false;
        if (succeeded)
        {
            onSaved(trimmed);
        }
        else
        {
            onFailure();
        }
    }
}

public readonly record struct TagChipFrame(double MinX, double Width)
{
    public double MidX => MinX + Width / 2.0;
    public double MaxX => MinX + Width;
}

/// <summary>
/// Pure horizontal center-crossed-center drag reorder state for tag chips, matching Kotlin
/// <c>SearchTagsView.kt</c> (<c>TagDragState</c>) and macOS <c>TagDragReorderState</c>.
/// </summary>
public sealed class TagDragReorderState
{
    public const int LongPressTimeoutMs = 200;
    public const double DragLiftScale = 1.05;

    private List<PasteTagViewModel> _displayList;

    public TagDragReorderState(IEnumerable<PasteTagViewModel>? initial = null)
    {
        _displayList = initial is null ? new List<PasteTagViewModel>() : new List<PasteTagViewModel>(initial);
    }

    public IReadOnlyList<PasteTagViewModel> DisplayList => _displayList;
    public long? DraggingTagId { get; private set; }
    public double DragOffsetX { get; private set; }

    public bool IsDragging(long tagId) => DraggingTagId == tagId;

    public void SyncFromSource(IReadOnlyList<PasteTagViewModel> source)
    {
        if (DraggingTagId is null)
        {
            _displayList = new List<PasteTagViewModel>(source);
        }
    }

    public void StartDrag(long tagId, double initialDriftX = 0.0)
    {
        DraggingTagId = tagId;
        DragOffsetX = initialDriftX;
    }

    /// <summary>
    /// Updates horizontal drag offset and swaps once the dragged chip's center crosses a
    /// neighbor's center. Returns <c>true</c> if a swap occurred (along with <paramref name="fromIndex"/>
    /// and <paramref name="toIndex"/> so the UI can move the chip in-place without breaking pointer capture).
    /// </summary>
    public bool HandleDragMove(
        double deltaX,
        IReadOnlyDictionary<long, TagChipFrame> framesById,
        out int fromIndex,
        out int toIndex)
    {
        fromIndex = -1;
        toIndex = -1;
        DragOffsetX += deltaX;

        if (DraggingTagId is not long draggingId
            || !framesById.TryGetValue(draggingId, out var draggedFrame))
        {
            return false;
        }

        var draggedCenter = draggedFrame.MidX + DragOffsetX;

        long? targetId = null;
        TagChipFrame targetFrame = default;
        foreach (var (otherId, otherFrame) in framesById)
        {
            if (otherId == draggingId)
            {
                continue;
            }
            var otherCenter = otherFrame.MidX;
            var crossed = otherFrame.MinX > draggedFrame.MinX
                ? draggedCenter > otherCenter
                : otherFrame.MinX < draggedFrame.MinX && draggedCenter < otherCenter;
            if (crossed)
            {
                targetId = otherId;
                targetFrame = otherFrame;
                break;
            }
        }

        if (targetId is not long swapTargetId)
        {
            return false;
        }

        var from = _displayList.FindIndex(t => t.Id == draggingId);
        var to = _displayList.FindIndex(t => t.Id == swapTargetId);
        if (from < 0 || to < 0 || from == to)
        {
            return false;
        }

        // Compensate using the dragged chip's post-swap layout origin (accounting for unequal widths):
        // - Moving right: dragged chip lands at `target.MaxX - draggedFrame.Width`.
        // - Moving left: dragged chip lands at `target.MinX`.
        var newDraggedMinX = targetFrame.MinX > draggedFrame.MinX
            ? targetFrame.MaxX - draggedFrame.Width
            : targetFrame.MinX;
        DragOffsetX += draggedFrame.MinX - newDraggedMinX;

        var moved = _displayList[from];
        _displayList.RemoveAt(from);
        _displayList.Insert(to, moved);

        fromIndex = from;
        toIndex = to;
        return true;
    }

    /// <summary>
    /// Clears drag state and returns the new ordered IDs if changed relative to <paramref name="persisted"/>,
    /// else <c>null</c>.
    /// </summary>
    public long[]? FinalizeDrag(IReadOnlyList<PasteTagViewModel> persisted)
    {
        var finalIds = _displayList.Select(t => t.Id).ToArray();
        DraggingTagId = null;
        DragOffsetX = 0.0;

        if (finalIds.Length == persisted.Count)
        {
            var same = true;
            for (var i = 0; i < finalIds.Length; i++)
            {
                if (finalIds[i] != persisted[i].Id)
                {
                    same = false;
                    break;
                }
            }
            if (same)
            {
                return null;
            }
        }

        return finalIds;
    }

    public void CancelDrag(IReadOnlyList<PasteTagViewModel> persisted)
    {
        _displayList = new List<PasteTagViewModel>(persisted);
        DraggingTagId = null;
        DragOffsetX = 0.0;
    }
}
