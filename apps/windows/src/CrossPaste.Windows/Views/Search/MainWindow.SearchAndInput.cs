using System.Numerics;
using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Input;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.System;
using Windows.UI.Core;

namespace CrossPaste.Windows;

public sealed partial class MainWindow
{
    private bool _suppressSearchTextChanged;

    private readonly List<TypeFilterRowVisual> _typeFilterRows = new();

    private readonly SearchImeCompositionGuard _searchImeGuard = new();
    private bool _isSearchBoxFocused;

    private sealed record TypeFilterRowVisual(
        Border HighlightRing,
        Button RowButton,
        PasteKind? Choice,
        bool IsSelected);
    private void OpenTypeFilterPopup(bool resetHighlight = true)
    {
        if (resetHighlight && !TypeFilterPopup.IsOpen)
        {
            _historyStore.OpenTypeMenu();
        }
        else
        {
            _historyStore.IsTypeMenuOpen = true;
        }

        var menuRoot = BuildTypeFilterMenuRoot();
        TypeFilterPopup.Child = menuRoot;
        PositionTypeFilterPopup(menuRoot);
        TypeFilterDismissBarrier.Visibility = Visibility.Visible;
        TypeFilterPopup.IsOpen = true;
    }

    private void CloseTypeFilterPopup(bool updateStore = true, bool restoreSearchFocus = false)
    {
        TypeFilterPopup.IsOpen = false;
        TypeFilterPopup.Child = null;
        TypeFilterDismissBarrier.Visibility = Visibility.Collapsed;
        _typeFilterRows.Clear();
        if (updateStore)
        {
            _historyStore.IsTypeMenuOpen = false;
        }
        if (restoreSearchFocus && _isPanelVisible && !IsQuitting)
        {
            FocusSearchInput();
        }
    }

    private void SelectTypeFilterChoice(PasteKind? choice)
    {
        CloseTypeFilterPopup(updateStore: false, restoreSearchFocus: false);
        _historyStore.SetSelectedKind(choice);
        if (_isPanelVisible && !IsQuitting)
        {
            FocusSearchInput();
        }
    }

    private Border BuildTypeFilterMenuRoot()
    {
        _typeFilterRows.Clear();

        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 0,
        };

