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
/// Thin C# adapter over <c>crosspaste_ui_core::search_navigation::resolve_search_window_key</c>.
/// </summary>
public static class SearchWindowKeyRouter
{
    public static SearchWindowKeyAction? Resolve(
        SearchKeyPhase phase,
        SearchKeyState state,
        SearchKeyStroke stroke)
    {
        var resolved = CrosspasteFfiMethods.ResolveSearchWindowKey(
            ToFfiPhase(phase),
            new UiSearchKeyState(
                Zone: ToFfiZone(state.Zone),
                IsSearchCaretAtEnd: state.IsSearchCaretAtEnd,
                IsSearchEmpty: state.IsSearchEmpty,
                IsTypeMenuOpen: state.IsTypeMenuOpen,
                IsRightToLeft: state.IsRightToLeft,
                IsComposing: state.IsComposing),
            new UiSearchKeyStroke(
                Key: ToFfiKey(stroke.Key),
                Ctrl: stroke.IsCtrlPressed,
                Shift: stroke.IsShiftPressed,
                Alt: stroke.IsAltPressed,
                Meta: stroke.IsMetaPressed));
        return resolved is UiSearchWindowKeyAction action ? FromFfiAction(action) : null;
    }

    private static UiSearchKeyPhase ToFfiPhase(SearchKeyPhase phase) => phase switch
    {
        SearchKeyPhase.Preview => UiSearchKeyPhase.Preview,
        SearchKeyPhase.Bubble => UiSearchKeyPhase.Bubble,
        _ => UiSearchKeyPhase.Preview,
    };

    private static UiSearchFocusZone ToFfiZone(SearchFocusZone zone) => zone switch
    {
        SearchFocusZone.SearchInput => UiSearchFocusZone.SearchInput,
        SearchFocusZone.TypeFilter => UiSearchFocusZone.TypeFilter,
        SearchFocusZone.TagBar => UiSearchFocusZone.TagBar,
        SearchFocusZone.Settings => UiSearchFocusZone.Settings,
        SearchFocusZone.PasteList => UiSearchFocusZone.PasteList,
        _ => UiSearchFocusZone.PasteList,
    };

    private static UiSearchKeyCode ToFfiKey(SearchKeyCode key) => key switch
    {
        SearchKeyCode.Tab => UiSearchKeyCode.Tab,
        SearchKeyCode.Enter => UiSearchKeyCode.Enter,
        SearchKeyCode.Space => UiSearchKeyCode.Space,
        SearchKeyCode.Left => UiSearchKeyCode.Left,
        SearchKeyCode.Right => UiSearchKeyCode.Right,
        SearchKeyCode.Up => UiSearchKeyCode.Up,
        SearchKeyCode.Down => UiSearchKeyCode.Down,
        SearchKeyCode.LetterN => UiSearchKeyCode.LetterN,
        SearchKeyCode.LetterP => UiSearchKeyCode.LetterP,
        SearchKeyCode.Escape => UiSearchKeyCode.Escape,
        _ => UiSearchKeyCode.Other,
    };

    private static SearchWindowKeyAction FromFfiAction(UiSearchWindowKeyAction action) => action switch
    {
        UiSearchWindowKeyAction.Paste => SearchWindowKeyAction.Paste,
        UiSearchWindowKeyAction.SelectPrev => SearchWindowKeyAction.SelectPrev,
        UiSearchWindowKeyAction.SelectNext => SearchWindowKeyAction.SelectNext,
        UiSearchWindowKeyAction.OpenTypeMenu => SearchWindowKeyAction.OpenTypeMenu,
        UiSearchWindowKeyAction.HighlightPrevType => SearchWindowKeyAction.HighlightPrevType,
        UiSearchWindowKeyAction.HighlightNextType => SearchWindowKeyAction.HighlightNextType,
        UiSearchWindowKeyAction.ConfirmType => SearchWindowKeyAction.ConfirmType,
        UiSearchWindowKeyAction.HighlightPrevTag => SearchWindowKeyAction.HighlightPrevTag,
        UiSearchWindowKeyAction.HighlightNextTag => SearchWindowKeyAction.HighlightNextTag,
        UiSearchWindowKeyAction.ActivateTag => SearchWindowKeyAction.ActivateTag,
        UiSearchWindowKeyAction.OpenSettings => SearchWindowKeyAction.OpenSettings,
        UiSearchWindowKeyAction.FocusSearchInput => SearchWindowKeyAction.FocusSearchInput,
        UiSearchWindowKeyAction.FocusTypeFilter => SearchWindowKeyAction.FocusTypeFilter,
        UiSearchWindowKeyAction.FocusTagBar => SearchWindowKeyAction.FocusTagBar,
        UiSearchWindowKeyAction.FocusTagBarEnd => SearchWindowKeyAction.FocusTagBarEnd,
        UiSearchWindowKeyAction.FocusSettings => SearchWindowKeyAction.FocusSettings,
        UiSearchWindowKeyAction.FocusPasteList => SearchWindowKeyAction.FocusPasteList,
        UiSearchWindowKeyAction.Consume => SearchWindowKeyAction.Consume,
        _ => SearchWindowKeyAction.Consume,
    };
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

        if (DraggingTagId is not long draggingId)
        {
            DragOffsetX += deltaX;
            return false;
        }

        var displayIds = new long[_displayList.Count];
        var slots = new List<UiTagDragSlot>(_displayList.Count);
        for (var i = 0; i < _displayList.Count; i++)
        {
            var id = _displayList[i].Id;
            displayIds[i] = id;
            if (framesById.TryGetValue(id, out var frame))
            {
                slots.Add(new UiTagDragSlot(TagId: id, MinX: frame.MinX, Width: frame.Width));
            }
        }

        var step = CrosspasteFfiMethods.ComputeTagDragMove(
            displayIds,
            draggingId,
            DragOffsetX,
            deltaX,
            slots.ToArray());
        DragOffsetX = step.NextOffsetX;

        if (!step.Swapped
            || step.FromIndex < 0
            || step.FromIndex >= _displayList.Count
            || step.ToIndex < 0
            || step.ToIndex >= _displayList.Count
            || step.FromIndex == step.ToIndex)
        {
            return false;
        }

        var moved = _displayList[step.FromIndex];
        _displayList.RemoveAt(step.FromIndex);
        _displayList.Insert(step.ToIndex, moved);

        fromIndex = step.FromIndex;
        toIndex = step.ToIndex;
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
