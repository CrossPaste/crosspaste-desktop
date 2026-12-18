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
    // Floating Toolbar & Save FAB (`EditContentCommon.kt`)
    // =========================================================================

    private StackPanel BuildFloatingToolbar(bool isRichText)
    {
        var toolbarRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 2,
            VerticalAlignment = VerticalAlignment.Center,
        };

        if (isRichText)
        {
            _boldButton = CreateToolbarIconButton(
                CrossPasteIcon.FormatBold,
                $"{_localeStore.T("format_bold")} (Ctrl+B)",
                () => ToggleRichFormat(RichTextFormatToggle.Bold));
            _italicButton = CreateToolbarIconButton(
                CrossPasteIcon.FormatItalic,
                $"{_localeStore.T("format_italic")} (Ctrl+I)",
                () => ToggleRichFormat(RichTextFormatToggle.Italic));
            _underlineButton = CreateToolbarIconButton(
                CrossPasteIcon.FormatUnderlined,
                $"{_localeStore.T("format_underline")} (Ctrl+U)",
                () => ToggleRichFormat(RichTextFormatToggle.Underline));
            _strikeButton = CreateToolbarIconButton(
                CrossPasteIcon.FormatStrikethrough,
                _localeStore.T("format_strikethrough"),
                () => ToggleRichFormat(RichTextFormatToggle.Strikethrough));

            toolbarRow.Children.Add(_boldButton);
            toolbarRow.Children.Add(_italicButton);
            toolbarRow.Children.Add(_underlineButton);
            toolbarRow.Children.Add(_strikeButton);
        }

        (_undoButton, _undoIcon) = CreateToolbarIconButtonWithIcon(
            CrossPasteIcon.Undo,
            $"{_localeStore.T("undo")} (Ctrl+Z)",
            () =>
            {
                if (isRichText) PerformRichUndo();
                else PerformPlainUndo();
            });
        (_redoButton, _redoIcon) = CreateToolbarIconButtonWithIcon(
            CrossPasteIcon.Redo,
            $"{_localeStore.T("redo")} (Ctrl+Shift+Z)",
            () =>
            {
                if (isRichText) PerformRichRedo();
                else PerformPlainRedo();
            });
        var (closeButton, closeIcon) = CreateToolbarIconButtonWithIcon(
            CrossPasteIcon.Close,
            _localeStore.T("close"),
            () => HideBubble(restoreSearchFocus: true));
        _closeIcon = closeIcon;

        toolbarRow.Children.Add(_undoButton);
        toolbarRow.Children.Add(_redoButton);
        toolbarRow.Children.Add(closeButton);

        _toolbarPill = new Border
        {
            Padding = new Thickness(8, 6, 8, 6),
            CornerRadius = new CornerRadius(23),
            BorderThickness = new Thickness(1),
            Background = ThemeBrushHelper.BrushFromArgb(
                _palette.IsDark ? _palette.Scheme.SurfaceContainerHighest : _palette.Ui.SectionCardBackground),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant, 0.75),
            VerticalAlignment = VerticalAlignment.Center,
            Child = toolbarRow,
        };

        _saveFabIcon = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Save,
            IconSize = 22,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };

        _saveFab = new Button
        {
            Width = 52,
            Height = 52,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(16),
            BorderThickness = new Thickness(0),
            IsTabStop = false,
            AllowFocusOnInteraction = false,
            Content = _saveFabIcon,
        };
        ToolTipService.SetToolTip(_saveFab, $"{_localeStore.T("save")} (Ctrl+S)");
        _saveFab.PointerEntered += (_, _) =>
        {
            _isSaveHovered = true;
            UpdateSaveFabVisuals();
        };
        _saveFab.PointerExited += (_, _) =>
        {
            _isSaveHovered = false;
            UpdateSaveFabVisuals();
        };
        _saveFab.Click += (_, _) =>
        {
            if (isRichText) TriggerRichSave();
            else TriggerPlainSave();
        };

        var outerRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 10,
            HorizontalAlignment = HorizontalAlignment.Right,
            VerticalAlignment = VerticalAlignment.Bottom,
            Margin = new Thickness(0, 0, 12, 12),
        };
        outerRow.Children.Add(_toolbarPill);
        outerRow.Children.Add(_saveFab);
        return outerRow;
    }

    private Button CreateToolbarIconButton(CrossPasteIcon icon, string tooltip, Action onClick)
    {
        var (btn, _) = CreateToolbarIconButtonWithIcon(icon, tooltip, onClick);
        return btn;
    }

    private (Button Button, CrossPasteIconView IconView) CreateToolbarIconButtonWithIcon(
        CrossPasteIcon icon,
        string tooltip,
        Action onClick)
    {
        var iconView = new CrossPasteIconView
        {
            Icon = icon,
            IconSize = 18,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };

        var btn = new Button
        {
            Width = 34,
            Height = 34,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(17),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            IsTabStop = false,
            AllowFocusOnInteraction = false,
            Content = iconView,
        };
        ToolTipService.SetToolTip(btn, tooltip);
        btn.Click += (_, _) => onClick();
        return (btn, iconView);
    }

    private void UpdateToolbarButtonStates()
    {
        var isSaving = _store.IsSaving;
        var isRich = _richEditBox is not null;
        var canEdit = !isSaving && (!isRich || _richInitialDocumentLoaded);
        var canUndo = canEdit && (isRich ? RichCanUndo : (_plainHistory?.CanUndo ?? false));
        var canRedo = canEdit && (isRich ? RichCanRedo : (_plainHistory?.CanRedo ?? false));

        if (_boldButton is not null) _boldButton.IsEnabled = canEdit;
        if (_italicButton is not null) _italicButton.IsEnabled = canEdit;
        if (_underlineButton is not null) _underlineButton.IsEnabled = canEdit;
        if (_strikeButton is not null) _strikeButton.IsEnabled = canEdit;

        if (_undoButton is not null && _undoIcon is not null)
        {
            _undoButton.IsEnabled = canUndo;
            _undoIcon.Foreground = canUndo
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface)
                : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant, 0.35);
        }

        if (_redoButton is not null && _redoIcon is not null)
        {
            _redoButton.IsEnabled = canRedo;
            _redoIcon.Foreground = canRedo
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface)
                : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant, 0.35);
        }

        UpdateSaveFabVisuals();
        if (isRich)
        {
            UpdateRichFormatButtonHighlights();
        }
    }

    private void UpdateSaveFabVisuals()
    {
        if (_saveFab is null || _saveFabIcon is null)
        {
            return;
        }

        var hasChanges = (_richEditBox is not null
            ? (_richInitialDocumentLoaded && RichHasChanges)
            : PlainHasChanges) && !_store.IsSaving;
        _saveFab.IsEnabled = hasChanges;

        var bg = hasChanges
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer, _isSaveHovered ? 0.92 : 1.0)
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceVariant);
        var fg = hasChanges
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnPrimaryContainer)
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant, 0.30);

        _saveFab.Background = bg;
        _saveFab.Resources["ButtonBackgroundPointerOver"] = bg;
        _saveFab.Resources["ButtonBackgroundPressed"] = bg;
        _saveFab.Resources["ButtonBackgroundDisabled"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceVariant);
        _saveFabIcon.Foreground = fg;
    }

    private void UpdateRichFormatButtonHighlights()
    {
        if (_richEditBox is null || !_richInitialDocumentLoaded)
        {
            return;
        }

        var state = RichEditDocumentAdapter.GetActiveFormattingState(_richEditBox);
        var isSaving = _store.IsSaving;
        ApplyFormatToggleButtonVisual(_boldButton, state.Bold, isSaving);
        ApplyFormatToggleButtonVisual(_italicButton, state.Italic, isSaving);
        ApplyFormatToggleButtonVisual(_underlineButton, state.Underline, isSaving);
        ApplyFormatToggleButtonVisual(_strikeButton, state.Strikethrough, isSaving);
    }

    private void ApplyFormatToggleButtonVisual(Button? button, bool active, bool isSaving)
    {
        if (button is null)
        {
            return;
        }

        button.Background = active && !isSaving
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer)
            : new SolidColorBrush(Colors.Transparent);

        if (button.Content is CrossPasteIconView iconView)
        {
            iconView.Foreground = isSaving
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant, 0.35)
                : ThemeBrushHelper.BrushFromArgb(
                    active ? _palette.Scheme.OnPrimaryContainer : _palette.Scheme.OnSurface);
        }
    }

    private void RefreshMountedEditorVisuals()
    {
        if (_plainTextBox is not null)
        {
            ThemeBrushHelper.ApplyFontFamily(_plainTextBox, _fontUri);
            _plainTextBox.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
            ApplyBorderlessTextInputResources(_plainTextBox, _palette.Scheme.OnSurface);
            if (_plainTextBox.Parent is Border plainBorder)
            {
                plainBorder.Background = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBackground);
                plainBorder.BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBorder);
            }
        }
        else if (_richEditorContainer is not null && _store.Session is PasteEditSession session)
        {
            var (bgArgb, textArgb) = BubbleColorAccessibility.ResolveHtmlEditorColors(
                session.HtmlBackgroundArgb,
                _palette);

            _richEditorContainer.Background = ThemeBrushHelper.BrushFromArgb(bgArgb);
            _richEditorContainer.BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBorder);

            var richAppearanceChanged = _richAppliedThemeIsDark != _palette.IsDark
                || _richAppliedTextArgb != textArgb
                || !string.Equals(_richAppliedFontUri, _fontUri, StringComparison.Ordinal);

            if (richAppearanceChanged)
            {
                // Remount a fresh RichEditBox under the new theme using the same read-only Loaded
                // path as initial open so WinUI never bakes theme colors into uncolored runs and
                // no input can race with an async theme reload.
                MountRichEditControl(
                    _richEditorContainer,
                    _richCurrentDocument ?? RichTextDocumentHelpers.EmptyDocument(),
                    textArgb,
                    resetSessionBaseline: !_richHasSessionBaseline,
                    restoreCaretPosition: _richPendingCaretPosition);
            }
        }

        if (_toolbarPill is not null)
        {
            _toolbarPill.Background = ThemeBrushHelper.BrushFromArgb(
                _palette.IsDark ? _palette.Scheme.SurfaceContainerHighest : _palette.Ui.SectionCardBackground);
            _toolbarPill.BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant, 0.75);
        }

        if (_closeIcon is not null)
        {
            _closeIcon.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        }

        if (_saveFab is not null)
        {
            ToolTipService.SetToolTip(_saveFab, $"{_localeStore.T("save")} (Ctrl+S)");
        }

        ApplySavingLock(_store.IsSaving);
        UpdateToolbarButtonStates();
    }

    private void FocusActiveEditor()
    {
        if (_plainTextBox is not null)
        {
            _plainTextBox.Focus(FocusState.Programmatic);
        }
        else if (_richEditBox is not null)
        {
            _richEditBox.Focus(FocusState.Programmatic);
        }
    }

    private void RootGrid_PreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VkProcessKey)
        {
            return;
        }

        if (e.Key == VirtualKey.Escape)
        {
            e.Handled = true;
            HideBubble(restoreSearchFocus: true);
        }
    }

    private static void ApplyBorderlessTextInputResources(Control control, uint textColorArgb)
    {
        control.UseSystemFocusVisuals = false;
        var transparent = new SolidColorBrush(Colors.Transparent);
        var textBrush = ThemeBrushHelper.BrushFromArgb(textColorArgb);

        control.Resources["TextControlBackground"] = transparent;
        control.Resources["TextControlBackgroundPointerOver"] = transparent;
        control.Resources["TextControlBackgroundFocused"] = transparent;
        control.Resources["TextControlBackgroundDisabled"] = transparent;

        control.Resources["TextControlBorderBrush"] = transparent;
        control.Resources["TextControlBorderBrushPointerOver"] = transparent;
        control.Resources["TextControlBorderBrushFocused"] = transparent;
        control.Resources["TextControlBorderBrushDisabled"] = transparent;
        control.Resources["TextControlBorderThemeThicknessFocused"] = new Thickness(0);

        control.Resources["TextControlForeground"] = textBrush;
        control.Resources["TextControlForegroundPointerOver"] = textBrush;
        control.Resources["TextControlForegroundFocused"] = textBrush;
    }

    private static bool IsModifierDown(VirtualKey key)
    {
        var state = InputKeyboardSource.GetKeyStateForCurrentThread(key);
        return (state & CoreVirtualKeyStates.Down) == CoreVirtualKeyStates.Down;
    }
}