        var fontUri = _settingsStore.Snapshot.Font;
        var choices = SearchWindowMetrics.FilterTypeChoices;
        for (var i = 0; i < choices.Length; i++)
        {
            var index = i;
            var choice = choices[i];
            var isSelected = _historyStore.SelectedKind == choice;
            var isHighlighted = _historyStore.HighlightedTypeIndex == i;

            var iconArgb = choice is PasteKind kind
                ? ThemePaletteHelper.DefaultTypeIconColors(_palette, kind).Color
                : _palette.Scheme.OnSurfaceVariant;
            var textArgb = isSelected
                ? _palette.Scheme.OnSecondaryContainer
                : _palette.Scheme.OnSurface;
            var labelText = choice is PasteKind k ? _localeStore.PasteKindTitle(k) : _localeStore.T("all");
            var textBrush = ThemeBrushHelper.BrushFromArgb(textArgb);

            var label = new TextBlock
            {
                Text = labelText,
                FontSize = 13,
                FontWeight = isSelected ? FontWeights.SemiBold : FontWeights.Medium,
                Foreground = textBrush,
                VerticalAlignment = VerticalAlignment.Center,
            };
            ThemeBrushHelper.ApplyFontFamily(label, fontUri);

            var rowContent = new StackPanel
            {
                Orientation = Orientation.Horizontal,
                Spacing = 12,
                VerticalAlignment = VerticalAlignment.Center,
            };
            rowContent.Children.Add(new CrossPasteIconView
            {
                Icon = ThemeBrushHelper.IconForKind(choice),
                IconSize = 18,
                Foreground = ThemeBrushHelper.BrushFromArgb(iconArgb),
                VerticalAlignment = VerticalAlignment.Center,
            });
            rowContent.Children.Add(label);

            var idleBg = isSelected
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SecondaryContainer)
                : new SolidColorBrush(Colors.Transparent);
            var hoverBg = isSelected
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SecondaryContainer)
                : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.06);
            var pressedBg = isSelected
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SecondaryContainer)
                : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.12);
            var transparent = new SolidColorBrush(Colors.Transparent);

            var rowButton = new Button
            {
                MinWidth = 0,
                MinHeight = 0,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                VerticalAlignment = VerticalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Left,
                VerticalContentAlignment = VerticalAlignment.Center,
                CornerRadius = new CornerRadius(SearchWindowMetrics.TypeFilterMenuCornerRadius),
                Padding = new Thickness(10, 0, 10, 0),
                BorderThickness = new Thickness(0),
                Background = idleBg,
                BorderBrush = transparent,
                Foreground = textBrush,
                IsTabStop = false,
                AllowFocusOnInteraction = false,
                Content = rowContent,
            };
            rowButton.Resources["ButtonBackground"] = idleBg;
            rowButton.Resources["ButtonBackgroundPointerOver"] = hoverBg;
            rowButton.Resources["ButtonBackgroundPressed"] = pressedBg;
            rowButton.Resources["ButtonBorderBrush"] = transparent;
            rowButton.Resources["ButtonBorderBrushPointerOver"] = transparent;
            rowButton.Resources["ButtonBorderBrushPressed"] = transparent;
            rowButton.Resources["ButtonForeground"] = textBrush;
            rowButton.Resources["ButtonForegroundPointerOver"] = textBrush;
            rowButton.Resources["ButtonForegroundPressed"] = textBrush;
            AutomationProperties.SetName(rowButton, labelText);

            var highlightRing = new Border
            {
                CornerRadius = new CornerRadius(SearchWindowMetrics.TypeFilterMenuCornerRadius),
                BorderThickness = new Thickness(1.5),
                BorderBrush = isHighlighted
                    ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary)
                    : transparent,
                Child = rowButton,
            };

            var itemSlot = new Border
            {
                Height = SearchWindowMetrics.TypeFilterMenuRowHeight,
                Padding = new Thickness(
                    SearchWindowMetrics.TypeFilterMenuItemHorizontalMargin,
                    SearchWindowMetrics.TypeFilterMenuItemVerticalMargin,
                    SearchWindowMetrics.TypeFilterMenuItemHorizontalMargin,
                    SearchWindowMetrics.TypeFilterMenuItemVerticalMargin),
                Background = transparent,
                Child = highlightRing,
            };

            var visual = new TypeFilterRowVisual(highlightRing, rowButton, choice, isSelected);
            _typeFilterRows.Add(visual);

            rowButton.PointerEntered += (_, _) =>
            {
                if (_historyStore.HighlightedTypeIndex != index)
                {
                    _historyStore.HighlightedTypeIndex = index;
                    UpdateTypeFilterHighlightVisuals();
                }
            };
            rowButton.Click += (_, _) => SelectTypeFilterChoice(choice);

            stack.Children.Add(itemSlot);
        }

        var menuBorder = new Border
        {
            MinWidth = SearchWindowMetrics.TypeFilterMenuMinWidth,
            CornerRadius = new CornerRadius(SearchWindowMetrics.TypeFilterMenuCornerRadius),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceBright),
            BorderThickness = new Thickness(1),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant),
            Padding = new Thickness(
                0,
                SearchWindowMetrics.TypeFilterMenuVerticalPadding,
                0,
                SearchWindowMetrics.TypeFilterMenuVerticalPadding),
            RequestedTheme = _palette.IsDark ? ElementTheme.Dark : ElementTheme.Light,
            FlowDirection = _localeStore.IsRightToLeft ? FlowDirection.RightToLeft : FlowDirection.LeftToRight,
            Shadow = new ThemeShadow(),
            Translation = new Vector3(0, 0, 16),
            Child = stack,
        };

        return menuBorder;
    }

    private void UpdateTypeFilterHighlightVisuals()
    {
        var primaryBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary);
        var transparent = new SolidColorBrush(Colors.Transparent);
        var highlighted = _historyStore.HighlightedTypeIndex;
        for (var i = 0; i < _typeFilterRows.Count; i++)
        {
            _typeFilterRows[i].HighlightRing.BorderBrush = i == highlighted ? primaryBrush : transparent;
        }
    }

    private void PositionTypeFilterPopup(FrameworkElement menuRoot)
    {
        menuRoot.Measure(new global::Windows.Foundation.Size(double.PositiveInfinity, double.PositiveInfinity));
        var menuWidth = Math.Max(SearchWindowMetrics.TypeFilterMenuMinWidth, Math.Ceiling(menuRoot.DesiredSize.Width));
        var menuHeight = Math.Max(
            SearchWindowMetrics.TypeFilterMenuHeight(SearchWindowMetrics.FilterTypeChoices.Length),
            Math.Ceiling(menuRoot.DesiredSize.Height));

        var rootWidth = RootGrid.ActualWidth > 0 ? RootGrid.ActualWidth : 1200.0;
        var rootHeight = RootGrid.ActualHeight > 0 ? RootGrid.ActualHeight : EffectiveSearchWindowHeight;

        double searchLeft;
        double searchTop;
        double searchRight;
        double searchBottom;
        try
        {
            var transform = SearchBoxContainer.TransformToVisual(RootGrid);
            var topLeft = transform.TransformPoint(new global::Windows.Foundation.Point(0, 0));
            searchLeft = topLeft.X;
            searchTop = topLeft.Y;
            searchRight = topLeft.X + SearchBoxContainer.ActualWidth;
            searchBottom = topLeft.Y + SearchBoxContainer.ActualHeight;
        }
        catch
        {
            var (sideWidth, searchWidth) = SearchWindowMetrics.TopBarColumnWidths(rootWidth);
            searchLeft = sideWidth;
            searchTop = 12.0;
            searchRight = sideWidth + searchWidth;
            searchBottom = 52.0;
        }

        // In WinUI 3, TransformToVisual(RootGrid) and Popup.HorizontalOffset share RootGrid's
        // logical FlowDirection axis, so trailing-edge alignment always uses searchRight - menuWidth.
        var (x, y) = SearchWindowMetrics.TypeFilterMenuPosition(
            searchLeft: searchLeft,
            searchTop: searchTop,
            searchRight: searchRight,
            searchBottom: searchBottom,
            rootWidth: rootWidth,
            rootHeight: rootHeight,
            menuWidth: menuWidth,
            menuHeight: menuHeight,
            isRightToLeft: false);

        TypeFilterPopup.HorizontalOffset = x;
        TypeFilterPopup.VerticalOffset = y;
    }

    private void TypeFilterDismissBarrier_PointerPressed(object sender, PointerRoutedEventArgs e)
    {
        e.Handled = true;
        CloseTypeFilterPopup(restoreSearchFocus: true);
    }

    private void UpdateSearchBoxIndicator()
    {
        SearchBoxIndicator.Height = _isSearchBoxFocused ? 2.0 : 1.0;
        SearchBoxIndicator.Fill = ThemeBrushHelper.BrushFromArgb(
            _isSearchBoxFocused ? _palette.Scheme.Primary : _palette.Scheme.Secondary);
    }

    private void SearchBoxContainer_PointerPressed(object sender, PointerRoutedEventArgs e)
    {
        if (e.OriginalSource is DependencyObject source && IsDescendantOf(source, TypeFilterRingBorder))
        {
            return;
        }
        FocusSearchInput();
    }

    private static bool IsDescendantOf(DependencyObject? element, DependencyObject ancestor)
    {
        var current = element;
        while (current is not null)
        {
            if (ReferenceEquals(current, ancestor))
            {
                return true;
            }
            current = VisualTreeHelper.GetParent(current);
        }
        return false;
    }

    private void FocusSearchInput()
    {
        _historyStore.FocusedZone = SearchFocusZone.SearchInput;
        SearchBox.Focus(FocusState.Programmatic);
    }

    private void SearchBox_GotFocus(object sender, RoutedEventArgs e)
    {
        if (TypeFilterPopup.IsOpen)
        {
            CloseTypeFilterPopup(restoreSearchFocus: false);
        }
        _isSearchBoxFocused = true;
        UpdateSearchBoxIndicator();
        _historyStore.FocusedZone = SearchFocusZone.SearchInput;
        UpdateSearchCaretState();
    }

    private void SearchBox_LostFocus(object sender, RoutedEventArgs e)
    {
        var hadDeferredQuery = _searchImeGuard.OnCompositionEnded();
        _searchImeGuard.Reset();
        _isSearchBoxFocused = false;
        UpdateSearchBoxIndicator();
        UpdateSearchCaretState();
        if (hadDeferredQuery && !_suppressSearchTextChanged)
        {
            _historyStore.UpdateSearchText(SearchBox.Text);
        }
    }

    private void SearchBox_TextCompositionStarted(TextBox sender, TextCompositionStartedEventArgs args)
    {
        _searchImeGuard.OnCompositionStarted();
        UpdateSearchCaretState();
    }

    private void SearchBox_TextCompositionEnded(TextBox sender, TextCompositionEndedEventArgs args)
    {
        var hadDeferredQuery = _searchImeGuard.OnCompositionEnded();
        UpdateSearchCaretState();
        if (hadDeferredQuery && !_suppressSearchTextChanged)
        {
            _historyStore.UpdateSearchText(SearchBox.Text);
        }
    }

    private void SearchBox_TextChanged(object sender, TextChangedEventArgs e)
    {
        if (_suppressSearchTextChanged)
        {
            return;
        }
        UpdateSearchCaretState();
        if (_searchImeGuard.ShouldSubmitOnTextChanged())
        {
            _historyStore.UpdateSearchText(SearchBox.Text);
        }
    }

    private void SearchBox_SelectionChanged(object sender, RoutedEventArgs e)
    {
        UpdateSearchCaretState();
    }

    private void UpdateSearchCaretState()
    {
        var text = SearchBox.Text ?? string.Empty;
        _historyStore.IsSearchCaretAtEnd = !_searchImeGuard.IsComposing
            && SearchBox.SelectionLength == 0
            && SearchBox.SelectionStart == text.Length;
    }

    private void RootGrid_PreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (_bubbleWindow is { IsWindowVisible: true })
        {
            e.Handled = true;
            if (e.Key == VirtualKey.Escape)
            {
                _bubbleWindow.HideBubble(restoreSearchFocus: true);
            }
            else
            {
                _bubbleWindow.RequestAttention();
            }
            return;
        }

        if (_isColorPickerOpen || _isDetailDialogOpen)
        {
            return;
        }

        if (_tagDragState.DraggingTagId is not null && e.Key == VirtualKey.Escape)
        {
            CancelActiveTagDrag();
            e.Handled = true;
            return;
        }

        if (_historyStore.IsEditingTag || _historyStore.EditingCardTitlePasteId.HasValue)
        {
            return;
        }

        if (_searchImeGuard.OnPreviewKeyDown(_isSearchBoxFocused, (int)e.Key, (int)e.OriginalKey))
        {
            return;
        }

        var isCtrl = IsModifierPressed(VirtualKey.Control);
        var isShift = IsModifierPressed(VirtualKey.Shift);
        var isAlt = IsModifierPressed(VirtualKey.Menu);
        var isWin = IsModifierPressed(VirtualKey.LeftWindows) || IsModifierPressed(VirtualKey.RightWindows);

        if (e.Key == VirtualKey.Control)
        {
            _historyStore.ShowTop9Badges = true;
            return;
        }

        // User-configured HideWindow shortcut takes precedence over fixed Search Window shortcuts
        // (e.g. Ctrl+1..9 or Ctrl+Y) so both Search and Main windows behave consistently.
        var hideBinding = _shortcutsStore.Binding(ShortcutAction.HideWindow);
        if (hideBinding is not null
            && WindowsShortcutKeyMapper.MatchesKeyDown(
                hideBinding,
                (uint)e.Key,
                isCtrl,
                isAlt,
                isShift,
                isWin,
                _shortcutsStore.KeyCatalog))
        {
            _shell.HandleGlobalShortcutAction(ShortcutAction.HideWindow, 0);
            e.Handled = true;
            return;
        }

        // Ctrl+1..9 quick paste
        if (isCtrl && !isAlt && !isShift && e.Key is >= VirtualKey.Number1 and <= VirtualKey.Number9)
        {
            var oneBased = (int)(e.Key - VirtualKey.Number1) + 1;
            if (_historyStore.GetTop9Item(oneBased) is PasteCardViewModel card)
            {
                _historyStore.SelectById(card.Id);
                TriggerPaste(card.Id, PasteWriteMode.Default);
                e.Handled = true;
            }
            return;
        }

        // Ctrl+Y opens detail dialog for selected card
        if (isCtrl && !isAlt && !isShift && e.Key == VirtualKey.Y)
        {
            if (_historyStore.SelectedPasteId is long pasteId)
            {
                _ = HandleOpenDetailAsync(pasteId);
                e.Handled = true;
            }
            return;
        }

        if (e.Key == VirtualKey.Escape)
        {
            if (_historyStore.IsTypeMenuOpen)
            {
                CloseTypeFilterPopup(restoreSearchFocus: true);
                e.Handled = true;
                return;
            }

            // If HideWindow is unassigned or mapped to Escape, bare Esc hides the Search Window.
            if (hideBinding is null
                || hideBinding.Keys.Length == 0
                || WindowsShortcutKeyMapper.IsBareEscapeBinding(hideBinding))
            {
                HidePanel(restorePreviousFocus: true);
                e.Handled = true;
                return;
            }
        }

        var keyCode = MapKeyCode(e.Key);
        var stroke = new SearchKeyStroke(
            Key: keyCode,
            IsCtrlPressed: isCtrl,
            IsShiftPressed: isShift,
            IsAltPressed: isAlt);

        var keyState = new SearchKeyState(
            Zone: _historyStore.FocusedZone,
            IsSearchCaretAtEnd: _historyStore.IsSearchCaretAtEnd,
            IsSearchEmpty: string.IsNullOrEmpty(SearchBox.Text),
            IsTypeMenuOpen: _historyStore.IsTypeMenuOpen,
            IsRightToLeft: _localeStore.IsRightToLeft,
            IsComposing: _searchImeGuard.IsComposing);

        var action = SearchWindowKeyRouter.Resolve(SearchKeyPhase.Preview, keyState, stroke);
        // When the card strip ScrollViewer owns focus, handle list navigation/paste in Preview
        // so ScrollViewer.OnKeyDown cannot swallow Left/Right/Up before RootGrid_KeyDown runs.
        if (action is null && keyState.Zone == SearchFocusZone.PasteList)
        {
            action = SearchWindowKeyRouter.Resolve(SearchKeyPhase.Bubble, keyState, stroke);
        }
        if (action is SearchWindowKeyAction resolved)
        {
            HandleKeyAction(resolved);
            e.Handled = true;
        }
    }

    private void RootGrid_KeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Handled
            || _isColorPickerOpen
            || _isDetailDialogOpen
            || _historyStore.IsEditingTag
            || _historyStore.EditingCardTitlePasteId.HasValue
            || _searchImeGuard.ShouldSuppressBubbleKeyDown())
        {
            return;
        }

        var keyCode = MapKeyCode(e.Key);
        var stroke = new SearchKeyStroke(
            Key: keyCode,
            IsCtrlPressed: IsModifierPressed(VirtualKey.Control),
            IsShiftPressed: IsModifierPressed(VirtualKey.Shift),
            IsAltPressed: IsModifierPressed(VirtualKey.Menu));

        var keyState = new SearchKeyState(
            Zone: _historyStore.FocusedZone,
            IsSearchCaretAtEnd: _historyStore.IsSearchCaretAtEnd,
            IsSearchEmpty: string.IsNullOrEmpty(SearchBox.Text),
            IsTypeMenuOpen: _historyStore.IsTypeMenuOpen,
            IsRightToLeft: _localeStore.IsRightToLeft,
            IsComposing: _searchImeGuard.IsComposing);

        var action = SearchWindowKeyRouter.Resolve(SearchKeyPhase.Bubble, keyState, stroke);
        if (action is SearchWindowKeyAction resolved)
        {
            HandleKeyAction(resolved);
            e.Handled = true;
        }
    }

    private void RootGrid_PreviewKeyUp(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Control)
        {
            _historyStore.ShowTop9Badges = false;
        }
    }

    private void HandleKeyAction(SearchWindowKeyAction action)
    {
        switch (action)
        {
            case SearchWindowKeyAction.Paste:
                if (_historyStore.HasCurrentGenerationResults)
                {
                    var selectedIds = _historyStore.SelectedPasteIds;
                    if (selectedIds.Count > 0)
                    {
                        TriggerSequentialPaste(selectedIds.ToArray(), PasteWriteMode.Default);
                    }
                }
                break;

            case SearchWindowKeyAction.SelectPrev:
                _historyStore.MoveSelection(-1);
                break;

            case SearchWindowKeyAction.SelectNext:
                _historyStore.MoveSelection(+1);
                break;

            case SearchWindowKeyAction.FocusSearchInput:
                if (TypeFilterPopup.IsOpen)
                {
                    CloseTypeFilterPopup(restoreSearchFocus: false);
                }
                FocusSearchInput();
                break;

            case SearchWindowKeyAction.FocusTypeFilter:
                _historyStore.FocusedZone = SearchFocusZone.TypeFilter;
                CardStripScrollViewer.Focus(FocusState.Programmatic);
                break;

            case SearchWindowKeyAction.FocusTagBar:
                if (TypeFilterPopup.IsOpen)
                {
                    CloseTypeFilterPopup(restoreSearchFocus: false);
                }
                _historyStore.HighlightedTagIndex = 0;
                _historyStore.FocusedZone = SearchFocusZone.TagBar;
                CardStripScrollViewer.Focus(FocusState.Programmatic);
                break;

            case SearchWindowKeyAction.FocusTagBarEnd:
                if (TypeFilterPopup.IsOpen)
                {
                    CloseTypeFilterPopup(restoreSearchFocus: false);
                }
                _historyStore.HighlightedTagIndex = _historyStore.Tags.Count;
                _historyStore.FocusedZone = SearchFocusZone.TagBar;
                CardStripScrollViewer.Focus(FocusState.Programmatic);
                break;

            case SearchWindowKeyAction.FocusSettings:
                if (TypeFilterPopup.IsOpen)
                {
                    CloseTypeFilterPopup(restoreSearchFocus: false);
                }
                _historyStore.FocusedZone = SearchFocusZone.Settings;
                CardStripScrollViewer.Focus(FocusState.Programmatic);
                break;

            case SearchWindowKeyAction.FocusPasteList:
                if (TypeFilterPopup.IsOpen)
                {
                    CloseTypeFilterPopup(restoreSearchFocus: false);
                }
                _historyStore.FocusedZone = SearchFocusZone.PasteList;
                CardStripScrollViewer.Focus(FocusState.Programmatic);
                break;

            case SearchWindowKeyAction.OpenTypeMenu:
                OpenTypeFilterPopup(resetHighlight: true);
                break;

            case SearchWindowKeyAction.HighlightPrevType:
                _historyStore.HighlightedTypeIndex = Math.Max(0, _historyStore.HighlightedTypeIndex - 1);
                if (TypeFilterPopup.IsOpen)
                {
                    UpdateTypeFilterHighlightVisuals();
                }
                else
                {
                    OpenTypeFilterPopup(resetHighlight: false);
                }
                break;

            case SearchWindowKeyAction.HighlightNextType:
                _historyStore.HighlightedTypeIndex = Math.Min(
                    SearchWindowMetrics.FilterTypeChoices.Length - 1,
                    _historyStore.HighlightedTypeIndex + 1);
                if (TypeFilterPopup.IsOpen)
                {
                    UpdateTypeFilterHighlightVisuals();
                }
                else
                {
                    OpenTypeFilterPopup(resetHighlight: false);
                }
                break;

            case SearchWindowKeyAction.ConfirmType:
                SelectTypeFilterChoice(SearchWindowMetrics.FilterTypeChoices[_historyStore.HighlightedTypeIndex]);
                break;

            case SearchWindowKeyAction.HighlightPrevTag:
                if (_historyStore.HighlightedTagIndex <= 0)
                {
                    _historyStore.FocusedZone = SearchFocusZone.TypeFilter;
                }
                else
                {
                    _historyStore.HighlightedTagIndex--;
                }
                break;

            case SearchWindowKeyAction.HighlightNextTag:
                if (_historyStore.HighlightedTagIndex >= _historyStore.Tags.Count)
                {
                    _historyStore.FocusedZone = SearchFocusZone.Settings;
                }
                else
                {
                    _historyStore.HighlightedTagIndex++;
                }
                break;

            case SearchWindowKeyAction.ActivateTag:
                if (_historyStore.HighlightedTagIndex < _historyStore.Tags.Count)
                {
                    _historyStore.ToggleTagFilter(_historyStore.Tags[_historyStore.HighlightedTagIndex].Id);
                }
                else
                {
                    _historyStore.BeginDraftNewTag(_localeStore.T("unnamed"));
                }
                break;

            case SearchWindowKeyAction.OpenSettings:
                OpenSettingsPlaceholder();
                break;

            case SearchWindowKeyAction.Consume:
                break;
        }
    }

    private static bool IsModifierPressed(VirtualKey key)
    {
        var state = InputKeyboardSource.GetKeyStateForCurrentThread(key);
        return (state & CoreVirtualKeyStates.Down) == CoreVirtualKeyStates.Down;
    }

    private static SearchKeyCode MapKeyCode(VirtualKey key) => key switch
    {
        VirtualKey.Tab => SearchKeyCode.Tab,
        VirtualKey.Enter => SearchKeyCode.Enter,
        VirtualKey.Space => SearchKeyCode.Space,
        VirtualKey.Left => SearchKeyCode.Left,
        VirtualKey.Right => SearchKeyCode.Right,
        VirtualKey.Up => SearchKeyCode.Up,
        VirtualKey.Down => SearchKeyCode.Down,
        VirtualKey.N => SearchKeyCode.LetterN,
        VirtualKey.P => SearchKeyCode.LetterP,
        VirtualKey.Escape => SearchKeyCode.Escape,
        _ => SearchKeyCode.Other,
    };
}
