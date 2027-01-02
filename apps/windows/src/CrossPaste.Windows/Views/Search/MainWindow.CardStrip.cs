using System.Diagnostics;
using CrossPaste.Core;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Animation;
using Windows.UI.ViewManagement;

namespace CrossPaste.Windows;

public sealed partial class MainWindow
{
    private readonly Dictionary<long, PasteCardControl> _cardControlsById = new();

    private readonly List<long> _renderedCardIds = new();
    private readonly Stack<PasteCardControl> _recycledCardPool = new();
    private const int MaxRecycledCards = 8;
    private CardStripVirtualWindow _renderedVirtualWindow;
    private double _renderedVirtualCardSize;

    private readonly HorizontalWheelScrollTranslator _wheelScrollTranslator = new();
    private bool _isSmoothWheelAnimating;
    private double _smoothWheelTargetOffset;
    private double _smoothWheelLastAppliedOffset;
    private long _smoothWheelLastFrameTicks;

    private bool _renderedHasMoreSlot;

    private Grid? _loadingMoreSlot;
    private ProgressRing? _loadingMoreRing;
    private ulong _renderedGeneration;
    private int _lastScrolledSelectionToken;

    private Storyboard? _cardRemovalSlideStoryboard;

    private readonly List<PasteCardControl> _animatingSlideCards = new();

    private void RebuildCardStrip(bool forceRebind)
    {
        var metrics = new SearchWindowMetrics(EffectiveSearchWindowHeight);
        var items = _historyStore.Items;
        var showHasMoreSlot = items.Count > 0
            && _historyStore.HasMore
            && !_historyStore.IsAutoLoadMorePaused;

        var currentGeneration = _historyStore.DisplayedGeneration;
        var generationChanged = currentGeneration != _renderedGeneration;

        var nextIds = new List<long>(items.Count);
        for (var i = 0; i < items.Count; i++)
        {
            nextIds.Add(items[i].Id);
        }

        var adjustedScrollOffset = CardStripViewportAnchor.ComputeAdjustedScrollOffset(
            previousIds: _renderedCardIds,
            nextIds: nextIds,
            generationChanged: generationChanged,
            currentHorizontalOffset: CardStripScrollViewer.HorizontalOffset,
            cardSize: metrics.CardSize,
            spacing: SearchWindowMetrics.Padding);

        var removalSlideShifts = adjustedScrollOffset.HasValue
            ? null
            : CardStripViewportAnchor.ComputeRemovalSlideShifts(
                previousIds: _renderedCardIds,
                nextIds: nextIds,
                generationChanged: generationChanged,
                cardSize: metrics.CardSize,
                spacing: SearchWindowMetrics.Padding);

        // Update virtualized Canvas extent without instantiating off-screen cards.
        var totalWidth = CardStripVirtualWindow.ComputeContentWidth(
            items.Count,
            showHasMoreSlot,
            metrics.CardSize,
            SearchWindowMetrics.Padding);
        var totalHeight = metrics.CardSize + SearchWindowMetrics.Padding;
        if (CardStripVirtualWindow.ShouldUpdateDimension(CardStripPanel.Width, totalWidth))
        {
            CardStripPanel.Width = totalWidth;
        }
        if (CardStripVirtualWindow.ShouldUpdateDimension(CardStripPanel.Height, totalHeight))
        {
            CardStripPanel.Height = totalHeight;
        }

        _renderedCardIds.Clear();
        _renderedCardIds.AddRange(nextIds);
        _renderedHasMoreSlot = showHasMoreSlot;
        _renderedGeneration = currentGeneration;

        if (adjustedScrollOffset is double targetOffset)
        {
            StopSmoothWheelAnimation();
            if (targetOffset > CardStripScrollViewer.ScrollableWidth)
            {
                // Flush layout first when prepending while scrolled near the end so ScrollableWidth
                // includes the newly inserted extent before anchoring HorizontalOffset.
                CardStripScrollViewer.UpdateLayout();
            }
            CardStripScrollViewer.ChangeView(targetOffset, null, null, disableAnimation: true);
            if (targetOffset <= 0.5 && ToStartButton.Visibility != Visibility.Collapsed)
            {
                ToStartButton.Visibility = Visibility.Collapsed;
            }
        }

        var effectiveOffset = adjustedScrollOffset ?? CardStripScrollViewer.HorizontalOffset;
        SyncVirtualizedCardStrip(metrics, effectiveOffset, forceRebind);

        var viewportAnchored = adjustedScrollOffset.HasValue;
        var selectionScrollToken = _historyStore.SelectionScrollToken;
        if (!viewportAnchored && selectionScrollToken != _lastScrolledSelectionToken)
        {
            _lastScrolledSelectionToken = selectionScrollToken;
            EnsureSelectedCardVisible(metrics);
        }
        else if (viewportAnchored)
        {
            _lastScrolledSelectionToken = selectionScrollToken;
        }

        if (!viewportAnchored && removalSlideShifts is { Count: > 0 })
        {
            AnimateCardRemovalSlide(removalSlideShifts, metrics);
        }
        else if (viewportAnchored || generationChanged)
        {
            StopCardRemovalSlideAnimation();
        }

        if (_bubbleWindow is { IsWindowVisible: true })
        {
            SyncBubbleAnchor();
        }

        CardStripScrollbar.SyncFromScrollViewer(revealIfOffsetChanged: false);
        CheckAutoPagination(metrics);
    }

