using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Media;

namespace CrossPaste.Windows;

/// <summary>
/// 1:1 native WinUI 3 implementation of Kotlin <c>NotificationCenterContentView.kt</c> and
/// macOS <c>NotificationCenterView.swift</c>.
/// </summary>
internal sealed partial class NotificationCenterPageView : Grid
{
    private readonly LocaleStore _localeStore;
    private readonly SettingsStore _settingsStore;
    private readonly NotificationStore _notificationStore;
    private readonly Action _onRequestConfirmClear;
    private readonly ScrollViewer _scrollViewer;
    private readonly DispatcherTimer _relativeTimeTimer;

    private ThemePalette _palette;
    private bool _detached;

    public NotificationCenterPageView(
        LocaleStore localeStore,
        SettingsStore settingsStore,
        NotificationStore notificationStore,
        Action onRequestConfirmClear,
        ThemePalette palette)
    {
        _localeStore = localeStore;
        _settingsStore = settingsStore;
        _notificationStore = notificationStore;
        _onRequestConfirmClear = onRequestConfirmClear;
        _palette = palette;

        _scrollViewer = new ScrollViewer
        {
            HorizontalScrollMode = ScrollMode.Disabled,
            HorizontalScrollBarVisibility = ScrollBarVisibility.Disabled,
            VerticalScrollMode = ScrollMode.Auto,
            VerticalScrollBarVisibility = ScrollBarVisibility.Auto,
        };
        Children.Add(_scrollViewer);

        _relativeTimeTimer = new DispatcherTimer();
        _relativeTimeTimer.Tick += OnRelativeTimeTick;

        _notificationStore.StateChanged += OnNotificationStateChanged;

        RebuildLayout();
        _notificationStore.LoadSavedNotifications();
        RescheduleRelativeTimeTimer();
    }

    public void UpdateVisuals(ThemePalette palette)
    {
        if (_detached)
        {
            return;
        }

        _palette = palette;
        RebuildLayout();
    }

    public void Detach()
    {
        if (_detached)
        {
            return;
        }

        _detached = true;
        _relativeTimeTimer.Stop();
        _relativeTimeTimer.Tick -= OnRelativeTimeTick;
        _notificationStore.StateChanged -= OnNotificationStateChanged;
    }

    private void OnNotificationStateChanged()
    {
        if (_detached)
        {
            return;
        }

        RebuildLayout();
        RescheduleRelativeTimeTimer();
    }

    private void OnRelativeTimeTick(object? sender, object e)
    {
        if (_detached)
        {
            return;
        }

        _notificationStore.RefreshSavedNotificationsLocalizationAndTimes();
        RescheduleRelativeTimeTimer();
    }

    private void RescheduleRelativeTimeTimer()
    {
        var saved = _notificationStore.SavedNotifications;
        if (saved.Count == 0)
        {
            _relativeTimeTimer.Stop();
            return;
        }

        var nowMs = DateTimeOffset.UtcNow.ToUnixTimeMilliseconds();
        var newestMs = saved[0].CreatedAtMs;
        var nextInterval = (nowMs - newestMs) < 60_000
            ? TimeSpan.FromSeconds(1)
            : TimeSpan.FromSeconds(30);

        if (!_relativeTimeTimer.IsEnabled || _relativeTimeTimer.Interval != nextInterval)
        {
            _relativeTimeTimer.Interval = nextInterval;
            if (!_relativeTimeTimer.IsEnabled)
            {
                _relativeTimeTimer.Start();
            }
        }
    }

    private void RebuildLayout()
    {
        var savedScroll = _scrollViewer.VerticalOffset;
        var fontFamily = ThemeBrushHelper.ResolveFontFamily(_settingsStore.Snapshot.Font);
        var entries = _notificationStore.SavedNotifications;
        var hasEntries = entries.Count > 0;
        var clearEnabled = hasEntries && !_notificationStore.IsClearingSavedNotifications;

        var root = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            Padding = new Thickness(16, 0, 16, 16),
        };

