using System.Numerics;
using System.Runtime.InteropServices.WindowsRuntime;
using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Input;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.ApplicationModel.DataTransfer;
using Windows.Foundation;
using Windows.Graphics.Imaging;
using Windows.Storage;
using Windows.Storage.Streams;
using Windows.System;
using Windows.UI.Core;

namespace CrossPaste.Windows;

internal sealed partial class PasteCardControl
{
    private static bool IsShiftCurrentlyDown()
    {
        var state = InputKeyboardSource.GetKeyStateForCurrentThread(VirtualKey.Shift);
        return (state & CoreVirtualKeyStates.Down) == CoreVirtualKeyStates.Down;
    }

    private bool IsInsideCloudOriginalButton(object? originalSource)
    {
        if (_cloudOriginalButton is null || originalSource is not DependencyObject current)
        {
            return false;
        }
        while (current is not null)
        {
            if (ReferenceEquals(current, _cloudOriginalButton))
            {
                return true;
            }
            if (ReferenceEquals(current, _rootGrid))
            {
                return false;
            }
            current = VisualTreeHelper.GetParent(current);
        }
        return false;
    }

    private void Card_PointerPressed(object sender, PointerRoutedEventArgs e)
    {
        if (IsInsideCloudOriginalButton(e.OriginalSource))
        {
            return;
        }
        var point = e.GetCurrentPoint(_cardContainer);
        var props = point.Properties;
        var isShiftPressed = (e.KeyModifiers & VirtualKeyModifiers.Shift) != 0;
        _lastPressWasShift = isShiftPressed;
        if (props.IsLeftButtonPressed)
        {
            _lastPressPosition = point.Position;
            _callbacks.OnSelect(_card.Id, isShiftPressed);
        }
        else if (props.IsRightButtonPressed && !_isSelected)
        {
            _callbacks.OnSelect(_card.Id, false);
        }
    }

    private void Card_DoubleTapped(object sender, DoubleTappedRoutedEventArgs e)
    {
        if (_isEditingTitle || _lastPressWasShift || IsShiftCurrentlyDown() || IsInsideCloudOriginalButton(e.OriginalSource))
        {
            return;
        }
        e.Handled = true;
        _callbacks.OnDoubleTap(_card.Id, false);
    }

    private sealed record CapturedDragPreview(SoftwareBitmap Bitmap, Point AnchorPoint);

