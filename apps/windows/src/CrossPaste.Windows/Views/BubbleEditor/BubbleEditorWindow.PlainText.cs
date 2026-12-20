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
    // Plain Text Editor (`PasteTextEditContentView.kt`)
    // =========================================================================

    private void MountPlainTextEditor(PasteEditSession session)
    {
        _plainOriginalText = BubbleColorAccessibility.NormalizeLineEndingsToLf(session.Text);
        _plainHistory = new TextDeltaHistory(_plainOriginalText);

        var textBox = new TextBox
        {
            AcceptsReturn = true,
            TextWrapping = TextWrapping.Wrap,
            FontSize = 15,
            Padding = new Thickness(10, 8, 10, 8),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
            Text = _plainOriginalText,
        };
        ScrollViewer.SetVerticalScrollBarVisibility(textBox, ScrollBarVisibility.Auto);
        ScrollViewer.SetHorizontalScrollBarVisibility(textBox, ScrollBarVisibility.Disabled);
        ThemeBrushHelper.ApplyFontFamily(textBox, _fontUri);
        ApplyBorderlessTextInputResources(textBox, _palette.Scheme.OnSurface);

        // Replace WinUI's default TextCommandBarFlyout so context-menu Undo/Redo share
        // `_plainHistory` instead of mutating TextBox's separate native undo stack.
        textBox.ContextFlyout = BuildPlainTextContextFlyout(textBox);

        textBox.TextChanged += PlainTextBox_TextChanged;
        textBox.PreviewKeyDown += PlainTextBox_PreviewKeyDown;
        textBox.Loaded += (_, _) =>
        {
            textBox.Focus(FocusState.Programmatic);
            textBox.SelectionStart = 0;
            textBox.SelectionLength = 0;
        };

        _plainTextBox = textBox;

        var editorContainer = new Border
        {
            Margin = new Thickness(
                BubbleWindowMetrics.EditorHorizontalPadding,
                BubbleWindowMetrics.EditorTopPadding,
                BubbleWindowMetrics.EditorHorizontalPadding,
                BubbleWindowMetrics.EditorBottomPadding),
            CornerRadius = new CornerRadius(BubbleWindowMetrics.EditorCornerRadius),
            BorderThickness = new Thickness(1),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBackground),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBorder),
            Child = textBox,
        };

        var container = new Grid
        {
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Stretch,
        };
        container.Children.Add(editorContainer);
        container.Children.Add(BuildFloatingToolbar(isRichText: false));

        _bodyHost.Children.Add(container);
        ApplySavingLock(_store.IsSaving);
        UpdateToolbarButtonStates();
    }

    private MenuFlyout BuildPlainTextContextFlyout(TextBox textBox)
    {
        var undoItem = new MenuFlyoutItem { Text = _localeStore.T("undo") };
        undoItem.Click += (_, _) => PerformPlainUndo();

        var redoItem = new MenuFlyoutItem { Text = _localeStore.T("redo") };
        redoItem.Click += (_, _) => PerformPlainRedo();

        var cutItem = new MenuFlyoutItem { Text = _localeStore.T("cut") };
        cutItem.Click += (_, _) => CutPlainSelection(textBox);

        var copyItem = new MenuFlyoutItem { Text = _localeStore.T("copy") };
        copyItem.Click += (_, _) => CopyPlainSelection(textBox);

        var pasteItem = new MenuFlyoutItem { Text = _localeStore.T("paste") };
        pasteItem.Click += (_, _) => _ = PastePlainIntoSelectionAsync(textBox);

        var selectAllItem = new MenuFlyoutItem { Text = _localeStore.T("select_all") };
        selectAllItem.Click += (_, _) => textBox.SelectAll();

        var flyout = new MenuFlyout();
        flyout.Items.Add(undoItem);
        flyout.Items.Add(redoItem);
        flyout.Items.Add(new MenuFlyoutSeparator());
        flyout.Items.Add(cutItem);
        flyout.Items.Add(copyItem);
        flyout.Items.Add(pasteItem);
        flyout.Items.Add(new MenuFlyoutSeparator());
        flyout.Items.Add(selectAllItem);

        flyout.Opening += (_, _) =>
        {
            var canEdit = !_store.IsSaving && !textBox.IsReadOnly;
            var hasSelection = textBox.SelectionLength > 0;
            undoItem.IsEnabled = canEdit && (_plainHistory?.CanUndo ?? false);
            redoItem.IsEnabled = canEdit && (_plainHistory?.CanRedo ?? false);
            cutItem.IsEnabled = canEdit && hasSelection;
            copyItem.IsEnabled = hasSelection;
            pasteItem.IsEnabled = canEdit;
            selectAllItem.IsEnabled = (textBox.Text?.Length ?? 0) > 0;
            undoItem.Text = _localeStore.T("undo");
            redoItem.Text = _localeStore.T("redo");
            cutItem.Text = _localeStore.T("cut");
            copyItem.Text = _localeStore.T("copy");
            pasteItem.Text = _localeStore.T("paste");
            selectAllItem.Text = _localeStore.T("select_all");
        };

        return flyout;
    }

    private void CopyPlainSelection(TextBox textBox)
    {
        if (textBox.SelectionLength <= 0 || string.IsNullOrEmpty(textBox.SelectedText))
        {
            return;
        }

        _ = Win32Interop.CopyPlainTextToClipboard(_hwnd, textBox.SelectedText);
    }

    private void CutPlainSelection(TextBox textBox)
    {
        if (_store.IsSaving || textBox.IsReadOnly || textBox.SelectionLength <= 0)
        {
            return;
        }

        var selected = textBox.SelectedText;
        if (string.IsNullOrEmpty(selected))
        {
            return;
        }

        if (!Win32Interop.CopyPlainTextToClipboard(_hwnd, selected))
        {
            return;
        }

        ReplacePlainSelection(textBox, string.Empty);
    }

    private async Task PastePlainIntoSelectionAsync(TextBox textBox)
    {
        if (_store.IsSaving || textBox.IsReadOnly)
        {
            return;
        }

        try
        {
            var content = Clipboard.GetContent();
            if (content is null || !content.Contains(StandardDataFormats.Text))
            {
                return;
            }

            var pasted = await content.GetTextAsync();
            if (_store.IsSaving || textBox.IsReadOnly || _plainTextBox != textBox)
            {
                return;
            }

            if (pasted is not null)
            {
                ReplacePlainSelection(textBox, BubbleColorAccessibility.NormalizeLineEndingsToLf(pasted));
            }
        }
        catch
        {
            // Ignore transient clipboard access errors from competing apps.
        }
    }

    private static void ReplacePlainSelection(TextBox textBox, string replacement)
    {
        var current = textBox.Text ?? string.Empty;
        var start = Math.Clamp(textBox.SelectionStart, 0, current.Length);
        var length = Math.Clamp(textBox.SelectionLength, 0, current.Length - start);
        var updated = string.Concat(current.AsSpan(0, start), replacement, current.AsSpan(start + length));
        textBox.Text = updated;
        textBox.SelectionStart = start + replacement.Length;
        textBox.SelectionLength = 0;
    }

    private void PlainTextBox_TextChanged(object sender, TextChangedEventArgs e)
    {
        if (_suppressPlainTextChanged || _store.IsSaving || _plainTextBox is null || _plainHistory is null)
        {
            return;
        }

        // WinUI TextBox emits CR for Enter in multiline mode; normalize to canonical LF so dirty
        // detection and cross-platform paste text remain consistent.
        var updated = BubbleColorAccessibility.NormalizeLineEndingsToLf(_plainTextBox.Text);
        _plainHistory.Push(updated);
        UpdateToolbarButtonStates();
    }

    private void PlainTextBox_PreviewKeyDown(object sender, KeyRoutedEventArgs e)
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

        if (_store.IsSaving)
        {
            if (isCtrl && !isAlt && e.Key is VirtualKey.S or VirtualKey.Z or VirtualKey.Y or VirtualKey.X or VirtualKey.V)
            {
                e.Handled = true;
            }
            return;
        }

        if (isCtrl && !isAlt && !isShift && e.Key == VirtualKey.S)
        {
            e.Handled = true;
            TriggerPlainSave();
            return;
        }

        if (isCtrl && !isAlt && !isShift && e.Key == VirtualKey.Z)
        {
            e.Handled = true;
            PerformPlainUndo();
            return;
        }

        if (isCtrl && !isAlt && ((isShift && e.Key == VirtualKey.Z) || (!isShift && e.Key == VirtualKey.Y)))
        {
            e.Handled = true;
            PerformPlainRedo();
        }
    }

    private bool PlainHasChanges =>
        _plainHistory is not null
        && !string.Equals(_plainHistory.Current, _plainOriginalText, StringComparison.Ordinal)
        && _plainHistory.Current.Length > 0;

    private void PerformPlainUndo()
    {
        if (_store.IsSaving || _plainHistory is null || _plainTextBox is null || !_plainHistory.TryUndo(out var previous))
        {
            return;
        }

        ApplyPlainProgrammaticText(previous);
        UpdateToolbarButtonStates();
    }

    private void PerformPlainRedo()
    {
        if (_store.IsSaving || _plainHistory is null || _plainTextBox is null || !_plainHistory.TryRedo(out var next))
        {
            return;
        }

        ApplyPlainProgrammaticText(next);
        UpdateToolbarButtonStates();
    }

    private void ApplyPlainProgrammaticText(string text)
    {
        if (_plainTextBox is null)
        {
            return;
        }

        _suppressPlainTextChanged = true;
        try
        {
            var prevSelection = _plainTextBox.SelectionStart;
            _plainTextBox.Text = text;
            _plainTextBox.SelectionStart = Math.Clamp(prevSelection, 0, text.Length);
            _plainTextBox.SelectionLength = 0;
        }
        finally
        {
            _suppressPlainTextChanged = false;
        }
    }

    private void TriggerPlainSave()
    {
        if (!PlainHasChanges || _store.IsSaving || _store.Session is not PasteEditSession session || _plainHistory is null)
        {
            return;
        }

        var textToSave = _plainHistory.Current;
        ApplySavingLock(true);
        _store.SaveText(session.PasteId, textToSave, session.OriginalContentHash, saved =>
        {
            if (saved)
            {
                _plainOriginalText = textToSave;
                _plainHistory?.Reset(textToSave);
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
