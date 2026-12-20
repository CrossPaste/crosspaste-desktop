using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Input;
using Microsoft.UI.Text;
using Microsoft.UI.Windowing;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.ApplicationModel.DataTransfer;
using Windows.Foundation;
using Windows.System;
using Windows.UI.Core;
using WinRT.Interop;
using XamlPath = Microsoft.UI.Xaml.Shapes.Path;

namespace CrossPaste.Windows;

internal sealed partial class BubbleEditorWindow
{
    // =========================================================================
    // HTML Rich-Text Editor (`PasteHtmlEditContentView.kt`)
    // =========================================================================

    private void MountHtmlRichTextEditor(PasteEditSession session)
    {
        var initialDoc = RichTextDocumentHelpers.Normalize(session.RichDocument);

        var (bgArgb, textArgb) = BubbleColorAccessibility.ResolveHtmlEditorColors(
            session.HtmlBackgroundArgb,
            _palette);

        _richSavedDocument = initialDoc;
        _richCurrentDocument = initialDoc;
        _richInitialDocumentLoaded = false;
        _richHasSessionBaseline = false;
        _richHasPendingReadback = false;
        _richProgrammaticBaselinePlainText = null;
        _richAutoForegroundRgb = null;
        _richPendingCaretPosition = 0;
        _richHistory = new EditHistoryStack<RichTextDocument>(
            initialDoc,
            maxSize: EditHistoryStack<RichTextDocument>.DefaultMaxSize,
            comparer: RichTextDocumentComparer.Instance,
            maxTotalWeight: EditHistoryStack<RichTextDocument>.DefaultMaxMemoryBytes,
            weightSelector: RichTextDocumentHelpers.EstimateRichTextBytes);

        var editorContainer = new Border
        {
            Margin = new Thickness(
                BubbleWindowMetrics.EditorHorizontalPadding,
                BubbleWindowMetrics.EditorTopPadding,
                BubbleWindowMetrics.EditorHorizontalPadding,
                BubbleWindowMetrics.EditorBottomPadding),
            CornerRadius = new CornerRadius(BubbleWindowMetrics.EditorCornerRadius),
            BorderThickness = new Thickness(1),
            Background = ThemeBrushHelper.BrushFromArgb(bgArgb),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBorder),
        };
        _richEditorContainer = editorContainer;

        MountRichEditControl(
            editorContainer,
            initialDoc,
            textArgb,
            resetSessionBaseline: true,
            restoreCaretPosition: 0);