    private async void Card_DragStarting(UIElement sender, DragStartingEventArgs args)
    {
        DragOperationDeferral? deferral = null;
        CapturedDragPreview? dragPreview = null;
        var dragSessionStarted = false;
        var dragSessionGen = 0;

        try
        {
            if (_card.IsLoading || _isEditingTitle)
            {
                TryCancelDrag(args);
                return;
            }

            var snapshotCard = _card;
            // Prefer the element-relative DIP press position from PointerPressed rather than
            // DragStartingEventArgs.GetPosition, which returns mis-scaled physical coordinates on
            // high-DPI displays (microsoft-ui-xaml#5520) and pushes the drag preview off-center.
            var grabPoint = _lastPressPosition
                ?? new Point(_cardContainer.ActualWidth / 2.0, _cardContainer.ActualHeight / 2.0);
            args.AllowedOperations = DataPackageOperation.Copy;
            args.Data.RequestedOperation = DataPackageOperation.Copy;
            deferral = args.GetDeferral();

            dragSessionGen = ++_dragSessionGeneration;
            dragSessionStarted = true;
            _isDragActive = true;
            _callbacks.OnDragStateChanged(true);

            // Fetch full paste detail off the UI thread concurrently while rendering the scaled,
            // translucent drag preview on the UI thread (before dimming the source card).
            Task<PasteDetailViewModel?> detailTask = CardDragPayloadBuilder.RequiresDetailFetch(snapshotCard)
                ? _callbacks.OnLoadPasteDetailAsync(snapshotCard.Id).WaitAsync(TimeSpan.FromSeconds(5))
                : Task.FromResult<PasteDetailViewModel?>(null);

            dragPreview = await TryCaptureDragPreviewAsync(grabPoint);

            PasteDetailViewModel? detail = null;
            try
            {
                detail = await detailTask;
            }
            catch (Exception ex)
            {
                ShellLogger.Debug(
                    "PasteCardControl",
                    $"Card_DragStarting detail fetch fallback for paste {snapshotCard.Id}: {ex.Message}");
                detail = null;
            }

            if (_dragSessionGeneration != dragSessionGen)
            {
                TryCancelDrag(args);
                return;
            }

            var payload = CardDragPayloadBuilder.Build(snapshotCard, detail);
            if (!payload.HasPayload)
            {
                TryCancelDrag(args);
                EndDragState();
                return;
            }

            var populatedAny = false;

            if (!string.IsNullOrEmpty(payload.Html))
            {
                args.Data.SetHtmlFormat(HtmlFormatHelper.CreateHtmlFormat(payload.Html));
                populatedAny = true;
            }

            if (!string.IsNullOrEmpty(payload.Rtf))
            {
                args.Data.SetRtf(payload.Rtf);
                populatedAny = true;
            }

            if (payload.WebUri is not null)
            {
                args.Data.SetWebLink(payload.WebUri);
                populatedAny = true;
            }

            if (!string.IsNullOrEmpty(payload.Text))
            {
                args.Data.SetText(payload.Text);
                populatedAny = true;
            }

            if (payload.StorageEntries.Count > 0)
            {
                var storageItems = new List<IStorageItem>(payload.StorageEntries.Count);
                StorageFile? bitmapFile = null;
                foreach (var entry in payload.StorageEntries)
                {
                    try
                    {
                        if (entry.IsDirectory)
                        {
                            var folder = await StorageFolder.GetFolderFromPathAsync(entry.Path);
                            storageItems.Add(folder);
                        }
                        else
                        {
                            var file = await StorageFile.GetFileFromPathAsync(entry.Path);
                            storageItems.Add(file);
                            if (bitmapFile is null
                                && payload.BitmapFilePath is not null
                                && string.Equals(entry.Path, payload.BitmapFilePath, StringComparison.OrdinalIgnoreCase))
                            {
                                bitmapFile = file;
                            }
                        }
                    }
                    catch (Exception ex)
                    {
                        // Skip inaccessible or concurrently deleted file entries.
                        ShellLogger.Debug(
                            "PasteCardControl",
                            $"Card_DragStarting skipped inaccessible storage entry: {ex.Message}");
                    }
                }

                if (_dragSessionGeneration != dragSessionGen)
                {
                    TryCancelDrag(args);
                    return;
                }

                if (storageItems.Count > 0)
                {
                    args.Data.SetStorageItems(storageItems, readOnly: true);
                    populatedAny = true;
                }

                if (bitmapFile is not null)
                {
                    args.Data.SetBitmap(RandomAccessStreamReference.CreateFromFile(bitmapFile));
                    populatedAny = true;
                }
            }

            if (!populatedAny)
            {
                TryCancelDrag(args);
                EndDragState();
                return;
            }

            if (dragPreview is not null)
            {
                args.DragUI.SetContentFromSoftwareBitmap(dragPreview.Bitmap, dragPreview.AnchorPoint);
                _activeDragPreviewBitmap?.Dispose();
                _activeDragPreviewBitmap = dragPreview.Bitmap;
                dragPreview = null;
            }

            ApplyDragSourceVisual(isDragging: true);
        }
        catch (Exception ex)
        {
            ShellLogger.Warn("PasteCardControl", $"Card_DragStarting failed: {ex.Message}");
            TryCancelDrag(args);
            if (dragSessionStarted && _dragSessionGeneration == dragSessionGen)
            {
                EndDragState();
            }
        }
        finally
        {
            dragPreview?.Bitmap.Dispose();
            TryCompleteDeferral(deferral);
        }
    }