    private void SyncVirtualizedCardStrip(
        SearchWindowMetrics metrics,
        double horizontalOffset,
        bool forceRebind)
    {
        var items = _historyStore.Items;
        var showTop9 = _historyStore.ShowTop9Badges;
        var fontUri = _settingsStore.Snapshot.Font;
        var window = CardStripVirtualWindow.Calculate(
            itemCount: items.Count,
            horizontalOffset: horizontalOffset,
            viewportWidth: CardStripScrollViewer.ViewportWidth,
            cardSize: metrics.CardSize,
            spacing: SearchWindowMetrics.Padding);

        var neededIds = new HashSet<long>(window.Count);
        for (var i = window.StartIndex; i < window.EndIndexExclusive; i++)
        {
            neededIds.Add(items[i].Id);
        }

        // Preserve any card currently being inline-edited if it still exists in the list.
        long? preservedEditId = null;
        if (_historyStore.EditingCardTitlePasteId is long editId
            && _cardControlsById.TryGetValue(editId, out var editCard)
            && editCard.IsEditingTitle
            && _renderedCardIds.Contains(editId))
        {
            neededIds.Add(editId);
            preservedEditId = editId;
        }

        // Evict off-screen or deleted cards back into the bounded recycle pool so off-screen
        // ThemeShadow casters, GIFs, WebP timers, and Shimmer animations stay stopped.
        List<long>? evictIds = null;
        foreach (var existingId in _cardControlsById.Keys)
        {
            if (!neededIds.Contains(existingId))
            {
                evictIds ??= new List<long>();
                evictIds.Add(existingId);
            }
        }

        if (evictIds is not null)
        {
            foreach (var evictId in evictIds)
            {
                if (_cardControlsById.Remove(evictId, out var staleControl))
                {
                    var canRecycle = !staleControl.HasActiveTitleEditSession;
                    CardStripPanel.Children.Remove(staleControl);
                    staleControl.DetachFromStrip();
                    if (canRecycle && _recycledCardPool.Count < MaxRecycledCards)
                    {
                        _recycledCardPool.Push(staleControl);
                    }
                }
            }
        }

        // Materialize and position only cards inside the viewport window.
        for (var i = window.StartIndex; i < window.EndIndexExclusive; i++)
        {
            var item = items[i];
            var newlyMounted = false;
            if (!_cardControlsById.TryGetValue(item.Id, out var control))
            {
                if (_recycledCardPool.Count > 0)
                {
                    control = _recycledCardPool.Pop();
                }
                else
                {
                    control = new PasteCardControl(
                        item,
                        i,
                        metrics,
                        _palette,
                        _localeStore,
                        _historyStore.Tags,
                        _historyStore.ConnectedDevices,
                        _cardCallbacks,
                        fontUri: fontUri,
                        shadowReceiver: CardStripShadowReceiver);
                }
                _cardControlsById[item.Id] = control;
                CardStripPanel.Children.Add(control);
                newlyMounted = true;
            }

            Canvas.SetLeft(control, CardStripVirtualWindow.ComputeCardLeft(i, metrics.CardSize, SearchWindowMetrics.Padding));
            Canvas.SetTop(control, 0.0);

            control.BindData(
                item,
                i,
                metrics,
                _palette,
                _localeStore,
                _historyStore.Tags,
                _historyStore.ConnectedDevices,
                isSelected: _historyStore.IsCardSelected(item.Id),
                showTop9: showTop9,
                relativeTime: _historyStore.GetRelativeTimeLabel(item.Id),
                syncProgress: _historyStore.GetSyncProgress(item.Id),
                isDownloadingOriginal: _historyStore.IsDownloadingOriginal(item.Id),
                isPanelVisible: _isPanelVisible,
                fontUri: fontUri,
                forceRebind: forceRebind || newlyMounted);
        }

        if (preservedEditId is long activeEditId
            && !window.Contains(_renderedCardIds.IndexOf(activeEditId))
            && _cardControlsById.TryGetValue(activeEditId, out var preservedCard))
        {
            var editIdx = _renderedCardIds.IndexOf(activeEditId);
            if (editIdx >= 0)
            {
                Canvas.SetLeft(preservedCard, CardStripVirtualWindow.ComputeCardLeft(editIdx, metrics.CardSize, SearchWindowMetrics.Padding));
                Canvas.SetTop(preservedCard, 0.0);
            }
        }

        // Position trailing pagination spinner slot and keep ProgressRing idle while off-screen.
        if (_renderedHasMoreSlot)
        {
            EnsureLoadingMoreSlot(metrics);
            if (!CardStripPanel.Children.Contains(_loadingMoreSlot!))
            {
                CardStripPanel.Children.Add(_loadingMoreSlot!);
            }
            Canvas.SetLeft(
                _loadingMoreSlot!,
                CardStripVirtualWindow.ComputeCardLeft(items.Count, metrics.CardSize, SearchWindowMetrics.Padding));
            Canvas.SetTop(_loadingMoreSlot!, 0.0);
        }
        else if (_loadingMoreSlot is not null)
        {
            if (_loadingMoreRing is not null)
            {
                _loadingMoreRing.IsActive = false;
            }
            CardStripPanel.Children.Remove(_loadingMoreSlot);
        }

        _renderedVirtualWindow = window;
        _renderedVirtualCardSize = metrics.CardSize;
        UpdateLoadingMoreRingActivity(metrics);
    }

