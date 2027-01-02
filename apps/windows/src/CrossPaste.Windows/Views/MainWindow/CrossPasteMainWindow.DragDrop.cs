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
using Windows.Graphics;
using Windows.Storage;
using Windows.Storage.Streams;
using Windows.System;
using Windows.UI.Core;
using WinRT.Interop;

namespace CrossPaste.Windows;

public sealed partial class CrossPasteMainWindow
{
    private static bool SupportsAnyDropFormat(DataPackageView dataView) =>
        dataView.Contains(StandardDataFormats.StorageItems)
        || dataView.Contains(StandardDataFormats.Bitmap)
        || dataView.Contains(StandardDataFormats.Html)
        || dataView.Contains(StandardDataFormats.Rtf)
        || dataView.Contains(StandardDataFormats.WebLink)
        || dataView.Contains(StandardDataFormats.Text);

    private void RootGrid_DragEnter(object sender, DragEventArgs e)
    {
        UpdateDragFeedback(e);
    }

    private void RootGrid_DragOver(object sender, DragEventArgs e)
    {
        UpdateDragFeedback(e);
    }

    private void RootGrid_DragLeave(object sender, DragEventArgs e)
    {
        SetDragTargetOverlayVisible(false);
    }

    private void UpdateDragFeedback(DragEventArgs e)
    {
        var onImportPage = _router.CurrentRoute == MainWindowRoute.ImportData;
        var supported = onImportPage
            ? e.DataView.Contains(StandardDataFormats.StorageItems)
            : SupportsAnyDropFormat(e.DataView);
        if (_storageStore.IsImporting || HasActiveModal || !supported)
        {
            e.AcceptedOperation = DataPackageOperation.None;
            SetDragTargetOverlayVisible(false);
            return;
        }

        e.AcceptedOperation = DataPackageOperation.Copy;
        e.DragUIOverride.IsCaptionVisible = true;
        e.DragUIOverride.Caption = _localeStore.T(onImportPage ? "import" : "copy");
        SetDragTargetOverlayVisible(true);
    }

    private void SetDragTargetOverlayVisible(bool visible)
    {
        if (!visible)
        {
            if (_isDragTargetOverlayVisible)
            {
                _isDragTargetOverlayVisible = false;
                DragTargetOverlayHost.Visibility = Visibility.Collapsed;
                DragTargetOverlayHost.Children.Clear();
            }
            return;
        }

        if (_isDragTargetOverlayVisible && DragTargetOverlayHost.Children.Count > 0)
        {
            return;
        }

        _isDragTargetOverlayVisible = true;
        DragTargetOverlayHost.Children.Clear();
        DragTargetOverlayHost.Children.Add(BuildDragTargetOverlay(_router.CurrentRoute == MainWindowRoute.ImportData));
        DragTargetOverlayHost.Visibility = Visibility.Visible;
    }