        // Header row: section title + "Clear all" text button
        var headerGrid = new Grid
        {
            Padding = new Thickness(8, 8, 8, 4),
        };
        headerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        headerGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        var sectionTitle = new TextBlock
        {
            Text = _localeStore.T("notification_center"),
            FontFamily = fontFamily,
            FontSize = 14,
            FontWeight = FontWeights.SemiBold,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionTitleColor),
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(sectionTitle, 0);
        headerGrid.Children.Add(sectionTitle);

        var clearLabel = new TextBlock
        {
            Text = _localeStore.T("notification_center_clear_all"),
            FontFamily = fontFamily,
            FontSize = 13,
            FontWeight = FontWeights.Medium,
            Foreground = clearEnabled
                ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary)
                : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant, 0.4),
        };
        var clearButton = new Button
        {
            IsEnabled = clearEnabled,
            Padding = new Thickness(8, 4, 8, 4),
            MinHeight = 28,
            CornerRadius = new CornerRadius(6),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            Content = clearLabel,
        };
        clearButton.Resources["ButtonBackgroundPointerOver"] =
            ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.08);
        clearButton.Resources["ButtonBackgroundPressed"] =
            ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.14);
        clearButton.Resources["ButtonBackgroundDisabled"] = new SolidColorBrush(Colors.Transparent);
        clearButton.Click += (_, _) => _onRequestConfirmClear();
        Grid.SetColumn(clearButton, 1);
        headerGrid.Children.Add(clearButton);

        root.Children.Add(headerGrid);

        // Load error card + retry
        if (!_notificationStore.IsNotificationCenterLoaded && _notificationStore.NotificationCenterLoadFailed)
        {
            root.Children.Add(BuildAlertCard(
                _localeStore.T("notification_center_load_failed"),
                NotificationMessageType.Error,
                fontFamily));

            var retryBtn = new Button
            {
                Padding = new Thickness(8, 4, 8, 4),
                MinHeight = 28,
                CornerRadius = new CornerRadius(6),
                BorderThickness = new Thickness(0),
                Background = new SolidColorBrush(Colors.Transparent),
                HorizontalAlignment = HorizontalAlignment.Left,
                Content = new TextBlock
                {
                    Text = _localeStore.T("retry"),
                    FontFamily = fontFamily,
                    FontSize = 13,
                    FontWeight = FontWeights.Medium,
                    Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
                },
            };
            retryBtn.Click += (_, _) => _notificationStore.LoadSavedNotifications();
            root.Children.Add(retryBtn);
        }

        // Clear error card
        if (_notificationStore.NotificationCenterClearFailed)
        {
            root.Children.Add(BuildAlertCard(
                _localeStore.T("notification_center_clear_failed"),
                NotificationMessageType.Error,
                fontFamily));
        }

        // Loading / Empty / Saved notification list
        if (!_notificationStore.IsNotificationCenterLoaded && !_notificationStore.NotificationCenterLoadFailed)
        {
            root.Children.Add(new ProgressBar
            {
                IsIndeterminate = true,
                HorizontalAlignment = HorizontalAlignment.Stretch,
                Margin = new Thickness(0, 14, 0, 14),
            });
        }
        else if (entries.Count == 0)
        {
            root.Children.Add(new TextBlock
            {
                Text = _localeStore.T("notification_center_empty"),
                FontFamily = fontFamily,
                FontSize = 14,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                Margin = new Thickness(8),
            });
        }
        else
        {
            var listStack = new StackPanel
            {
                Orientation = Orientation.Vertical,
                Spacing = 12,
            };

            foreach (var notice in entries)
            {
                var itemStack = new StackPanel
                {
                    Orientation = Orientation.Vertical,
                    Spacing = 4,
                };
                itemStack.Children.Add(new TextBlock
                {
                    Text = notice.RelativeTime,
                    FontFamily = fontFamily,
                    FontSize = 11,
                    Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                    Margin = new Thickness(8, 0, 8, 0),
                });
                itemStack.Children.Add(BuildSavedNoticeCard(notice, fontFamily));
                listStack.Children.Add(itemStack);
            }

            root.Children.Add(listStack);
        }

        _scrollViewer.Content = root;
        if (savedScroll > 0)
        {
            _scrollViewer.UpdateLayout();
            _scrollViewer.ChangeView(null, savedScroll, null, disableAnimation: true);
        }
    }

    private Border BuildSavedNoticeCard(SavedNotificationViewModel notice, FontFamily fontFamily)
    {
        var (icon, iconArgb, _) = ResolveMessageStyle(notice.MessageType);
        var hasMessage = !string.IsNullOrEmpty(notice.Message);

        var grid = new Grid
        {
            ColumnSpacing = 12,
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var iconView = new CrossPasteIconView
        {
            Icon = icon,
            IconSize = 18,
            Foreground = ThemeBrushHelper.BrushFromArgb(iconArgb),
            VerticalAlignment = hasMessage ? VerticalAlignment.Top : VerticalAlignment.Center,
            Margin = hasMessage ? new Thickness(0, 2, 0, 0) : new Thickness(0),
        };
        Grid.SetColumn(iconView, 0);
        grid.Children.Add(iconView);

        var textStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 4,
            VerticalAlignment = VerticalAlignment.Center,
        };
        textStack.Children.Add(new TextBlock
        {
            Text = notice.Title,
            FontFamily = fontFamily,
            FontSize = 14,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
        });
        if (hasMessage)
        {
            textStack.Children.Add(new TextBlock
            {
                Text = notice.Message!,
                FontFamily = fontFamily,
                FontSize = 12,
                Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurfaceVariant),
                TextWrapping = TextWrapping.Wrap,
            });
        }

        Grid.SetColumn(textStack, 1);
        grid.Children.Add(textStack);

        return new Border
        {
            Padding = new Thickness(16),
            CornerRadius = new CornerRadius(12),
            Background = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBackground),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(_palette.Ui.SectionCardBorder),
            BorderThickness = new Thickness(1),
            Child = grid,
        };
    }

    private Border BuildAlertCard(string title, NotificationMessageType messageType, FontFamily fontFamily)
    {
        var (icon, iconArgb, containerArgb) = ResolveMessageStyle(messageType);
        var grid = new Grid
        {
            ColumnSpacing = 12,
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });

        var iconView = new CrossPasteIconView
        {
            Icon = icon,
            IconSize = 16,
            Foreground = ThemeBrushHelper.BrushFromArgb(iconArgb),
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(iconView, 0);
        grid.Children.Add(iconView);

        var label = new TextBlock
        {
            Text = title,
            FontFamily = fontFamily,
            FontSize = 13,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface),
            TextWrapping = TextWrapping.Wrap,
            VerticalAlignment = VerticalAlignment.Center,
        };
        Grid.SetColumn(label, 1);
        grid.Children.Add(label);

        return new Border
        {
            Padding = new Thickness(12),
            CornerRadius = new CornerRadius(10),
            Background = ThemeBrushHelper.BrushFromArgb(containerArgb),
            Child = grid,
        };
    }

    private (CrossPasteIcon Icon, uint IconArgb, uint ContainerArgb) ResolveMessageStyle(
        NotificationMessageType type) => type switch
    {
        NotificationMessageType.Success => (
            CrossPasteIcon.CheckCircleFilled,
            _palette.Success.Color,
            _palette.Success.Container),
        NotificationMessageType.Warning => (
            CrossPasteIcon.WarningFilled,
            _palette.Warning.Color,
            _palette.Warning.Container),
        NotificationMessageType.Error => (
            CrossPasteIcon.ErrorFilled,
            _palette.Scheme.Error,
            _palette.Scheme.ErrorContainer),
        _ => (
            CrossPasteIcon.InfoFilled,
            _palette.Info.Color,
            _palette.Info.Container),
    };
}