    private void UpdateLoadingMoreRingActivity(SearchWindowMetrics metrics)
    {
        if (_loadingMoreRing is null)
        {
            return;
        }
        if (!_isPanelVisible || !_renderedHasMoreSlot)
        {
            if (_loadingMoreRing.IsActive)
            {
                _loadingMoreRing.IsActive = false;
            }
            return;
        }
        var viewportWidth = CardStripScrollViewer.ViewportWidth;
        var stride = metrics.CardSize + SearchWindowMetrics.Padding;
        var remainingPx = CardStripScrollViewer.ScrollableWidth - CardStripScrollViewer.HorizontalOffset;
        var nearEnd = viewportWidth > 0 && remainingPx <= viewportWidth + stride;
        if (_loadingMoreRing.IsActive != nearEnd)
        {
            _loadingMoreRing.IsActive = nearEnd;
        }
    }

    private void StopCardRemovalSlideAnimation()
    {
        if (_cardRemovalSlideStoryboard is not null)
        {
            var sb = _cardRemovalSlideStoryboard;
            _cardRemovalSlideStoryboard = null;
            sb.Stop();
        }
        foreach (var card in _animatingSlideCards)
        {
            if (card.RenderTransform is TranslateTransform tt)
            {
                tt.X = 0;
            }
            card.RenderTransform = null;
        }
        _animatingSlideCards.Clear();
    }