    /// <summary>
    /// 1:1 Windows WinUI 3 visual port of Kotlin <c>DragTargetContentView.kt</c> and macOS
    /// <c>DragTargetOverlayView</c>.
    /// </summary>
    private UIElement BuildDragTargetOverlay(bool onImportPage)
    {
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_settingsStore.Snapshot.Font);
        var overlayRoot = new Grid
        {
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Surface, 0.85),
            IsHitTestVisible = false,
        };

        var cardGrid = new Grid
        {
            Margin = new Thickness(24, 0, 24, 0),
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Center,
        };

        var cardBackground = new Border
        {
            CornerRadius = new CornerRadius(24),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SurfaceContainerHigh),
        };
        cardGrid.Children.Add(cardBackground);

        // Dashed 2 epx primary border (10 epx dash / 10 epx gap, corner radius 24) matching Kotlin.
        var dashedBorder = new Rectangle
        {
            RadiusX = 24,
            RadiusY = 24,
            Stroke = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.80),
            StrokeThickness = 2,
            StrokeDashArray = new DoubleCollection { 5.0, 5.0 },
            IsHitTestVisible = false,
        };
        cardGrid.Children.Add(dashedBorder);

        var contentStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            Padding = new Thickness(16, 32, 16, 32),
        };

        contentStack.Children.Add(new Border
        {
            Width = 64,
            Height = 64,
            CornerRadius = new CornerRadius(32),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.PrimaryContainer),
            HorizontalAlignment = HorizontalAlignment.Center,
            Child = new CrossPasteIconView
            {
                Icon = onImportPage ? CrossPasteIcon.UploadFile : CrossPasteIcon.ContentPaste,
                IconSize = 32,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnPrimaryContainer),
                HorizontalAlignment = HorizontalAlignment.Center,
                VerticalAlignment = VerticalAlignment.Center,
            },
        });

        contentStack.Children.Add(new TextBlock
        {
            Text = _localeStore.T(onImportPage ? "drop_to_import" : "drop_to_clipboard_and_sync"),
            FontFamily = fontFamily,
            FontSize = 16,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextAlignment = TextAlignment.Center,
            TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(0, 16, 0, 0),
        });

        contentStack.Children.Add(new TextBlock
        {
            Text = _localeStore.T(onImportPage ? "drop_import_hint" : "drop_hint"),
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
            TextAlignment = TextAlignment.Center,
            TextWrapping = TextWrapping.Wrap,
            Margin = new Thickness(0, 8, 0, 0),
        });

        cardGrid.Children.Add(contentStack);
        overlayRoot.Children.Add(cardGrid);
        return overlayRoot;
    }

    private async void RootGrid_Drop(object sender, DragEventArgs e)
    {
        DragOperationDeferral? deferral = null;
        try
        {
            SetDragTargetOverlayVisible(false);

            if (_storageStore.IsImporting || HasActiveModal || !SupportsAnyDropFormat(e.DataView))
            {
                return;
            }

            var onImportPage = _router.CurrentRoute == MainWindowRoute.ImportData;
            var sourceAppName = ResolveDropSourceAppName();
            var dataView = e.DataView;
            deferral = e.GetDeferral();

            var filePaths = new List<string>();
            if (dataView.Contains(StandardDataFormats.StorageItems))
            {
                try
                {
                    var items = await dataView.GetStorageItemsAsync();
                    foreach (var item in items)
                    {
                        if (!string.IsNullOrWhiteSpace(item.Path))
                        {
                            filePaths.Add(item.Path);
                        }
                    }
                }
                catch (Exception ex)
                {
                    // Ignore inaccessible dropped storage items.
                    ShellLogger.Debug("CrossPasteMainWindow", $"RootGrid_Drop storage items read failed: {ex.Message}");
                }
            }

            byte[]? imageBytes = null;
            if (filePaths.Count == 0 && dataView.Contains(StandardDataFormats.Bitmap))
            {
                try
                {
                    var streamRef = await dataView.GetBitmapAsync();
                    if (streamRef is not null)
                    {
                        using var stream = await streamRef.OpenReadAsync();
                        if (stream.Size > 0 && stream.Size <= MaxDroppedImageBytes)
                        {
                            var expectedBytes = (uint)stream.Size;
                            using var reader = new DataReader(stream.GetInputStreamAt(0));
                            using var ms = new MemoryStream((int)expectedBytes);
                            ulong totalRead = 0;
                            while (totalRead < expectedBytes)
                            {
                                var remaining = (uint)Math.Min(expectedBytes - totalRead, 65536UL);
                                var chunkLoaded = await reader.LoadAsync(remaining);
                                if (chunkLoaded == 0)
                                {
                                    break;
                                }

                                var chunk = new byte[chunkLoaded];
                                reader.ReadBytes(chunk);
                                ms.Write(chunk, 0, chunk.Length);
                                totalRead += chunkLoaded;
                            }

                            if (ms.Length > 0)
                            {
                                imageBytes = ms.ToArray();
                            }
                        }
                    }
                }
                catch (Exception ex)
                {
                    // Ignore unreadable bitmap streams.
                    ShellLogger.Debug("CrossPasteMainWindow", $"RootGrid_Drop bitmap read failed: {ex.Message}");
                }
            }

            string? html = null;
            if (dataView.Contains(StandardDataFormats.Html))
            {
                try
                {
                    html = MainWindowDropHelper.UnwrapCfHtml(await dataView.GetHtmlFormatAsync());
                }
                catch (Exception ex)
                {
                    // Ignore malformed HTML payloads.
                    ShellLogger.Debug("CrossPasteMainWindow", $"RootGrid_Drop HTML read failed: {ex.Message}");
                }
            }

            string? rtf = null;
            if (dataView.Contains(StandardDataFormats.Rtf))
            {
                try
                {
                    var rawRtf = await dataView.GetRtfAsync();
                    if (!string.IsNullOrEmpty(rawRtf))
                    {
                        rtf = rawRtf;
                    }
                }
                catch (Exception ex)
                {
                    // Ignore malformed RTF payloads.
                    ShellLogger.Debug("CrossPasteMainWindow", $"RootGrid_Drop RTF read failed: {ex.Message}");
                }
            }

            string? url = null;
            if (dataView.Contains(StandardDataFormats.WebLink))
            {
                try
                {
                    url = MainWindowDropHelper.NormalizeDroppedUrl(await dataView.GetWebLinkAsync());
                }
                catch (Exception ex)
                {
                    // Ignore invalid web links.
                    ShellLogger.Debug("CrossPasteMainWindow", $"RootGrid_Drop web link read failed: {ex.Message}");
                }
            }

            string? text = null;
            if (dataView.Contains(StandardDataFormats.Text))
            {
                try
                {
                    var rawText = await dataView.GetTextAsync();
                    if (!string.IsNullOrEmpty(rawText))
                    {
                        text = rawText;
                    }
                }
                catch (Exception ex)
                {
                    // Ignore unreadable plain text.
                    ShellLogger.Debug("CrossPasteMainWindow", $"RootGrid_Drop text read failed: {ex.Message}");
                }
            }

            var payload = new DroppedPastePayload(
                Source: sourceAppName,
                FilePaths: filePaths.ToArray(),
                Text: text,
                Html: html,
                Rtf: rtf,
                Url: url,
                ImageBytes: imageBytes);

            var action = MainWindowDropHelper.DecideDropAction(payload, onImportPage);
            switch (action.Kind)
            {
                case MainWindowDropActionKind.SelectImportArchive when action.ImportArchivePath is not null:
                    _storageStore.SelectImportFile(action.ImportArchivePath);
                    break;

                case MainWindowDropActionKind.RejectImportDrop:
                    _notificationStore.PushLocal(
                        title: _localeStore.T("drop_import_hint"),
                        messageType: NotificationMessageType.Warning);
                    break;

                case MainWindowDropActionKind.ConsumePaste when action.PastePayload is not null:
                    _onDropPastePayload(action.PastePayload);
                    break;
            }
        }
        catch (Exception ex)
        {
            // Swallow transient teardown or malformed drop payload failures so an async void
            // drop handler can never crash the WinUI process.
            ShellLogger.Warn("CrossPasteMainWindow", $"RootGrid_Drop failed: {ex.Message}");
        }
        finally
        {
            if (deferral is not null)
            {
                try
                {
                    deferral.Complete();
                }
                catch (Exception ex)
                {
                    ShellLogger.Debug("CrossPasteMainWindow", $"RootGrid_Drop deferral completion failed: {ex.Message}");
                }
            }
        }
    }

    private string? ResolveDropSourceAppName()
    {
        var fg = Win32Interop.GetForegroundWindow();
        if (fg == 0 || fg == _hwnd)
        {
            return null;
        }

        var inspected = Win32Interop.InspectForegroundWindow(fg);
        if (inspected.IsOwnedByCurrentProcess)
        {
            return null;
        }

        return Win32Interop.GetWindowAppName(fg);
    }

    private void RootGrid_PreviewKeyDown(object sender, KeyRoutedEventArgs e)
    {
        if (!_isVisible || HasActiveModal || _shortcutsStore.ActiveEditingAction is not null)
        {
            return;
        }

        var hideBinding = _shortcutsStore.Binding(ShortcutAction.HideWindow);
        if (hideBinding is null)
        {
            return;
        }

        var ctrl = IsVirtualKeyDown(VirtualKey.Control);
        var alt = IsVirtualKeyDown(VirtualKey.Menu);
        var shift = IsVirtualKeyDown(VirtualKey.Shift);
        var win = IsVirtualKeyDown(VirtualKey.LeftWindows) || IsVirtualKeyDown(VirtualKey.RightWindows);

        if (WindowsShortcutKeyMapper.MatchesKeyDown(
            hideBinding,
            (uint)e.Key,
            ctrl,
            alt,
            shift,
            win,
            _shortcutsStore.KeyCatalog))
        {
            e.Handled = true;
            HideWindow();
        }
    }

    private static bool IsVirtualKeyDown(VirtualKey key)
    {
        var state = InputKeyboardSource.GetKeyStateForCurrentThread(key);
        return (state & CoreVirtualKeyStates.Down) == CoreVirtualKeyStates.Down;
    }
}
