using System.Text;
using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Automation.Peers;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Shapes;
using Windows.System;

namespace CrossPaste.Windows;

public sealed partial class MainWindow
{
    private string? _lastTagBarSignature;
    private Action? _commitActiveInlineTagEdit;

    // Tag bar 200 ms press-and-hold drag reorder state (1:1 with Kotlin SearchTagsView.kt)
    private readonly TagDragReorderState _tagDragState = new();

    private readonly Dictionary<long, Border> _tagChipWrappersById = new();
    private readonly Dictionary<long, Border> _tagChipInnersById = new();
    private long? _tagPressCandidateId;
    private uint _tagPressPointerId;
    private Pointer? _tagPressPointer;
    private double _tagPressStartX;
    private double _tagLastPointerX;
    private Microsoft.UI.Dispatching.DispatcherQueueTimer? _tagLongPressTimer;
    private bool _suppressNextTagTap;
    private Brush? _tagDragSavedChipBackground;

    private void RebuildTagBar(bool forceRebuild = false)
    {
        // Never tear down the tag bar while an active press-and-hold drag is holding pointer capture.
        if (_tagDragState.DraggingTagId is not null)
        {
            return;
        }

        var tags = _historyStore.Tags;
        _tagDragState.SyncFromSource(tags);
        var isTagBarFocused = _historyStore.FocusedZone == SearchFocusZone.TagBar;
        var localeSnap = _localeStore.Snapshot;

        var sigBuilder = new StringBuilder(128);
        sigBuilder.Append(_palette.IsDark ? 'D' : 'L')
            .Append('|').Append(localeSnap.Locale)
            .Append('|').Append(localeSnap.Revision)
            .Append('|').Append(_historyStore.SelectedTagId?.ToString() ?? "-")
            .Append('|').Append(isTagBarFocused ? _historyStore.HighlightedTagIndex.ToString() : "-")
            .Append('|').Append(_historyStore.EditingTagId?.ToString() ?? "-")
            .Append('|').Append(_historyStore.DraftNewTag is DraftNewTag d ? $"{d.Name}:{d.Color}" : "-");
        for (var i = 0; i < tags.Count; i++)
        {
            var t = tags[i];
            sigBuilder.Append(';').Append(t.Id).Append(':').Append(t.Color).Append(':').Append(t.Name);
        }

        var nextSig = sigBuilder.ToString();
        if (!forceRebuild && string.Equals(_lastTagBarSignature, nextSig, StringComparison.Ordinal))
        {
            return;
        }
        _lastTagBarSignature = nextSig;

        _commitActiveInlineTagEdit = null;
        _tagChipWrappersById.Clear();
        _tagChipInnersById.Clear();
        TagBarPanel.Children.Clear();

        for (var i = 0; i < tags.Count; i++)
        {
            var tag = tags[i];
            var isSelected = _historyStore.SelectedTagId == tag.Id;
            var isKeyboardHighlighted = isTagBarFocused && _historyStore.HighlightedTagIndex == i;
            var chipPalette = TagChipPalette.Resolve(tag.Color, _palette.IsDark, _palette.Scheme.Surface);

            if (_historyStore.EditingTagId == tag.Id)
            {
                TagBarPanel.Children.Add(BuildInlineTagEditor(tag.Name, chipPalette, onCommit: name =>
                {
                    _ = _historyStore.RenameTagAsync(tag.Id, name);
                }, onCancel: () =>
                {
                    _historyStore.EditingTagId = null;
                }));
                continue;
            }

            TagBarPanel.Children.Add(BuildTagChip(tag, chipPalette, isSelected, isKeyboardHighlighted));
        }

        if (_historyStore.DraftNewTag is DraftNewTag draft)
        {
            var draftPalette = TagChipPalette.Resolve(draft.Color, _palette.IsDark, _palette.Scheme.Surface);
            TagBarPanel.Children.Add(BuildInlineTagEditor(draft.Name, draftPalette, onCommit: name =>
            {
                _ = _historyStore.CommitDraftNewTagAsync(name);
            }, onCancel: () =>
            {
                _historyStore.CancelDraftNewTag();
            }));
        }

        // Trailing '+' pill button (height = 32, minWidth = 44, matching Kotlin AddTagChip)
        var isAddHighlighted = isTagBarFocused && _historyStore.HighlightedTagIndex == tags.Count;
        var addRing = new Border
        {
            CornerRadius = new CornerRadius(16),
            BorderThickness = new Thickness(1.5),
            BorderBrush = isAddHighlighted
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary)
                : new SolidColorBrush(Colors.Transparent),
            Child = BuildAddTagButton(),
        };
        TagBarPanel.Children.Add(addRing);
    }

    private UIElement BuildTagChip(
        PasteTagViewModel tag,
        TagChipPalette chipPalette,
        bool isSelected,
        bool isKeyboardHighlighted)
    {
        var edge = isSelected ? TagChipEdge.Selected : TagChipEdge.Rest;
        var fontUri = _settingsStore.Snapshot.Font;
        var accentBrush = ThemeBrushHelper.BrushFromArgb(chipPalette.AccentArgb);
        var dot = new Ellipse
        {
            Width = 8,
            Height = 8,
            Fill = accentBrush,
            VerticalAlignment = VerticalAlignment.Center,
        };
        var label = new TextBlock
        {
            Text = tag.Name,
            FontSize = 12,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(chipPalette.ContentArgb),
            VerticalAlignment = VerticalAlignment.Center,
            MaxWidth = 140,
            TextTrimming = TextTrimming.CharacterEllipsis,
        };
        ThemeBrushHelper.ApplyFontFamily(label, fontUri);

        var content = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 6,
            VerticalAlignment = VerticalAlignment.Center,
        };
        content.Children.Add(dot);
        content.Children.Add(label);

        var lip = new Border
        {
            Height = SearchWindowMetrics.TagChipHeight,
            CornerRadius = new CornerRadius(SearchWindowMetrics.TagChipHeight / 2.0),
            Background = accentBrush,
            Margin = new Thickness(0, 1, 0, -1),
            Opacity = TagChipPalette.LipDepth(edge) > 0 ? 1.0 : 0.0,
            IsHitTestVisible = false,
        };

        var chip = new Border
        {
            Height = SearchWindowMetrics.TagChipHeight,
            CornerRadius = new CornerRadius(SearchWindowMetrics.TagChipHeight / 2.0),
            Padding = new Thickness(12, 0, 12, 0),
            Background = ThemeBrushHelper.BrushFromArgb(isSelected ? chipPalette.SelectedContainerArgb : chipPalette.ContainerArgb),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(chipPalette.BorderArgb(edge)),
            BorderThickness = new Thickness(TagChipPalette.BorderWidth(edge)),
            Child = content,
        };

        var pillHost = new Grid
        {
            Margin = new Thickness(0, 0, 0, 1),
            Children = { lip, chip },
        };

        var capturedId = tag.Id;
        chip.PointerEntered += (_, _) =>
        {
            if (isSelected || _tagDragState.IsDragging(capturedId))
            {
                return;
            }
            chip.BorderBrush = ThemeBrushHelper.BrushFromArgb(chipPalette.BorderArgb(TagChipEdge.Hovered));
            chip.BorderThickness = new Thickness(TagChipPalette.BorderWidth(TagChipEdge.Hovered));
            lip.Opacity = TagChipPalette.LipDepth(TagChipEdge.Hovered) > 0 ? 1.0 : 0.0;
        };
        chip.PointerExited += (_, _) =>
        {
            if (isSelected || _tagDragState.IsDragging(capturedId))
            {
                return;
            }
            chip.BorderBrush = ThemeBrushHelper.BrushFromArgb(chipPalette.BorderArgb(TagChipEdge.Rest));
            chip.BorderThickness = new Thickness(TagChipPalette.BorderWidth(TagChipEdge.Rest));
            lip.Opacity = TagChipPalette.LipDepth(TagChipEdge.Rest) > 0 ? 1.0 : 0.0;
        };
        chip.Tapped += (_, e) =>
        {
            e.Handled = true;
            if (_suppressNextTagTap)
            {
                _suppressNextTagTap = false;
                return;
            }
            _historyStore.ToggleTagFilter(capturedId);
        };
        chip.DoubleTapped += (_, e) =>
        {
            e.Handled = true;
            CancelActiveTagDrag();
            _historyStore.EditingTagId = capturedId;
        };

        chip.ContextFlyout = BuildTagContextFlyout(tag);

        var transform = new CompositeTransform();
        var wrapper = new Border
        {
            CornerRadius = new CornerRadius(18),
            BorderThickness = new Thickness(1.5),
            BorderBrush = isKeyboardHighlighted
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary)
                : new SolidColorBrush(Colors.Transparent),
            Padding = new Thickness(1),
            RenderTransformOrigin = new global::Windows.Foundation.Point(0.5, 0.5),
            RenderTransform = transform,
            Child = pillHost,
        };

        wrapper.PointerPressed += (sender, e) => OnTagChipPointerPressed(capturedId, wrapper, e);
        wrapper.PointerMoved += (sender, e) => OnTagChipPointerMoved(capturedId, wrapper, e);
        wrapper.PointerReleased += (sender, e) => OnTagChipPointerReleased(capturedId, wrapper, e);
        wrapper.PointerCanceled += (sender, e) => OnTagChipPointerCanceled(capturedId, wrapper);
        wrapper.PointerCaptureLost += (sender, e) => OnTagChipPointerCanceled(capturedId, wrapper);

        _tagChipWrappersById[capturedId] = wrapper;
        _tagChipInnersById[capturedId] = chip;
        return wrapper;
    }

    private void OnTagChipPointerPressed(long tagId, Border wrapper, PointerRoutedEventArgs e)
    {
        if (_historyStore.IsEditingTag)
        {
            return;
        }

        var point = e.GetCurrentPoint(TagBarPanel);
        if (!point.Properties.IsLeftButtonPressed)
        {
            return;
        }

        CancelTagLongPressTimer();
        _suppressNextTagTap = false;
        _tagPressCandidateId = tagId;
        _tagPressPointerId = e.Pointer.PointerId;
        _tagPressPointer = e.Pointer;
        _tagPressStartX = point.Position.X;
        _tagLastPointerX = point.Position.X;

        var timer = DispatcherQueue.CreateTimer();
        timer.Interval = TimeSpan.FromMilliseconds(TagDragReorderState.LongPressTimeoutMs);
        timer.IsRepeating = false;
        timer.Tick += (_, _) =>
        {
            CancelTagLongPressTimer();
            BeginTagDragIfStillPressed(tagId, wrapper);
        };
        _tagLongPressTimer = timer;
        timer.Start();
    }

    private void BeginTagDragIfStillPressed(long tagId, Border wrapper)
    {
        if (_tagPressCandidateId != tagId || _tagPressPointer is null || _historyStore.IsEditingTag)
        {
            return;
        }

        if (!Win32Interop.IsPrimaryMouseButtonDown())
        {
            ClearTagPressCandidate();
            return;
        }

        if (!_tagChipWrappersById.TryGetValue(tagId, out var currentWrapper) || !ReferenceEquals(currentWrapper, wrapper))
        {
            return;
        }

        _tagDragState.SyncFromSource(_historyStore.Tags);
        var initialDriftX = _tagLastPointerX - _tagPressStartX;
        _tagDragState.StartDrag(tagId, initialDriftX);
        _suppressNextTagTap = true;
        wrapper.CapturePointer(_tagPressPointer);

        // Apply 1:1 Kotlin tagDragVisuals: elevated Z-index, 1.05x lift scale, solid occluding background.
        Canvas.SetZIndex(wrapper, 10);
        if (wrapper.RenderTransform is CompositeTransform ct)
        {
            ct.TranslateX = _tagDragState.DragOffsetX;
            ct.ScaleX = TagDragReorderState.DragLiftScale;
            ct.ScaleY = TagDragReorderState.DragLiftScale;
        }
        if (_tagChipInnersById.TryGetValue(tagId, out var innerChip))
        {
            _tagDragSavedChipBackground = innerChip.Background;
            innerChip.Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHighest);
        }
        if (wrapper.Child is Grid dragPillHost && dragPillHost.Children.Count > 0 && dragPillHost.Children[0] is Border dragLip)
        {
            dragLip.Opacity = 0.0;
        }
    }

    private void OnTagChipPointerMoved(long tagId, Border wrapper, PointerRoutedEventArgs e)
    {
        if (e.Pointer.PointerId != _tagPressPointerId)
        {
            return;
        }

        var point = e.GetCurrentPoint(TagBarPanel);
        var currentX = point.Position.X;

        if (!_tagDragState.IsDragging(tagId))
        {
            if (_tagPressCandidateId == tagId)
            {
                // Motion during the 200 ms long-press wait does NOT cancel the gesture (matches Kotlin).
                _tagLastPointerX = currentX;
            }
            return;
        }

        e.Handled = true;
        var deltaX = currentX - _tagLastPointerX;
        _tagLastPointerX = currentX;

        var framesById = CaptureTagChipFrames(draggingId: tagId);
        if (_tagDragState.HandleDragMove(deltaX, framesById, out var fromIndex, out var toIndex))
        {
            if (fromIndex >= 0
                && toIndex >= 0
                && fromIndex < TagBarPanel.Children.Count
                && toIndex < TagBarPanel.Children.Count)
            {
                TagBarPanel.Children.Move((uint)fromIndex, (uint)toIndex);
                TagBarPanel.UpdateLayout();
            }
        }

        if (wrapper.RenderTransform is CompositeTransform ct)
        {
            ct.TranslateX = _tagDragState.DragOffsetX;
        }

        // Gentle horizontal edge auto-scroll when dragging inside an overflowing tag strip.
        var viewportPoint = e.GetCurrentPoint(TagBarScrollViewer).Position;
        var viewportWidth = TagBarScrollViewer.ViewportWidth;
        if (viewportWidth > 0 && TagBarScrollViewer.ScrollableWidth > 0)
        {
            const double edgeZone = 28.0;
            const double scrollStep = 14.0;
            if (viewportPoint.X < edgeZone && TagBarScrollViewer.HorizontalOffset > 0)
            {
                TagBarScrollViewer.ChangeView(Math.Max(0, TagBarScrollViewer.HorizontalOffset - scrollStep), null, null, disableAnimation: true);
            }
            else if (viewportPoint.X > viewportWidth - edgeZone && TagBarScrollViewer.HorizontalOffset < TagBarScrollViewer.ScrollableWidth)
            {
                TagBarScrollViewer.ChangeView(Math.Min(TagBarScrollViewer.ScrollableWidth, TagBarScrollViewer.HorizontalOffset + scrollStep), null, null, disableAnimation: true);
            }
        }
    }

    private void OnTagChipPointerReleased(long tagId, Border wrapper, PointerRoutedEventArgs e)
    {
        if (e.Pointer.PointerId != _tagPressPointerId)
        {
            return;
        }

        CancelTagLongPressTimer();
        var wasDragging = _tagDragState.IsDragging(tagId);
        ClearTagPressCandidate();

        if (!wasDragging)
        {
            return;
        }

        e.Handled = true;
        ResetDraggedChipVisuals(tagId, wrapper);
        // Finalize BEFORE ReleasePointerCapture: WinUI 3 raises PointerCaptureLost synchronously
        // inside ReleasePointerCapture, which would otherwise trigger CancelActiveTagDrag and
        // revert the completed reorder.
        var reorderedIds = _tagDragState.FinalizeDrag(_historyStore.Tags);
        wrapper.ReleasePointerCapture(e.Pointer);

        if (reorderedIds is not null)
        {
            _ = _historyStore.ReorderTagsAsync(reorderedIds);
        }
        else
        {
            RebuildTagBar(forceRebuild: true);
        }
    }

    private void OnTagChipPointerCanceled(long tagId, Border wrapper)
    {
        if (_tagPressCandidateId == tagId || _tagDragState.IsDragging(tagId))
        {
            CancelActiveTagDrag();
        }
    }

    private Dictionary<long, TagChipFrame> CaptureTagChipFrames(long draggingId)
    {
        var frames = new Dictionary<long, TagChipFrame>(_tagChipWrappersById.Count);
        foreach (var (id, chipWrapper) in _tagChipWrappersById)
        {
            try
            {
                var origin = chipWrapper.TransformToVisual(TagBarPanel).TransformPoint(new global::Windows.Foundation.Point(0, 0));
                var minX = origin.X;
                if (id == draggingId && chipWrapper.RenderTransform is CompositeTransform ct)
                {
                    // Remove the active visual translation so frames match the un-translated layout slot.
                    minX -= ct.TranslateX;
                }
                frames[id] = new TagChipFrame(minX, chipWrapper.ActualWidth);
            }
            catch
            {
                // Ignore if element is temporarily detached.
            }
        }
        return frames;
    }

    private void ResetDraggedChipVisuals(long tagId, Border wrapper)
    {
        Canvas.SetZIndex(wrapper, 0);
        if (wrapper.RenderTransform is CompositeTransform ct)
        {
            ct.TranslateX = 0;
            ct.ScaleX = 1.0;
            ct.ScaleY = 1.0;
        }
        if (_tagChipInnersById.TryGetValue(tagId, out var innerChip) && _tagDragSavedChipBackground is not null)
        {
            innerChip.Background = _tagDragSavedChipBackground;
        }
        if (wrapper.Child is Grid resetPillHost && resetPillHost.Children.Count > 0 && resetPillHost.Children[0] is Border resetLip)
        {
            resetLip.Opacity = _historyStore.SelectedTagId == tagId ? 1.0 : 0.0;
        }
        _tagDragSavedChipBackground = null;
    }

    private void CancelActiveTagDrag()
    {
        CancelTagLongPressTimer();
        var draggingId = _tagDragState.DraggingTagId;
        var pointer = _tagPressPointer;
        ClearTagPressCandidate();

        if (draggingId is long id)
        {
            if (_tagChipWrappersById.TryGetValue(id, out var wrapper))
            {
                ResetDraggedChipVisuals(id, wrapper);
                if (pointer is not null)
                {
                    try
                    {
                        wrapper.ReleasePointerCapture(pointer);
                    }
                    catch
                    {
                        // Ignore capture release errors during teardown.
                    }
                }
            }
            _tagDragState.CancelDrag(_historyStore.Tags);
            RebuildTagBar(forceRebuild: true);
        }
    }

    private void CancelTagLongPressTimer()
    {
        if (_tagLongPressTimer is not null)
        {
            _tagLongPressTimer.Stop();
            _tagLongPressTimer = null;
        }
    }

    private void ClearTagPressCandidate()
    {
        _tagPressCandidateId = null;
        _tagPressPointerId = 0;
        _tagPressPointer = null;
    }

    /// <summary>
    /// Builds a WYSIWYG tag right-click context menu matching macOS <c>TagChipInteractionNSView</c>:
    /// Rename, an inline horizontal row of 8 circular color swatches, a separator, and Delete.
    /// </summary>
    private Flyout BuildTagContextFlyout(PasteTagViewModel tag)
    {
        var capturedId = tag.Id;
        var fontUri = _settingsStore.Snapshot.Font;
        var transparent = new SolidColorBrush(Colors.Transparent);
        var hoverBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.06);
        var pressedBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.12);
        var textBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        var selectedRingBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface);
        var hoverRingBrush = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.45);
        var plainToggleButtonStyle = Application.Current.Resources["CrossPastePlainToggleButtonStyle"] as Style;

        var presenterStyle = new Style(typeof(FlyoutPresenter));
        presenterStyle.Setters.Add(new Setter(Control.PaddingProperty, new Thickness(4)));
        presenterStyle.Setters.Add(new Setter(FrameworkElement.MinWidthProperty, 0.0));
        presenterStyle.Setters.Add(new Setter(FrameworkElement.MinHeightProperty, 0.0));
        presenterStyle.Setters.Add(new Setter(Control.CornerRadiusProperty, new CornerRadius(8)));
        presenterStyle.Setters.Add(new Setter(Control.BackgroundProperty, ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHigh)));
        presenterStyle.Setters.Add(new Setter(Control.BorderBrushProperty, ThemeBrushHelper.BrushFromArgb(_palette.Ui.LightBorderColor)));
        presenterStyle.Setters.Add(new Setter(Control.BorderThicknessProperty, new Thickness(1)));

        var flyout = new Flyout
        {
            ShouldConstrainToRootBounds = false,
            FlyoutPresenterStyle = presenterStyle,
        };

        Button BuildActionRow(string labelText, Action onClick)
        {
            var label = new TextBlock
            {
                Text = labelText,
                FontSize = 13,
                Foreground = textBrush,
                VerticalAlignment = VerticalAlignment.Center,
            };
            ThemeBrushHelper.ApplyFontFamily(label, fontUri);

            var btn = new Button
            {
                Height = 32,
                MinHeight = 32,
                MinWidth = 0,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                HorizontalContentAlignment = HorizontalAlignment.Left,
                VerticalContentAlignment = VerticalAlignment.Center,
                Padding = new Thickness(10, 0, 10, 0),
                CornerRadius = new CornerRadius(4),
                BorderThickness = new Thickness(0),
                Background = transparent,
                BorderBrush = transparent,
                Foreground = textBrush,
                Content = label,
            };
            btn.Resources["ButtonBackground"] = transparent;
            btn.Resources["ButtonBackgroundPointerOver"] = hoverBrush;
            btn.Resources["ButtonBackgroundPressed"] = pressedBrush;
            btn.Resources["ButtonBorderBrush"] = transparent;
            btn.Resources["ButtonBorderBrushPointerOver"] = transparent;
            btn.Resources["ButtonBorderBrushPressed"] = transparent;
            btn.Resources["ButtonForeground"] = textBrush;
            btn.Resources["ButtonForegroundPointerOver"] = textBrush;
            btn.Resources["ButtonForegroundPressed"] = textBrush;
            AutomationProperties.SetName(btn, labelText);
            btn.Click += (_, _) =>
            {
                flyout.Hide();
                onClick();
            };
            return btn;
        }

        var swatchRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 6,
            Padding = new Thickness(10, 6, 10, 6),
            VerticalAlignment = VerticalAlignment.Center,
        };

        for (var c = 0; c < SearchWindowMetrics.DefaultTagColors.Length; c++)
        {
            var swatchArgb = SearchWindowMetrics.DefaultTagColors[c];
            var isSelectedColor = tag.Color == swatchArgb;

            var ring = new Border
            {
                Width = 22,
                Height = 22,
                CornerRadius = new CornerRadius(11),
                BorderThickness = new Thickness(isSelectedColor ? 1.8 : 1.2),
                BorderBrush = isSelectedColor ? selectedRingBrush : transparent,
                Background = transparent,
                Child = new Ellipse
                {
                    Width = 15,
                    Height = 15,
                    Fill = ThemeBrushHelper.BrushFromArgb(unchecked((uint)swatchArgb)),
                    HorizontalAlignment = HorizontalAlignment.Center,
                    VerticalAlignment = VerticalAlignment.Center,
                },
            };

            var swatchBtn = new ToggleButton
            {
                Style = plainToggleButtonStyle,
                Width = 22,
                Height = 22,
                CornerRadius = new CornerRadius(11),
                IsChecked = isSelectedColor,
                Content = ring,
            };
            AutomationProperties.SetName(swatchBtn, ColorFormatting.ToHexString(unchecked((int)swatchArgb)));

            if (!isSelectedColor)
            {
                swatchBtn.PointerEntered += (_, _) => ring.BorderBrush = hoverRingBrush;
                swatchBtn.PointerExited += (_, _) => ring.BorderBrush = transparent;
            }

            swatchBtn.Click += (_, _) =>
            {
                swatchBtn.IsChecked = true;
                flyout.Hide();
                _ = _historyStore.UpdateTagColorAsync(capturedId, swatchArgb);
            };
            swatchRow.Children.Add(swatchBtn);
        }

        var separator = new Border
        {
            Height = 1,
            Margin = new Thickness(6, 4, 6, 4),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OutlineVariant, 0.45),
        };

        var menuRoot = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 0,
            XYFocusKeyboardNavigation = XYFocusKeyboardNavigationMode.Enabled,
            RequestedTheme = _palette.IsDark ? ElementTheme.Dark : ElementTheme.Light,
            FlowDirection = _localeStore.IsRightToLeft ? FlowDirection.RightToLeft : FlowDirection.LeftToRight,
        };
        menuRoot.Children.Add(BuildActionRow(_localeStore.T("rename"), () => _historyStore.EditingTagId = capturedId));
        menuRoot.Children.Add(swatchRow);
        menuRoot.Children.Add(separator);
        menuRoot.Children.Add(BuildActionRow(_localeStore.T("delete"), () => _ = _historyStore.DeleteTagAsync(capturedId)));

        flyout.Content = menuRoot;
        return flyout;
    }

    private UIElement BuildInlineTagEditor(
        string initialText,
        TagChipPalette chipPalette,
        Action<string> onCommit,
        Action onCancel)
    {
        var committed = false;
        var inlineTagTextBoxStyle = Application.Current.Resources["CrossPasteInlineTagTextBoxStyle"] as Style;
        var plainButtonStyle = Application.Current.Resources["CrossPastePlainButtonStyle"] as Style;
        var contentBrush = ThemeBrushHelper.BrushFromArgb(chipPalette.ContentArgb);
        var accentBrush = ThemeBrushHelper.BrushFromArgb(chipPalette.AccentArgb);

        var dot = new Ellipse
        {
            Width = 8,
            Height = 8,
            Fill = accentBrush,
            VerticalAlignment = VerticalAlignment.Center,
        };

        var fontUri = _settingsStore.Snapshot.Font;
        var measureText = new TextBlock
        {
            Text = string.IsNullOrEmpty(initialText) ? " " : initialText,
            FontSize = 12,
            FontWeight = FontWeights.SemiBold,
            MaxLines = 1,
            Padding = new Thickness(0, 0, 6, 0),
            Opacity = 0,
            IsHitTestVisible = false,
            VerticalAlignment = VerticalAlignment.Center,
        };
        ThemeBrushHelper.ApplyFontFamily(measureText, fontUri);
        AutomationProperties.SetAccessibilityView(measureText, AccessibilityView.Raw);

        var box = new TextBox
        {
            Style = inlineTagTextBoxStyle,
            Text = initialText,
            FontSize = 12,
            FontWeight = FontWeights.SemiBold,
            Foreground = contentBrush,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Center,
            VerticalContentAlignment = VerticalAlignment.Center,
            Padding = new Thickness(0),
            Margin = new Thickness(0),
            AcceptsReturn = false,
            TextWrapping = TextWrapping.NoWrap,
        };
        ThemeBrushHelper.ApplyFontFamily(box, fontUri);
        box.TextChanged += (_, _) =>
        {
            measureText.Text = string.IsNullOrEmpty(box.Text) ? " " : box.Text;
        };

        var inputHost = new Grid
        {
            MinWidth = 24,
            MaxWidth = 150,
            VerticalAlignment = VerticalAlignment.Center,
        };
        inputHost.Children.Add(measureText);
        inputHost.Children.Add(box);

        Action? commitAction = null;
        void Finish(bool save)
        {
            if (committed)
            {
                return;
            }
            committed = true;
            if (ReferenceEquals(_commitActiveInlineTagEdit, commitAction))
            {
                _commitActiveInlineTagEdit = null;
            }
            if (save)
            {
                onCommit(box.Text);
            }
            else
            {
                onCancel();
            }
        }
        commitAction = () => Finish(save: true);
        _commitActiveInlineTagEdit = commitAction;

        var closeBtn = new Button
        {
            Style = plainButtonStyle,
            Width = 16,
            Height = 16,
            VerticalAlignment = VerticalAlignment.Center,
            HorizontalAlignment = HorizontalAlignment.Center,
            IsTabStop = false,
            AllowFocusOnInteraction = false,
            Content = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Close,
                IconSize = 14,
                Foreground = ThemeBrushHelper.BrushFromArgb(chipPalette.CloseIconArgb),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        };
        AutomationProperties.SetName(closeBtn, "Done");
        ToolTipService.SetToolTip(closeBtn, "Done");
        closeBtn.Click += (_, _) => Finish(save: true);

        var contentGrid = new Grid
        {
            ColumnSpacing = 6,
            VerticalAlignment = VerticalAlignment.Center,
        };
        contentGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        contentGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        contentGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        Grid.SetColumn(dot, 0);
        Grid.SetColumn(inputHost, 1);
        Grid.SetColumn(closeBtn, 2);
        contentGrid.Children.Add(dot);
        contentGrid.Children.Add(inputHost);
        contentGrid.Children.Add(closeBtn);

        var lip = new Border
        {
            Height = SearchWindowMetrics.TagChipHeight,
            CornerRadius = new CornerRadius(SearchWindowMetrics.TagChipHeight / 2.0),
            Background = accentBrush,
            Margin = new Thickness(0, 1, 0, -1),
            IsHitTestVisible = false,
        };

        var pill = new Border
        {
            Height = SearchWindowMetrics.TagChipHeight,
            CornerRadius = new CornerRadius(SearchWindowMetrics.TagChipHeight / 2.0),
            Padding = new Thickness(12, 0, 8, 0),
            Background = ThemeBrushHelper.BrushFromArgb(chipPalette.ContainerArgb),
            BorderBrush = accentBrush,
            BorderThickness = new Thickness(TagChipPalette.BorderWidth(TagChipEdge.Selected)),
            Child = contentGrid,
        };

        var container = new Grid
        {
            VerticalAlignment = VerticalAlignment.Center,
            Margin = new Thickness(0, 0, 0, 1),
        };
        container.Children.Add(lip);
        container.Children.Add(pill);

        box.KeyDown += (_, e) =>
        {
            if (e.Key == VirtualKey.Enter)
            {
                e.Handled = true;
                Finish(save: true);
            }
            else if (e.Key == VirtualKey.Escape)
            {
                e.Handled = true;
                Finish(save: false);
            }
        };
        box.LostFocus += (_, _) => Finish(save: true);
        box.Loaded += (_, _) =>
        {
            container.StartBringIntoView();
            box.Focus(FocusState.Programmatic);
            box.SelectAll();
        };
        return container;
    }

    private Button BuildAddTagButton()
    {
        // 1:1 with Kotlin SearchTagsView.kt AddTagChip & macOS AddTagChipButton:
        // transparent idle capsule, zero border, Primary '+' icon, subtle hover tint.
        var transparent = new SolidColorBrush(Colors.Transparent);
        var btn = new Button
        {
            Height = SearchWindowMetrics.TagChipHeight,
            MinWidth = SearchWindowMetrics.TagAddChipMinWidth,
            Padding = new Thickness(12, 0, 12, 0),
            CornerRadius = new CornerRadius(SearchWindowMetrics.TagChipHeight / 2.0),
            Background = transparent,
            BorderBrush = transparent,
            BorderThickness = new Thickness(0),
            IsTabStop = false,
            Content = new CrossPasteIconView
            {
                Icon = CrossPasteIcon.Add,
                IconSize = 16,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
            }
        };
        btn.Resources["ButtonBackground"] = transparent;
        btn.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.08);
        btn.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.14);
        btn.Resources["ButtonBorderBrush"] = transparent;
        btn.Resources["ButtonBorderBrushPointerOver"] = transparent;
        btn.Resources["ButtonBorderBrushPressed"] = transparent;
        btn.Click += (_, _) => _historyStore.BeginDraftNewTag(_localeStore.T("unnamed"));
        return btn;
    }
}