    private void AnimateCardRemovalSlide(
        Dictionary<long, double> slideShiftsById,
        SearchWindowMetrics metrics)
    {
        StopCardRemovalSlideAnimation();
        if (slideShiftsById.Count == 0 || !new UISettings().AnimationsEnabled)
        {
            return;
        }

        var stride = Math.Max(1.0, metrics.CardSize + SearchWindowMetrics.Padding);
        var viewportLeft = CardStripScrollViewer.HorizontalOffset;
        var viewportWidth = CardStripScrollViewer.ViewportWidth;
        var minVisibleIdx = viewportWidth > 0
            ? Math.Max(0, (int)Math.Floor(viewportLeft / stride) - 1)
            : 0;
        var maxVisibleIdx = viewportWidth > 0
            ? Math.Min(_renderedCardIds.Count - 1, (int)Math.Ceiling((viewportLeft + viewportWidth) / stride) + 2)
            : Math.Min(_renderedCardIds.Count - 1, 12);

        var storyboard = new Storyboard();
        var duration = new Duration(TimeSpan.FromMilliseconds(220));
        var animatedAny = false;

        for (var idx = minVisibleIdx; idx <= maxVisibleIdx; idx++)
        {
            var id = _renderedCardIds[idx];
            if (!slideShiftsById.TryGetValue(id, out var startOffsetX) || Math.Abs(startOffsetX) < 0.5)
            {
                continue;
            }
            if (!_cardControlsById.TryGetValue(id, out var control))
            {
                continue;
            }

            var transform = new TranslateTransform { X = startOffsetX };
            control.RenderTransform = transform;
            _animatingSlideCards.Add(control);

            var anim = new DoubleAnimation
            {
                From = startOffsetX,
                To = 0.0,
                Duration = duration,
                EasingFunction = new CubicEase { EasingMode = EasingMode.EaseOut },
                EnableDependentAnimation = true,
            };
            Storyboard.SetTarget(anim, transform);
            Storyboard.SetTargetProperty(anim, "X");
            storyboard.Children.Add(anim);
            animatedAny = true;
        }

        if (!animatedAny)
        {
            _animatingSlideCards.Clear();
            return;
        }

        storyboard.Completed += (_, _) =>
        {
            if (ReferenceEquals(_cardRemovalSlideStoryboard, storyboard))
            {
                StopCardRemovalSlideAnimation();
            }
        };
        _cardRemovalSlideStoryboard = storyboard;
        storyboard.Begin();
    }