        var container = new Grid
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };
        container.Children.Add(editorContainer);
        container.Children.Add(BuildFloatingToolbar(isRichText: true));

        _bodyHost.Children.Add(container);
        ApplySavingLock(_store.IsSaving);
        UpdateToolbarButtonStates();
    }

    /// <summary>
    /// Creates and attaches a fresh <see cref="RichEditBox"/> styled for the active theme/font and
    /// loads <paramref name="docToLoad"/> once <c>Loaded</c> fires. Using a single mount path for
    /// both initial open and live theme/font switches avoids WinUI baking stale theme Foreground
    /// colors into uncolored (<c>\cf0</c>) runs while keeping the control read-only until loaded.
    /// </summary>
    private void MountRichEditControl(
        Border editorContainer,
        RichTextDocument docToLoad,
        uint textArgb,
        bool resetSessionBaseline,
        int restoreCaretPosition)
    {
        DetachRichEditBox();

        var defaultTextColor = ThemeBrushHelper.ColorFromArgb(textArgb);
        var richEdit = new RichEditBox
        {
            AcceptsReturn = true,
            TextWrapping = TextWrapping.Wrap,
            FontSize = 15,
            Padding = new Thickness(10, 8, 10, 8),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            Foreground = new SolidColorBrush(defaultTextColor),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
            IsReadOnly = true,
        };
        ScrollViewer.SetVerticalScrollBarVisibility(richEdit, ScrollBarVisibility.Auto);
        ScrollViewer.SetHorizontalScrollBarVisibility(richEdit, ScrollBarVisibility.Disabled);
        ThemeBrushHelper.ApplyFontFamily(richEdit, _fontUri);
        ApplyBorderlessTextInputResources(richEdit, textArgb);

        // Disable TOM's built-in undo stack so our bounded EditHistoryStack is the sole source of
        // truth across both typing and formatting toggles (matching macOS allowsUndo=false).
        richEdit.Document.UndoLimit = 0;

        _richEditBox = richEdit;
        _richInitialDocumentLoaded = false;
        _richHasPendingReadback = false;
        _richAppliedThemeIsDark = _palette.IsDark;
        _richAppliedTextArgb = textArgb;
        _richAppliedFontUri = _fontUri;

        richEdit.PreviewKeyDown += RichEditBox_PreviewKeyDown;
        richEdit.CopyingToClipboard += RichEditBox_CopyingToClipboard;
        richEdit.CuttingToClipboard += RichEditBox_CuttingToClipboard;
        richEdit.Loaded += (_, _) =>
        {
            if (_richEditBox != richEdit || _store.Session is null)
            {
                return;
            }

            var caretPos = 0;
            if (!_richInitialDocumentLoaded)
            {
                // Load RTF only after RichEditBox enters the visual tree and applies its template
                // and theme Foreground so uncolored (\cf0) runs remain uncolored in storage.
                _suppressRichTextChanged = true;
                richEdit.IsReadOnly = false;
                try
                {
                    _richAutoForegroundRgb = RichEditDocumentAdapter.LoadDocument(
                        richEdit,
                        docToLoad,
                        FontUriHelper.FamilyNameFromUri(_fontUri),
                        textArgb);
                    var loadedDoc = RichEditDocumentAdapter.ReadDocument(richEdit, _richAutoForegroundRgb);
                    richEdit.Document.GetText(TextGetOptions.None, out var baselinePlain);

                    if (resetSessionBaseline)
                    {
                        _richSavedDocument = loadedDoc;
                        _richCurrentDocument = loadedDoc;
                        _richHistory = new EditHistoryStack<RichTextDocument>(
                            loadedDoc,
                            maxSize: EditHistoryStack<RichTextDocument>.DefaultMaxSize,
                            comparer: RichTextDocumentComparer.Instance,
                            maxTotalWeight: EditHistoryStack<RichTextDocument>.DefaultMaxMemoryBytes,
                            weightSelector: RichTextDocumentHelpers.EstimateRichTextBytes);
                        _richHasSessionBaseline = true;
                    }
                    else
                    {
                        _richCurrentDocument = loadedDoc;
                    }

                    _richHasPendingReadback = false;
                    _richProgrammaticBaselinePlainText = baselinePlain ?? string.Empty;
                    _richInitialDocumentLoaded = true;

                    var maxPos = Math.Max(0, (baselinePlain?.Length ?? 1) - 1);
                    caretPos = Math.Clamp(restoreCaretPosition, 0, maxPos);
                }
                finally
                {
                    _suppressRichTextChanged = false;
                    ApplySavingLock(_store.IsSaving);
                }

                richEdit.TextChanged += RichEditBox_TextChanged;
                richEdit.SelectionChanged += RichEditBox_SelectionChanged;
            }

            ApplySavingLock(_store.IsSaving);
            richEdit.Focus(FocusState.Programmatic);
            richEdit.Document.Selection.SetRange(caretPos, caretPos);
            UpdateToolbarButtonStates();
        };

        editorContainer.Child = richEdit;
    }

    private void DetachRichEditBox()
    {
        if (_richEditBox is null)
        {
            return;
        }

        _richEditBox.TextChanged -= RichEditBox_TextChanged;
        _richEditBox.SelectionChanged -= RichEditBox_SelectionChanged;
        _richEditBox.PreviewKeyDown -= RichEditBox_PreviewKeyDown;
        _richEditBox.CopyingToClipboard -= RichEditBox_CopyingToClipboard;
        _richEditBox.CuttingToClipboard -= RichEditBox_CuttingToClipboard;
        _richEditBox = null;
    }

    private void RichEditBox_TextChanged(object sender, RoutedEventArgs e)
    {
        if (_suppressRichTextChanged
            || _store.IsSaving
            || _richEditBox is null
            || !_richInitialDocumentLoaded)
        {
            return;
        }

        // WinUI RichEditBox fires TextChanged asynchronously after programmatic SetText(FormatRtf)
        // returns (and rapid Undo/Redo can queue multiple echoes). When plain text still matches
        // the programmatic baseline, verify the full styled document before ignoring the event so
        // same-text rich-text replacements/pastes still record formatting changes and enable Save,
        // while genuine no-op echoes leave the redo stack untouched.
        if (_richProgrammaticBaselinePlainText is string baseline)
        {
            _richEditBox.Document.GetText(TextGetOptions.None, out var currentPlain);
            if (string.Equals(currentPlain ?? string.Empty, baseline, StringComparison.Ordinal))
            {
                var updated = RichEditDocumentAdapter.ReadDocument(_richEditBox, _richAutoForegroundRgb);
                if (_richCurrentDocument is not null
                    && RichTextDocumentComparer.Instance.Equals(updated, _richCurrentDocument))
                {
                    return;
                }

                _richProgrammaticBaselinePlainText = null;
                CancelRichDebounce();
                _richHasPendingReadback = false;
                _richHistory?.ClearRedo();
                _richCurrentDocument = updated;
                _richHistory?.Push(updated);
                UpdateToolbarButtonStates();
                return;
            }
            _richProgrammaticBaselinePlainText = null;
        }

        // Defer full RTF readback until typing pauses (300 ms debounce), matching Kotlin
        // `PasteHtmlEditContentView.kt` so keystrokes never block the UI thread on large documents.
        // Do not clear redo eagerly before readback confirms the document actually diverged.
        _richHasPendingReadback = true;
        ScheduleRichHistoryDebounce();
        UpdateToolbarButtonStates();
    }

    private void RichEditBox_SelectionChanged(object sender, RoutedEventArgs e)
    {
        if (!_suppressRichTextChanged)
        {
            UpdateRichFormatButtonHighlights();
        }
    }

    private void RichEditBox_CopyingToClipboard(
        RichEditBox sender,
        TextControlCopyingToClipboardEventArgs args)
    {
        if (TryWriteSanitizedRichSelectionToClipboard(sender))
        {
            args.Handled = true;
        }
    }

    private void RichEditBox_CuttingToClipboard(
        RichEditBox sender,
        TextControlCuttingToClipboardEventArgs args)
    {
        if (_store.IsSaving || sender.IsReadOnly)
        {
            args.Handled = true;
            return;
        }

        if (!TryWriteSanitizedRichSelectionToClipboard(sender))
        {
            return;
        }

        args.Handled = true;
        if (_richHasPendingReadback)
        {
            FlushPendingRichReadback(pushToHistory: true);
        }

        _suppressRichTextChanged = true;
        try
        {
            sender.Document.Selection.SetText(TextSetOptions.None, string.Empty);
        }
        finally
        {
            _suppressRichTextChanged = false;
        }

        SyncLiveRichDocumentFromControl(pushToHistory: true);
        UpdateToolbarButtonStates();
    }

    /// <summary>
    /// Copies the selected rich text to the system clipboard with the editor's temporary
    /// auto-foreground display color stripped back to <c>\cf0</c> so pasting into light/dark
    /// target applications never leaks theme-colored text.
    /// </summary>
    private bool TryWriteSanitizedRichSelectionToClipboard(RichEditBox editor)
    {
        if (_richAutoForegroundRgb is not uint autoRgb)
        {
            return false;
        }

        var selection = editor.Document.Selection;
        if (selection.StartPosition == selection.EndPosition)
        {
            return false;
        }

        selection.GetText(TextGetOptions.UseCrlf, out var plainText);
        selection.GetText(TextGetOptions.FormatRtf, out var rawRtf);
        var sanitizedRtf = RichTextRtfCodec.StripAutoForegroundFromRtf(rawRtf, autoRgb);

        try
        {
            var package = new DataPackage
            {
                RequestedOperation = DataPackageOperation.Copy,
            };
            if (!string.IsNullOrEmpty(plainText))
            {
                package.SetText(plainText);
            }
            if (!string.IsNullOrEmpty(sanitizedRtf))
            {
                package.SetRtf(sanitizedRtf);
            }
            Clipboard.SetContent(package);
            Clipboard.Flush();
            return true;
        }
        catch
        {
            return false;
        }
    }

    private void RichEditBox_PreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VkProcessKey)
        {
            return;
        }

        if (e.Key == VirtualKey.Escape)
        {
            e.Handled = true;
            HideBubble(restoreSearchFocus: true);
            return;
        }

        var isCtrl = IsModifierDown(VirtualKey.Control);
        var isShift = IsModifierDown(VirtualKey.Shift);
        var isAlt = IsModifierDown(VirtualKey.Menu);

        if (_store.IsSaving || !_richInitialDocumentLoaded)
        {
            if (isCtrl && !isAlt
                && e.Key is VirtualKey.S or VirtualKey.Z or VirtualKey.Y
                    or VirtualKey.B or VirtualKey.I or VirtualKey.U
                    or VirtualKey.X or VirtualKey.V)
            {
                e.Handled = true;
            }
            return;
        }

        if (isCtrl && !isAlt && !isShift)
        {
            switch (e.Key)
            {
                case VirtualKey.S:
                    e.Handled = true;
                    TriggerRichSave();
                    return;
                case VirtualKey.Z:
                    e.Handled = true;
                    PerformRichUndo();
                    return;
                case VirtualKey.Y:
                    e.Handled = true;
                    PerformRichRedo();
                    return;
                case VirtualKey.B:
                    e.Handled = true;
                    ToggleRichFormat(RichTextFormatToggle.Bold);
                    return;
                case VirtualKey.I:
                    e.Handled = true;
                    ToggleRichFormat(RichTextFormatToggle.Italic);
                    return;
                case VirtualKey.U:
                    e.Handled = true;
                    ToggleRichFormat(RichTextFormatToggle.Underline);
                    return;
            }
        }
        else if (isCtrl && !isAlt && isShift && e.Key == VirtualKey.Z)
        {
            e.Handled = true;
            PerformRichRedo();
        }
    }

    private bool RichHasChanges =>
        _richHasPendingReadback
        || (_richCurrentDocument is not null
            && _richSavedDocument is not null
            && !RichTextDocumentComparer.Instance.Equals(_richCurrentDocument, _richSavedDocument));

    private bool RichCanUndo =>
        _richHistory is not null
        && (_richHasPendingReadback
            || _richHistory.CanUndo
            || (_richCurrentDocument is not null
                && !RichTextDocumentComparer.Instance.Equals(_richCurrentDocument, _richHistory.Current)));

    private bool RichCanRedo =>
        !_richHasPendingReadback
        && _richHistory is not null
        && _richHistory.CanRedo
        && _richCurrentDocument is not null
        && RichTextDocumentComparer.Instance.Equals(_richCurrentDocument, _richHistory.Current);

    private void ScheduleRichHistoryDebounce()
    {
        CancelRichDebounce();
        var cts = new CancellationTokenSource();
        _richDebounceCts = cts;
        _ = DebounceRichHistoryAsync(cts.Token);
    }

    private async Task DebounceRichHistoryAsync(CancellationToken token)
    {
        try
        {
            await Task.Delay(BubbleWindowMetrics.RichTextHistoryDebounceMs, token);
            if (!token.IsCancellationRequested)
            {
                FlushPendingRichReadback(pushToHistory: true);
                UpdateToolbarButtonStates();
            }
        }
        catch (TaskCanceledException)
        {
        }
    }

    private void FlushPendingRichReadback(bool pushToHistory)
    {
        if (!_richHasPendingReadback)
        {
            return;
        }

        SyncLiveRichDocumentFromControl(pushToHistory);
    }

    private void SyncLiveRichDocumentFromControl(bool pushToHistory)
    {
        if (!_richInitialDocumentLoaded || _richEditBox is null)
        {
            return;
        }

        CancelRichDebounce();
        _richHasPendingReadback = false;

        var updated = RichEditDocumentAdapter.ReadDocument(_richEditBox, _richAutoForegroundRgb);
        if (_richCurrentDocument is null
            || !RichTextDocumentComparer.Instance.Equals(updated, _richCurrentDocument))
        {
            _richProgrammaticBaselinePlainText = null;
            _richHistory?.ClearRedo();
            _richCurrentDocument = updated;
        }

        if (pushToHistory && _richCurrentDocument is not null)
        {
            _richHistory?.Push(_richCurrentDocument);
        }
    }

    private void ToggleRichFormat(RichTextFormatToggle toggle)
    {
        if (_store.IsSaving || _richEditBox is null || !_richInitialDocumentLoaded)
        {
            return;
        }

        // Capture any pending typed text into the current snapshot before applying formatting so
        // Undo steps cleanly back to the pre-format text.
        if (_richHasPendingReadback)
        {
            FlushPendingRichReadback(pushToHistory: true);
        }

        bool modified;
        _suppressRichTextChanged = true;
        try
        {
            modified = RichEditDocumentAdapter.ToggleFormatting(_richEditBox, toggle);
        }
        finally
        {
            _suppressRichTextChanged = false;
        }

        if (modified)
        {
            CancelRichDebounce();
            _richHasPendingReadback = false;
            _richProgrammaticBaselinePlainText = null;
            var updated = RichEditDocumentAdapter.ReadDocument(_richEditBox, _richAutoForegroundRgb);
            _richHistory?.ClearRedo();
            _richCurrentDocument = updated;
            _richHistory?.Push(updated);
            UpdateToolbarButtonStates();
        }
        else
        {
            UpdateRichFormatButtonHighlights();
        }
    }

    private void PerformRichUndo()
    {
        if (_store.IsSaving || _richHistory is null || _richEditBox is null || !_richInitialDocumentLoaded)
        {
            return;
        }

        FlushPendingRichReadback(pushToHistory: false);
        CancelRichDebounce();
        if (_richCurrentDocument is not null
            && !RichTextDocumentComparer.Instance.Equals(_richCurrentDocument, _richHistory.Current))
        {
            _richHistory.Push(_richCurrentDocument);
        }

        if (!_richHistory.TryUndo(out var previous))
        {
            return;
        }

        _richCurrentDocument = previous;
        ApplyRichProgrammaticDocument(previous);
        UpdateToolbarButtonStates();
    }

    private void PerformRichRedo()
    {
        if (_store.IsSaving || _richHistory is null || _richEditBox is null || !_richInitialDocumentLoaded)
        {
            return;
        }

        FlushPendingRichReadback(pushToHistory: false);
        if (!RichCanRedo)
        {
            UpdateToolbarButtonStates();
            return;
        }

        CancelRichDebounce();
        if (!_richHistory.TryRedo(out var next))
        {
            return;
        }

        _richCurrentDocument = next;
        ApplyRichProgrammaticDocument(next);
        UpdateToolbarButtonStates();
    }

    private void ApplyRichProgrammaticDocument(RichTextDocument doc)
    {
        if (_richEditBox is null)
        {
            return;
        }

        var wasReadOnly = _richEditBox.IsReadOnly;
        _suppressRichTextChanged = true;
        if (wasReadOnly)
        {
            _richEditBox.IsReadOnly = false;
        }
        try
        {
            var prevStart = _richEditBox.Document.Selection.StartPosition;
            _richAutoForegroundRgb = RichEditDocumentAdapter.LoadDocument(
                _richEditBox,
                doc,
                FontUriHelper.FamilyNameFromUri(_fontUri),
                _richAppliedTextArgb);
            _richEditBox.Document.GetText(TextGetOptions.None, out var fullText);
            _richProgrammaticBaselinePlainText = fullText ?? string.Empty;
            var maxPos = Math.Max(0, (fullText?.Length ?? 1) - 1);
            var clamped = Math.Clamp(prevStart, 0, maxPos);
            _richEditBox.Document.Selection.SetRange(clamped, clamped);
        }
        finally
        {
            if (wasReadOnly)
            {
                _richEditBox.IsReadOnly = true;
            }
            _suppressRichTextChanged = false;
        }
    }

    private void TriggerRichSave()
    {
        if (_store.IsSaving || !_richInitialDocumentLoaded || _store.Session is not PasteEditSession session)
        {
            return;
        }

        FlushPendingRichReadback(pushToHistory: false);
        if (!RichHasChanges || _richCurrentDocument is null)
        {
            UpdateToolbarButtonStates();
            return;
        }

        CancelRichDebounce();
        var docToSave = _richCurrentDocument;
        ApplySavingLock(true);
        _store.SaveRichText(session.PasteId, docToSave, session.OriginalContentHash, saved =>
        {
            if (saved)
            {
                _richSavedDocument = docToSave;
                _richHistory?.Reset(docToSave);
                HideBubble(restoreSearchFocus: true);
            }
            else
            {
                ApplySavingLock(false);
                UpdateToolbarButtonStates();
            }
        });
    }
}