    private static void TryCancelDrag(DragStartingEventArgs args)
    {
        try
        {
            args.Cancel = true;
        }
        catch (Exception ex)
        {
            ShellLogger.Debug("PasteCardControl", $"Failed to cancel drag args: {ex.Message}");
        }
    }

    private static void TryCompleteDeferral(DragOperationDeferral? deferral)
    {
        if (deferral is null)
        {
            return;
        }

        try
        {
            deferral.Complete();
        }
        catch (Exception ex)
        {
            ShellLogger.Debug("PasteCardControl", $"Failed to complete drag deferral: {ex.Message}");
        }
    }

    private async Task<CapturedDragPreview?> TryCaptureDragPreviewAsync(Point grabPoint)
    {
        try
        {
            var cardWidth = _cardContainer.ActualWidth;
            var cardHeight = _cardContainer.ActualHeight;
            if (cardWidth <= 0 || cardHeight <= 0)
            {
                return null;
            }

            var previewSize = CardDragVisualHelper.ComputePreviewSize(cardWidth, cardHeight);
            if (previewSize.Width <= 0 || previewSize.Height <= 0)
            {
                return null;
            }

            var renderTarget = new RenderTargetBitmap();
            await renderTarget.RenderAsync(_cardContainer, previewSize.Width, previewSize.Height);
            if (renderTarget.PixelWidth <= 0 || renderTarget.PixelHeight <= 0)
            {
                return null;
            }

            var pixelBuffer = await renderTarget.GetPixelsAsync();
            var pixels = pixelBuffer.ToArray();
            if (pixels.Length < renderTarget.PixelWidth * renderTarget.PixelHeight * 4)
            {
                return null;
            }

            CardDragVisualHelper.ApplyPremultipliedOpacity(pixels, CardDragVisualHelper.PreviewOpacity);

            var bitmap = SoftwareBitmap.CreateCopyFromBuffer(
                pixels.AsBuffer(),
                BitmapPixelFormat.Bgra8,
                renderTarget.PixelWidth,
                renderTarget.PixelHeight,
                BitmapAlphaMode.Premultiplied);

            var anchor = CardDragVisualHelper.ComputeAnchorPoint(
                grabPoint.X,
                grabPoint.Y,
                cardWidth,
                cardHeight,
                renderTarget.PixelWidth,
                renderTarget.PixelHeight);

            return new CapturedDragPreview(bitmap, new Point(anchor.X, anchor.Y));
        }
        catch
        {
            return null;
        }
    }

    private void ApplyDragSourceVisual(bool isDragging)
    {
        _rootGrid.Opacity = isDragging ? CardDragVisualHelper.SourceDimOpacity : 1.0;
        var scale = isDragging ? CardDragVisualHelper.SourceDragScale : 1.0;
        _dragScaleTransform.ScaleX = scale;
        _dragScaleTransform.ScaleY = scale;
    }

    private void Card_DropCompleted(UIElement sender, DropCompletedEventArgs args)
    {
        EndDragState();
    }

    private void EndDragState()
    {
        _dragSessionGeneration++;
        _lastPressPosition = null;
        ApplyDragSourceVisual(isDragging: false);
        if (_activeDragPreviewBitmap is not null)
        {
            _activeDragPreviewBitmap.Dispose();
            _activeDragPreviewBitmap = null;
        }
        if (_isDragActive)
        {
            _isDragActive = false;
            _callbacks.OnDragStateChanged(false);
        }
    }

    private void TitleText_Tapped(object sender, TappedRoutedEventArgs e)
    {
        if (_lastPressWasShift || IsShiftCurrentlyDown())
        {
            return;
        }
        e.Handled = true;
        BeginInlineTitleEdit();
    }