    private void EnsureLoadingMoreSlot(SearchWindowMetrics metrics)
    {
        if (_loadingMoreSlot is null || _loadingMoreRing is null)
        {
            _loadingMoreRing = new ProgressRing
            {
                IsActive = false,
                Width = 32,
                Height = 32,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnBackground, 0.50),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            };
            _loadingMoreSlot = new Grid
            {
                Width = metrics.CardSize,
                Height = metrics.CardSize,
                Children = { _loadingMoreRing },
            };
        }
        else
        {
            _loadingMoreSlot.Width = metrics.CardSize;
            _loadingMoreSlot.Height = metrics.CardSize;
            _loadingMoreRing.Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnBackground, 0.50);
        }
    }

    private void CheckAutoPagination(SearchWindowMetrics metrics)
    {
        if (!_historyStore.HasMore || _historyStore.IsLoadingMore || _historyStore.IsAutoLoadMorePaused)
        {
            return;
        }
        var viewportWidth = CardStripScrollViewer.ViewportWidth;
        var contentWidth = CardStripVirtualWindow.ComputeContentWidth(
            _historyStore.Items.Count,
            _renderedHasMoreSlot,
            metrics.CardSize,
            SearchWindowMetrics.Padding);
        if (CardStripVirtualWindow.ShouldTriggerPagination(
            horizontalOffset: CardStripScrollViewer.HorizontalOffset,
            viewportWidth: viewportWidth,
            contentWidth: contentWidth,
            hasMore: _historyStore.HasMore))
        {
            _ = _historyStore.LoadMoreAsync(allowRetryFailedCursor: false);
        }
    }

    private void EnsureSelectedCardVisible(SearchWindowMetrics metrics)
    {
        if (_historyStore.PrimaryScrollTargetPasteId is not long selectedId)
        {
            return;
        }

        var idx = _renderedCardIds.IndexOf(selectedId);
        if (idx < 0)
        {
            return;
        }

        var stride = metrics.CardSize + SearchWindowMetrics.Padding;
        var cardLeft = SearchWindowMetrics.Padding + idx * stride;
        var cardRight = cardLeft + metrics.CardSize;
        var viewportLeft = CardStripScrollViewer.HorizontalOffset;
        var viewportWidth = CardStripScrollViewer.ViewportWidth;
        if (viewportWidth <= 0)
        {
            return;
        }

        if (cardLeft < viewportLeft)
        {
            StopSmoothWheelAnimation();
            CardStripScrollViewer.ChangeView(Math.Max(0, cardLeft - SearchWindowMetrics.Padding), null, null);
            CardStripScrollbar.NotifyUserScrolled();
        }
        else if (cardRight > viewportLeft + viewportWidth)
        {
            StopSmoothWheelAnimation();
            CardStripScrollViewer.ChangeView(cardRight - viewportWidth + SearchWindowMetrics.Padding, null, null);
            CardStripScrollbar.NotifyUserScrolled();
        }
    }

    private void CardStripScrollViewer_PointerWheelChanged(object sender, PointerRoutedEventArgs e)
    {
        if (_bubbleWindow is { IsWindowVisible: true })
        {
            e.Handled = true;
            return;
        }

        var props = e.GetCurrentPoint(CardStripScrollViewer).Properties;
        var action = _wheelScrollTranslator.Translate(
            props.IsHorizontalMouseWheel,
            props.MouseWheelDelta,
            Environment.TickCount64);

        switch (action.Kind)
        {
            case HorizontalWheelScrollActionKind.PassThrough:
                StopSmoothWheelAnimation();
                return;

            case HorizontalWheelScrollActionKind.ApplyImmediate:
                StopSmoothWheelAnimation();
                if (Math.Abs(action.DeltaX) > 0.0)
                {
                    var targetOffset = Math.Clamp(
                        CardStripScrollViewer.HorizontalOffset + action.DeltaX,
                        0.0,
                        CardStripScrollViewer.ScrollableWidth);
                    CardStripScrollViewer.ChangeView(targetOffset, null, null, disableAnimation: true);
                    CardStripScrollbar.NotifyUserScrolled();
                }
                e.Handled = true;
                break;

            case HorizontalWheelScrollActionKind.SmoothDelta:
                EnqueueSmoothWheelDelta(action.DeltaX);
                CardStripScrollbar.NotifyUserScrolled();
                e.Handled = true;
                break;
        }
    }

    private void EnqueueSmoothWheelDelta(double deltaX)
    {
        var maxOffset = CardStripScrollViewer.ScrollableWidth;
        if (maxOffset <= 0.0 || Math.Abs(deltaX) <= 0.0)
        {
            return;
        }

        var animationsEnabled = true;
        try
        {
            animationsEnabled = new UISettings().AnimationsEnabled;
        }
        catch
        {
            animationsEnabled = true;
        }

        var current = CardStripScrollViewer.HorizontalOffset;
        if (!animationsEnabled || !_isPanelVisible)
        {
            StopSmoothWheelAnimation();
            var direct = Math.Clamp(current + deltaX, 0.0, maxOffset);
            CardStripScrollViewer.ChangeView(direct, null, null, disableAnimation: true);
            return;
        }

        var baseOffset = _isSmoothWheelAnimating
            && Math.Abs(current - _smoothWheelLastAppliedOffset) <= HorizontalWheelScrollTranslator.ExternalYieldEpsilonPx
            ? _smoothWheelTargetOffset
            : current;

        _smoothWheelTargetOffset = Math.Clamp(baseOffset + deltaX, 0.0, maxOffset);
        _smoothWheelLastAppliedOffset = current;

        if (Math.Abs(_smoothWheelTargetOffset - current) <= HorizontalWheelScrollTranslator.SnapEpsilonPx)
        {
            CardStripScrollViewer.ChangeView(_smoothWheelTargetOffset, null, null, disableAnimation: true);
            StopSmoothWheelAnimation();
            return;
        }

        if (!_isSmoothWheelAnimating)
        {
            _isSmoothWheelAnimating = true;
            _smoothWheelLastFrameTicks = Stopwatch.GetTimestamp();
            CompositionTarget.Rendering += OnSmoothWheelRendering;
        }
    }

    private void OnSmoothWheelRendering(object? sender, object e)
    {
        if (!_isSmoothWheelAnimating || !_isPanelVisible || IsQuitting)
        {
            StopSmoothWheelAnimation();
            return;
        }

        var current = CardStripScrollViewer.HorizontalOffset;
        if (Math.Abs(current - _smoothWheelLastAppliedOffset) > HorizontalWheelScrollTranslator.ExternalYieldEpsilonPx)
        {
            // User scrolled externally via touchpad, scrollbar drag, keyboard, or programmatic jump.
            StopSmoothWheelAnimation();
            return;
        }

        var nowTicks = Stopwatch.GetTimestamp();
        var dtSeconds = _smoothWheelLastFrameTicks > 0
            ? (double)(nowTicks - _smoothWheelLastFrameTicks) / Stopwatch.Frequency
            : 1.0 / 60.0;
        _smoothWheelLastFrameTicks = nowTicks;

        var maxOffset = CardStripScrollViewer.ScrollableWidth;
        _smoothWheelTargetOffset = Math.Clamp(_smoothWheelTargetOffset, 0.0, maxOffset);

        var (next, reached) = HorizontalWheelScrollTranslator.StepSmoothScroll(
            current,
            _smoothWheelTargetOffset,
            dtSeconds);

        _smoothWheelLastAppliedOffset = next;
        CardStripScrollViewer.ChangeView(next, null, null, disableAnimation: true);

        if (reached)
        {
            StopSmoothWheelAnimation();
        }
    }

    private void StopSmoothWheelAnimation()
    {
        if (_isSmoothWheelAnimating)
        {
            _isSmoothWheelAnimating = false;
            _smoothWheelLastFrameTicks = 0;
            CompositionTarget.Rendering -= OnSmoothWheelRendering;
        }
    }

    private void CardStripScrollViewer_ViewChanged(object sender, ScrollViewerViewChangedEventArgs e)
    {
        var metrics = new SearchWindowMetrics(EffectiveSearchWindowHeight);
        var showToStart = _historyStore.Items.Count > 0
            && CardStripViewportAnchor.ShouldShowToStart(
                CardStripScrollViewer.HorizontalOffset,
                CardStripScrollViewer.ViewportWidth,
                metrics.CardSize,
                SearchWindowMetrics.Padding);
        var nextVisibility = showToStart ? Visibility.Visible : Visibility.Collapsed;
        if (ToStartButton.Visibility != nextVisibility)
        {
            ToStartButton.Visibility = nextVisibility;
        }
        if (!showToStart && _isToStartHovered)
        {
            _isToStartHovered = false;
            UpdateToStartVisuals();
        }

        // Materialize / recycle virtualized cards only when the visible card window shifts.
        var nextWindow = CardStripVirtualWindow.Calculate(
            itemCount: _historyStore.Items.Count,
            horizontalOffset: CardStripScrollViewer.HorizontalOffset,
            viewportWidth: CardStripScrollViewer.ViewportWidth,
            cardSize: metrics.CardSize,
            spacing: SearchWindowMetrics.Padding);
        if (nextWindow != _renderedVirtualWindow || Math.Abs(_renderedVirtualCardSize - metrics.CardSize) > 0.5)
        {
            SyncVirtualizedCardStrip(metrics, CardStripScrollViewer.HorizontalOffset, forceRebind: false);
        }
        else
        {
            UpdateLoadingMoreRingActivity(metrics);
        }

        CheckAutoPagination(metrics);
    }

    private void ToStartButton_PointerEntered(object sender, PointerRoutedEventArgs e)
    {
        _isToStartHovered = true;
        UpdateToStartVisuals();
    }

    private void ToStartButton_PointerExited(object sender, PointerRoutedEventArgs e)
    {
        _isToStartHovered = false;
        UpdateToStartVisuals();
    }

    internal (double CurrentX, double MaxX, double CardStride) GetScrollMetricsForPerf()
    {
        var metrics = new SearchWindowMetrics(EffectiveSearchWindowHeight);
        return (
            CardStripScrollViewer.HorizontalOffset,
            CardStripScrollViewer.ScrollableWidth,
            metrics.CardSize + SearchWindowMetrics.Padding
        );
    }

    internal void ScrollToOffsetForPerf(double offsetX)
    {
        StopSmoothWheelAnimation();
        CardStripScrollViewer.ChangeView(offsetX, null, null, disableAnimation: true);
    }

    internal (int ActiveCells, int RecycledPool) GetVirtualCardCountsForPerf() =>
        (_cardControlsById.Count, _recycledCardPool.Count);

    private void ToStartButton_Click(object sender, RoutedEventArgs e)
    {
        StopSmoothWheelAnimation();
        CardStripScrollViewer.ChangeView(0.0, null, null, disableAnimation: false);
    }
}
