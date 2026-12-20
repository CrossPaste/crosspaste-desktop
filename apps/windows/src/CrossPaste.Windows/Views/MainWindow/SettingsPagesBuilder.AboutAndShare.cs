using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Automation;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Controls.Primitives;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Microsoft.UI.Xaml.Media.Animation;
using Microsoft.UI.Xaml.Media.Imaging;
using Windows.Foundation;
using Windows.System;

namespace CrossPaste.Windows;

internal static partial class SettingsPagesBuilder
{
    // =========================================================================
    // About Page
    // =========================================================================

    private static UIElement BuildAboutView(SettingsPageContext ctx)
    {
        var s = ctx.SettingsStore.Snapshot;
        var fontFamily = ResolveFont(ctx);

        // Mirror macOS `AboutSettingsView` (`VStack(spacing: 0)`) with compact Windows typography
        // spacing so all sections (brand, resources, support, footer) fit cleanly within the
        // 636 epx default content pane without vertical scrolling, while retaining an Auto
        // ScrollViewer fallback for clamped short screens.
        var root = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 0,
            Padding = new Thickness(16, 0, 16, 0),
        };

        // Brand section
        var brandStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            HorizontalAlignment = HorizontalAlignment.Center,
            Margin = new Thickness(0, 4, 0, 12),
        };

        var logoView = new AnimatedCrossPasteLogoView(
            ctx.Palette.BrandGradient,
            size: 60,
            onDebugToggle: () => ctx.SettingsStore.Update(
                new SettingsPatch(EnableDebugMode: !ctx.SettingsStore.Snapshot.EnableDebugMode)));
        ctx.RegisterCleanup(logoView.Detach);
        brandStack.Children.Add(logoView);

        brandStack.Children.Add(new TextBlock
        {
            Text = s.EnableDebugMode ? "CrossPaste [Debug]" : "CrossPaste",
            FontFamily = fontFamily,
            FontSize = 21,
            FontWeight = FontWeights.Bold,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface),
            HorizontalAlignment = HorizontalAlignment.Center,
            Margin = new Thickness(0, 8, 0, 0),
        });

        brandStack.Children.Add(new TextBlock
        {
            Text = $"Version {s.AppVersion}",
            FontFamily = fontFamily,
            FontSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            HorizontalAlignment = HorizontalAlignment.Center,
            Margin = new Thickness(0, 2, 0, 0),
        });

        var socialRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 14,
            HorizontalAlignment = HorizontalAlignment.Center,
            Margin = new Thickness(0, 10, 0, 0),
        };
        socialRow.Children.Add(CreateSocialCircleButton(ctx, CrossPasteIcon.BrandGithub, 18, "GitHub", "https://github.com/CrossPaste"));
        socialRow.Children.Add(CreateSocialCircleButton(ctx, CrossPasteIcon.BrandX, 14, "X", "https://x.com/CrossPaste"));
        socialRow.Children.Add(CreateSocialCircleButton(ctx, CrossPasteIcon.Language, 18, ctx.LocaleStore.T("official_website"), "https://crosspaste.com"));
        brandStack.Children.Add(socialRow);

        root.Children.Add(brandStack);

        // Resources section
        root.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("resources"), topPadding: 0));
        root.Children.Add(CreateSectionCard(ctx,
        [
            CreateCompactAboutNavRow(
                ctx,
                title: ctx.LocaleStore.T("official_website"),
                subtitle: ctx.LocaleStore.T("official_website_desc"),
                icon: CrossPasteIcon.Language,
                iconColor: ctx.Palette.IconColors.Blue,
                onClick: () => Win32Interop.OpenShellTarget("https://crosspaste.com")),
            CreateRowDivider(ctx),
            CreateCompactAboutNavRow(
                ctx,
                title: ctx.LocaleStore.T("getting_started"),
                subtitle: ctx.LocaleStore.T("getting_started_desc"),
                icon: CrossPasteIcon.School,
                iconColor: ctx.Palette.IconColors.Green,
                onClick: () => Win32Interop.OpenShellTarget(CrossPasteWebUrlBuilder.TutorialUrl(ctx.LocaleStore.Snapshot.Locale))),
            CreateRowDivider(ctx),
            CreateCompactAboutNavRow(
                ctx,
                title: ctx.LocaleStore.T("change_log"),
                subtitle: ctx.LocaleStore.T("change_log_desc"),
                icon: CrossPasteIcon.AutoAwesome,
                iconColor: ctx.Palette.IconColors.Purple,
                onClick: () => ctx.Router.NavigateAndClearStack(MainWindowRoute.ChangeLog)),
        ]));

        // Support section
        root.Children.Add(CreateSectionHeader(ctx, ctx.LocaleStore.T("support"), topPadding: 12));
        root.Children.Add(CreateSectionCard(ctx,
        [
            CreateCompactAboutNavRow(
                ctx,
                title: ctx.LocaleStore.T("feedback"),
                subtitle: ctx.LocaleStore.T("feedback_desc"),
                icon: CrossPasteIcon.Feedback,
                iconColor: ctx.Palette.IconColors.Amber,
                onClick: () => Win32Interop.OpenShellTarget("https://github.com/CrossPaste/crosspaste-desktop/issues")),
            CreateRowDivider(ctx),
            CreateCompactAboutNavRow(
                ctx,
                title: ctx.LocaleStore.T("contact_us"),
                subtitle: ctx.LocaleStore.T("contact_us_desc"),
                icon: CrossPasteIcon.Mail,
                iconColor: ctx.Palette.IconColors.Cyan,
                onClick: () => Win32Interop.OpenShellTarget("mailto:support@crosspaste.com")),
        ]));

        // Footer
        var madeWithRow = new StackPanel
        {
            Orientation = Orientation.Horizontal,
            Spacing = 5,
            HorizontalAlignment = HorizontalAlignment.Center,
        };
        madeWithRow.Children.Add(new TextBlock
        {
            Text = "Made with",
            FontFamily = fontFamily,
            FontSize = 11,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
        });
        madeWithRow.Children.Add(new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Favorite,
            IconSize = 12,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Error),
            VerticalAlignment = VerticalAlignment.Center,
        });
        madeWithRow.Children.Add(new TextBlock
        {
            Text = "by CrossPaste Team",
            FontFamily = fontFamily,
            FontSize = 11,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
        });

        var footerStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 4,
            HorizontalAlignment = HorizontalAlignment.Center,
            Margin = new Thickness(0, 12, 0, 10),
        };
        footerStack.Children.Add(madeWithRow);
        footerStack.Children.Add(new TextBlock
        {
            Text = "© 2024 Compile Future",
            FontFamily = fontFamily,
            FontSize = 11,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            HorizontalAlignment = HorizontalAlignment.Center,
        });
        root.Children.Add(footerStack);

        return WrapInScrollViewer(root);
    }

    private static Button CreateCompactAboutNavRow(
        SettingsPageContext ctx,
        string title,
        string? subtitle,
        CrossPasteIcon icon,
        IconColorPair iconColor,
        Action onClick)
    {
        var chevron = new CrossPasteIconView
        {
            Icon = CrossPasteIcon.ChevronRight,
            IconSize = 20,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            VerticalAlignment = VerticalAlignment.Center,
        };

        var body = CreateRowBody(
            ctx,
            title,
            subtitle,
            icon,
            iconColor,
            isSmall: false,
            trailing: chevron,
            verticalPaddingOverride: 8,
            minHeightOverride: 50,
            textSpacingOverride: 2);
        var btn = CreateInteractiveRowButton(ctx, isSmall: true, body);
        btn.MinHeight = 50;
        btn.Click += (_, _) => onClick();
        return btn;
    }

    private static UIElement CreateSocialCircleButton(
        SettingsPageContext ctx,
        CrossPasteIcon icon,
        double iconSize,
        string tooltip,
        string url)
    {
        var iconView = new CrossPasteIconView
        {
            Icon = icon,
            IconSize = iconSize,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
        };

        var border = new Border
        {
            Width = 36,
            Height = 36,
            CornerRadius = new CornerRadius(18),
            Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionCardBackground),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionCardBorder),
            BorderThickness = new Thickness(1),
            Child = iconView,
        };
        ToolTipService.SetToolTip(border, tooltip);

        border.PointerEntered += (_, _) =>
        {
            border.Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.PrimaryContainer);
            border.BorderBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Primary, 0.35);
            iconView.Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Primary);
        };
        border.PointerExited += (_, _) =>
        {
            border.Background = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionCardBackground);
            border.BorderBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionCardBorder);
            iconView.Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant);
        };
        border.Tapped += (_, _) => Win32Interop.OpenShellTarget(url);
        return border;
    }

    // =========================================================================
    // Share Route (`ShareContentView.kt` & `DesktopAppShareService.kt` 1:1)
    // =========================================================================

    private static UIElement BuildShareView(SettingsPageContext ctx)
    {
        var fontFamily = ResolveFont(ctx);
        var payload = ShareService.BuildPayload(ctx.LocaleStore);
        var rows = ShareService.PlatformRows();
        var coordinator = new ShareActionCoordinator(ctx.UiDispatcher);
        ctx.RegisterCleanup(coordinator.CancelPending);

        var root = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 32,
            Padding = new Thickness(32, 32, 32, 32),
        };

        // Card 1: Share text preview (`SettingSectionCard` + `Box(padding = 16)`)
        var previewGrid = new Grid
        {
            Padding = new Thickness(16),
        };
        previewGrid.Children.Add(new TextBlock
        {
            Text = payload.ShareText,
            FontFamily = fontFamily,
            FontSize = 14,
            LineHeight = 20,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurfaceVariant),
            TextWrapping = TextWrapping.Wrap,
            IsTextSelectionEnabled = true,
            Margin = new Thickness(0, 0, 32, 0),
        });
        previewGrid.Children.Add(new CrossPasteIconView
        {
            Icon = CrossPasteIcon.Share,
            IconSize = 24,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.Primary),
            HorizontalAlignment = HorizontalAlignment.Right,
            VerticalAlignment = VerticalAlignment.Top,
        });
        root.Children.Add(CreateSectionCard(ctx, [previewGrid]));

        // Card 2: 4-column × 2-row share platform grid (`SettingSectionCard`)
        var gridRowsStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 24,
            Padding = new Thickness(16),
        };

        foreach (var rowPlatforms in rows)
        {
            var rowGrid = new Grid
            {
                ColumnSpacing = 16,
            };
            for (var col = 0; col < ShareService.PlatformColumns; col++)
            {
                rowGrid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
            }

            for (var col = 0; col < rowPlatforms.Count; col++)
            {
                var spec = rowPlatforms[col];
                var tile = BuildSharePlatformButton(ctx, spec, fontFamily, () =>
                {
                    _ = coordinator.StartAsync(
                        platform: spec.Platform,
                        payload: payload,
                        copySuccessfulTitle: ctx.LocaleStore.T("copy_successful"),
                        failedToOpenLinkTitle: ctx.LocaleStore.T("failed_to_open_link"),
                        failedToOpenEmailTitle: ctx.LocaleStore.T("failed_to_open_email_client"),
                        copyLocalOnlyText: text => Win32Interop.CopyPlainTextToClipboard(ctx.OwnerHwnd, text, localOnly: true),
                        notify: (title, message, type) => ctx.NotificationStore.PushLocal(
                            title: title,
                            message: message,
                            messageType: type),
                        openUrl: Win32Interop.TryOpenShellTarget);
                });
                Grid.SetColumn(tile, col);
                rowGrid.Children.Add(tile);
            }

            gridRowsStack.Children.Add(rowGrid);
        }

        root.Children.Add(CreateSectionCard(ctx, [gridRowsStack]));
        return WrapInScrollViewer(root);
    }

    private static Button BuildSharePlatformButton(
        SettingsPageContext ctx,
        SharePlatformSpec spec,
        FontFamily fontFamily,
        Action onClick)
    {
        var iconView = new CrossPasteIconView
        {
            Icon = SharePlatformIcon(spec.Platform),
            IconSize = 32,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };
        if (spec.IconTintArgb is uint tintArgb)
        {
            iconView.Foreground = ThemeBrushHelper.BrushFromArgb(tintArgb);
        }

        var badge = new Border
        {
            Width = 60,
            Height = 60,
            CornerRadius = new CornerRadius(16),
            Background = ThemeBrushHelper.BrushFromArgb(spec.BadgeBackgroundArgb),
            HorizontalAlignment = HorizontalAlignment.Center,
            Child = iconView,
        };

        var label = new TextBlock
        {
            Text = spec.PlatformName,
            FontFamily = fontFamily,
            FontSize = 12,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Ui.SectionTitleColor),
            TextTrimming = TextTrimming.CharacterEllipsis,
            MaxLines = 1,
            HorizontalAlignment = HorizontalAlignment.Center,
        };

        var stack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 8,
            HorizontalAlignment = HorizontalAlignment.Center,
            Padding = new Thickness(0, 8, 0, 8),
        };
        stack.Children.Add(badge);
        stack.Children.Add(label);

        var button = new Button
        {
            Tag = $"share-platform:{spec.Platform}",
            HorizontalAlignment = HorizontalAlignment.Stretch,
            HorizontalContentAlignment = HorizontalAlignment.Center,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(12),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            Content = stack,
        };
        AutomationProperties.SetName(button, spec.PlatformName);
        var hoverBrush = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface, 0.06);
        button.Resources["ButtonBackgroundPointerOver"] = hoverBrush;
        button.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(ctx.Palette.Scheme.OnSurface, 0.10);
        button.PointerEntered += (_, _) => button.Background = hoverBrush;
        button.PointerExited += (_, _) => button.Background = new SolidColorBrush(Colors.Transparent);
        button.Click += (_, _) => onClick();
        return button;
    }

    private static CrossPasteIcon SharePlatformIcon(SharePlatform platform) => platform switch
    {
        SharePlatform.X => CrossPasteIcon.BrandX,
        SharePlatform.Weibo => CrossPasteIcon.BrandWeibo,
        SharePlatform.Facebook => CrossPasteIcon.BrandFacebook,
        SharePlatform.Reddit => CrossPasteIcon.BrandReddit,
        SharePlatform.LinkedIn => CrossPasteIcon.BrandLinkedin,
        SharePlatform.Telegram => CrossPasteIcon.BrandTelegram,
        SharePlatform.Mail => CrossPasteIcon.CustomMail,
        SharePlatform.Clipboard => CrossPasteIcon.ContentPaste,
        _ => CrossPasteIcon.Share,
    };
}