    private void BeginInlineTitleEdit()
    {
        if (_isEditingTitle)
        {
            return;
        }

        _isEditingTitle = true;
        UpdateCanDrag();
        _callbacks.OnEditingTitleChanged(_card.Id);
        _titleCommitter.Reset();
        _titleEditBox.Text = GetDisplayTitle();
        ToolTipService.SetToolTip(_titleText, null);
        _titleText.Visibility = Visibility.Collapsed;
        _titleEditBox.Visibility = Visibility.Visible;
        _titleEditBox.Focus(FocusState.Programmatic);
        _titleEditBox.SelectAll();
    }

    private void TitleEditBox_KeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (e.Key == VirtualKey.Enter)
        {
            e.Handled = true;
            _ = CommitInlineTitleEditAsync();
        }
        else if (e.Key == VirtualKey.Escape)
        {
            e.Handled = true;
            CancelInlineTitleEdit();
        }
    }

    internal void CommitInlineTitleEditIfActive()
    {
        if (_isEditingTitle)
        {
            _ = CommitInlineTitleEditAsync();
        }
    }

    private void TitleEditBox_LostFocus(object sender, RoutedEventArgs e)
    {
        CommitInlineTitleEditIfActive();
    }

    private async Task CommitInlineTitleEditAsync()
    {
        var editGeneration = _titleEditGeneration;
        var targetPasteId = _card.Id;
        var original = GetDisplayTitle();
        _titleCommitInFlight = true;
        try
        {
            await _titleCommitter.CommitAsync(
                text: _titleEditBox.Text,
                originalTitle: original,
                updateNameAsync: newTitle => _callbacks.OnCommitTitleAsync(targetPasteId, newTitle),
                onRevert: () =>
                {
                    if (_titleEditGeneration != editGeneration || _card.Id != targetPasteId)
                    {
                        return;
                    }
                    CancelInlineTitleEdit();
                },
                onSaved: savedTitle =>
                {
                    if (_titleEditGeneration != editGeneration || _card.Id != targetPasteId)
                    {
                        return;
                    }
                    var boundedSavedTitle = DisplayTextBounds.BoundedLabel(savedTitle);
                    _appliedDisplayTitle = boundedSavedTitle;
                    _titleText.Text = boundedSavedTitle;
                    ToolTipService.SetToolTip(_titleText, boundedSavedTitle);
                    EndInlineTitleEdit();
                },
                onFailure: () =>
                {
                    if (_titleEditGeneration != editGeneration || _card.Id != targetPasteId)
                    {
                        return;
                    }
                    CancelInlineTitleEdit();
                });
        }
        finally
        {
            _titleCommitInFlight = false;
        }
    }

    private void CancelInlineTitleEdit()
    {
        _titleEditBox.Text = GetDisplayTitle();
        EndInlineTitleEdit();
    }

    private void EndInlineTitleEdit()
    {
        _isEditingTitle = false;
        UpdateCanDrag();
        _callbacks.OnEditingTitleChanged(null);
        _titleEditBox.Visibility = Visibility.Collapsed;
        _titleText.Visibility = Visibility.Visible;
        ToolTipService.SetToolTip(_titleText, _titleText.Text);
    }

    private async void ContextFlyout_Opening(object? sender, object e)
    {
        if (sender is not MenuFlyout flyout)
        {
            return;
        }

        try
        {
            if (!_isSelected)
            {
                _callbacks.OnSelect(_card.Id, false);
            }

            var cardId = _card.Id;
            var initialTags = _callbacks.OnGetCachedPasteTags(cardId) ?? new HashSet<long>();
            var initialDevices = _connectedDevices;
            // Populate synchronously before WinUI measures and opens the flyout so the very first
            // right-click never opens empty, then update in place if fresh async results differ.
            RebuildContextMenu(flyout, initialTags, initialDevices, batchImagePaths: null);

            var shouldShowSyncTo = !_card.IsRemote;
            var tagsTask = _callbacks.OnLoadPasteTagsAsync(cardId);
            var devicesTask = shouldShowSyncTo
                ? _callbacks.OnLoadConnectedDevicesAsync()
                : Task.FromResult<IReadOnlyList<ConnectedDeviceViewModel>>(_connectedDevices);
            Task<PasteDetailViewModel?>? detailTask = !_card.IsLoading
                && _card.Kind == PasteKind.Image
                && (_card.FileCount ?? 1) > 1
                ? _callbacks.OnLoadPasteDetailAsync(cardId)
                : null;

            if (detailTask is not null)
            {
                await Task.WhenAll(tagsTask, devicesTask, detailTask);
            }
            else
            {
                await Task.WhenAll(tagsTask, devicesTask);
            }

            var freshTags = await tagsTask;
            var freshDevices = await devicesTask;
            var batchPaths = detailTask is not null ? (await detailTask)?.FilePaths : null;

            if (_card.Id != cardId || !flyout.IsOpen)
            {
                return;
            }

            _connectedDevices = freshDevices;

            var tagsChanged = freshTags.Count != initialTags.Count || !freshTags.SetEquals(initialTags);
            var devicesChanged = freshDevices.Count != initialDevices.Count
                || !freshDevices.Select(d => d.AppInstanceId).SequenceEqual(initialDevices.Select(d => d.AppInstanceId));
            var ocrChanged = batchPaths is not null
                && WindowsOcrEligibility.CanExtractText(_card, batchPaths) != WindowsOcrEligibility.CanExtractText(_card, null);

            if (tagsChanged || devicesChanged || ocrChanged)
            {
                RebuildContextMenu(flyout, freshTags, freshDevices, batchPaths);
            }
        }
        catch (Exception ex)
        {
            // Swallow transient teardown, card-recycling, or host-disposal races so an async void
            // flyout event handler can never crash the WinUI process.
            ShellLogger.Warn("PasteCardControl", $"ContextFlyout_Opening failed: {ex.Message}");
        }
    }

    private void RebuildContextMenu(
        MenuFlyout flyout,
        IReadOnlySet<long> linkedTags,
        IReadOnlyList<ConnectedDeviceViewModel> connectedDevices,
        IReadOnlyList<string>? batchImagePaths = null)
    {
        flyout.Items.Clear();

        // 1. Primary actions ordered identically to Kotlin DesktopPasteMenuService
        AddMenuItem(flyout, _localeStore.T("copy"), () => _callbacks.OnCopy(_card.Id));

        if (!_card.IsLoading)
        {
            if (_card.Kind is PasteKind.Image or PasteKind.File && !_card.IsRefFiles)
            {
                AddMenuItem(flyout, _localeStore.T("cut"), () => _callbacks.OnCut(_card.Id));
            }

            switch (_card.Kind)
            {
                case PasteKind.Text:
                case PasteKind.Html:
                    AddMenuItem(flyout, _localeStore.T("edit"), () => _callbacks.OnEdit(_card.Id));
                    break;
                case PasteKind.Image:
                    if (_card.CloudOriginalPending && !_isDownloadingOriginal)
                    {
                        AddMenuItem(
                            flyout,
                            _localeStore.T("cloud_download_original_full"),
                            () => _callbacks.OnDownloadOriginal(_card.Id));
                    }
                    AddMenuItem(flyout, _localeStore.T("edit"), () => _callbacks.OnOpen(_card.Id));
                    break;
                case PasteKind.Color:
                case PasteKind.Url:
                case PasteKind.Rtf:
                case PasteKind.File:
                    AddMenuItem(flyout, _localeStore.T("open"), () => _callbacks.OnOpen(_card.Id));
                    break;
            }

            AddMenuItem(flyout, _localeStore.T("quick_preview"), () => _callbacks.OnOpenDetail(_card.Id));

            // 1b. Contributed actions (ordered 1:1 with Kotlin DesktopPasteComponentModule:
            // ExtractTextMenuContributor followed by PluginMenuContributor).
            if (WindowsOcrEligibility.CanExtractText(_card, batchImagePaths))
            {
                AddMenuItem(flyout, _localeStore.T("extract_text"), () => _callbacks.OnExtractText(_card.Id));
            }

            var pluginMenuItems = _callbacks.GetPluginMenuItems(_card.Kind);
            foreach (var pluginItem in pluginMenuItems)
            {
                var capturedDir = pluginItem.DirectoryPath;
                if (pluginItem.Actions.Count == 0)
                {
                    AddMenuItem(flyout, pluginItem.Label, () => _callbacks.OnRunPlugin(capturedDir, _card.Id, null));
                }
                else
                {
                    var pluginSub = new MenuFlyoutSubItem { Text = pluginItem.Label };
                    foreach (var action in pluginItem.Actions)
                    {
                        var capturedActionId = action.Id;
                        var actionItem = new MenuFlyoutItem { Text = action.Label };
                        actionItem.Click += (_, _) => _callbacks.OnRunPlugin(capturedDir, _card.Id, capturedActionId);
                        pluginSub.Items.Add(actionItem);
                    }
                    flyout.Items.Add(pluginSub);
                }
            }
        }

        // 2. Tags submenu
        if (!_card.IsLoading)
        {
            var tagsSub = new MenuFlyoutSubItem { Text = _localeStore.T("tags") };
            if (_allTags.Count == 0)
            {
                tagsSub.Items.Add(new MenuFlyoutItem { Text = _localeStore.T("no_tags"), IsEnabled = false });
            }
            else
            {
                var tagItemStyle = Application.Current.Resources["CrossPasteTagToggleMenuFlyoutItemStyle"] as Style;
                foreach (var tag in _allTags)
                {
                    var capturedTagId = tag.Id;
                    var dotIcon = new PathIcon
                    {
                        Width = 14,
                        Height = 14,
                        Data = new EllipseGeometry
                        {
                            Center = new Point(7, 7),
                            RadiusX = 4.5,
                            RadiusY = 4.5,
                        },
                        Foreground = ThemeBrushHelper.BrushFromArgb(unchecked((uint)tag.Color)),
                    };
                    var toggleItem = new ToggleMenuFlyoutItem
                    {
                        Style = tagItemStyle,
                        Text = tag.Name,
                        IsChecked = linkedTags.Contains(capturedTagId),
                        Icon = dotIcon,
                    };
                    toggleItem.Click += (_, _) => _ = _callbacks.OnTogglePasteTagAsync(_card.Id, capturedTagId);
                    tagsSub.Items.Add(toggleItem);
                }
            }
            flyout.Items.Add(tagsSub);

            // 3. Sync to submenu (hidden on remote cards because sync_paste_to_device rejects them)
            if (!_card.IsRemote)
            {
                var syncSub = new MenuFlyoutSubItem { Text = _localeStore.T("sync_to") };
                if (connectedDevices.Count == 0)
                {
                    syncSub.Items.Add(new MenuFlyoutItem { Text = _localeStore.T("no_connected_devices"), IsEnabled = false });
                }
                else
                {
                    foreach (var device in connectedDevices)
                    {
                        var capturedDeviceId = device.AppInstanceId;
                        var devItem = new MenuFlyoutItem { Text = device.DisplayName };
                        devItem.Click += (_, _) => _ = _callbacks.OnSyncToDeviceAsync(_card.Id, capturedDeviceId);
                        syncSub.Items.Add(devItem);
                    }
                }
                flyout.Items.Add(syncSub);
            }
        }

        flyout.Items.Add(new MenuFlyoutSeparator());
        AddMenuItem(flyout, _localeStore.T("delete"), () => _callbacks.OnDelete(_card.Id));
    }

    private static void AddMenuItem(MenuFlyout flyout, string text, Action onClick)
    {
        var item = new MenuFlyoutItem { Text = text };
        item.Click += (_, _) => onClick();
        flyout.Items.Add(item);
    }
}
