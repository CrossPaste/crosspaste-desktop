using CrossPaste.Core;
using CrossPaste.FFI;
using CrossPaste.Windows.Icons;
using Microsoft.UI;
using Microsoft.UI.Text;
using Microsoft.UI.Xaml;
using Microsoft.UI.Xaml.Controls;
using Microsoft.UI.Xaml.Input;
using Microsoft.UI.Xaml.Media;
using Windows.System;

namespace CrossPaste.Windows;

/// <summary>
/// Semantic dialog button emphasis matching Kotlin <c>DialogButtonType.kt</c> and macOS
/// <c>CrossPasteDialogButtonType</c>.
/// </summary>
internal enum CrossPasteDialogButtonType
{
    Text,
    Filled,
    Tonal,
    Error,
    ErrorText,
}

/// <summary>
/// Handle to a created <see cref="DialogComponents.CreateDialogButton"/> allowing dynamic updates to
/// enabled and loading states without rebuilding the modal tree.
/// </summary>
internal sealed class DialogButtonHandle
{
    private readonly ThemePalette _palette;
    private readonly CrossPasteDialogButtonType _type;
    private readonly TextBlock _label;
    private readonly ProgressRing _spinner;
    private bool _isEnabled;
    private bool _isLoading;

    public DialogButtonHandle(
        Button button,
        TextBlock label,
        ProgressRing spinner,
        ThemePalette palette,
        CrossPasteDialogButtonType type,
        bool isEnabled,
        bool isLoading)
    {
        Button = button;
        _label = label;
        _spinner = spinner;
        _palette = palette;
        _type = type;
        _isEnabled = isEnabled;
        _isLoading = isLoading;
        ApplyVisualState();
    }

    public Button Button { get; }

    public bool IsEnabled
    {
        get => _isEnabled;
        set
        {
            if (_isEnabled != value)
            {
                _isEnabled = value;
                ApplyVisualState();
            }
        }
    }

    public bool IsLoading
    {
        get => _isLoading;
        set
        {
            if (_isLoading != value)
            {
                _isLoading = value;
                ApplyVisualState();
            }
        }
    }

    public string Title
    {
        get => _label.Text;
        set => _label.Text = value;
    }

    private void ApplyVisualState()
    {
        var effectiveEnabled = _isEnabled && !_isLoading;
        Button.IsEnabled = effectiveEnabled;

        _label.Opacity = _isLoading ? 0.0 : 1.0;
        _spinner.IsActive = _isLoading;
        _spinner.Visibility = _isLoading ? Visibility.Visible : Visibility.Collapsed;

        var bgBrush = ResolveBackgroundBrush(effectiveEnabled);
        var fgBrush = ResolveForegroundBrush(effectiveEnabled || _isLoading);
        var hoverBrush = ResolveHoverBrush(effectiveEnabled, bgBrush);

        Button.Background = bgBrush;
        Button.Resources["ButtonBackgroundPointerOver"] = hoverBrush;
        Button.Resources["ButtonBackgroundPressed"] = hoverBrush;
        Button.Resources["ButtonBackgroundDisabled"] = bgBrush;
        _label.Foreground = fgBrush;
        _spinner.Foreground = fgBrush;
    }

    private Brush ResolveBackgroundBrush(bool effectiveEnabled) => _type switch
    {
        CrossPasteDialogButtonType.Text or CrossPasteDialogButtonType.ErrorText => new SolidColorBrush(Colors.Transparent),
        CrossPasteDialogButtonType.Filled => effectiveEnabled
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary)
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.12),
        CrossPasteDialogButtonType.Tonal => effectiveEnabled
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SecondaryContainer)
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.12),
        CrossPasteDialogButtonType.Error => effectiveEnabled
            ? ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error)
            : ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.12),
        _ => new SolidColorBrush(Colors.Transparent),
    };

    private Brush ResolveForegroundBrush(bool activeOrLoading)
    {
        if (!activeOrLoading)
        {
            return ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSurface, 0.38);
        }

        return _type switch
        {
            CrossPasteDialogButtonType.Text => ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
            CrossPasteDialogButtonType.ErrorText => ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error),
            CrossPasteDialogButtonType.Filled => ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnPrimary),
            CrossPasteDialogButtonType.Tonal => ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnSecondaryContainer),
            CrossPasteDialogButtonType.Error => ThemeBrushHelper.BrushFromArgb(_palette.Scheme.OnError),
            _ => ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary),
        };
    }

    private Brush ResolveHoverBrush(bool effectiveEnabled, Brush baseBrush)
    {
        if (!effectiveEnabled)
        {
            return baseBrush;
        }

        return _type switch
        {
            CrossPasteDialogButtonType.Text => ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.08),
            CrossPasteDialogButtonType.ErrorText => ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error, 0.08),
            CrossPasteDialogButtonType.Filled => ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Primary, 0.90),
            CrossPasteDialogButtonType.Tonal => ThemeBrushHelper.BrushFromArgb(_palette.Scheme.SecondaryContainer, 0.85),
            CrossPasteDialogButtonType.Error => ThemeBrushHelper.BrushFromArgb(_palette.Scheme.Error, 0.90),
            _ => baseBrush,
        };
    }
}

/// <summary>
/// Handle to a created dialog text field.
/// </summary>
internal sealed record DialogTextFieldHandle(Border Container, TextBox Input);

/// <summary>
/// Shared NativeAOT-compatible WinUI 3 dialog controls matching Kotlin <c>DialogActionButton.kt</c>,
/// <c>PortTextField.kt</c>, and macOS <c>DialogComponents.swift</c>.
/// </summary>
internal static class DialogComponents
{
    public const double StandardDialogWidth = 380.0;
    public const double DialogCornerRadius = 24.0;

    public static DialogButtonHandle CreateDialogButton(
        ThemePalette palette,
        string? fontUri,
        string title,
        CrossPasteDialogButtonType type,
        Action onClick,
        bool isEnabled = true,
        bool isLoading = false,
        bool compact = false)
    {
        var isTextStyle = type is CrossPasteDialogButtonType.Text or CrossPasteDialogButtonType.ErrorText;
        var buttonHeight = compact ? 34.0 : 40.0;
        var horizontalPadding = compact
            ? (isTextStyle ? 14.0 : 18.0)
            : (isTextStyle ? 12.0 : 24.0);
        var label = new TextBlock
        {
            Text = title,
            FontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri),
            FontSize = compact ? 13 : 14,
            FontWeight = compact && !isTextStyle
                ? FontWeights.SemiBold
                : FontWeights.Medium,
            MaxLines = 1,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };

        var spinner = new ProgressRing
        {
            Width = 16,
            Height = 16,
            IsActive = isLoading,
            Visibility = isLoading ? Visibility.Visible : Visibility.Collapsed,
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
        };

        var contentGrid = new Grid();
        contentGrid.Children.Add(label);
        contentGrid.Children.Add(spinner);

        var button = new Button
        {
            MinWidth = isTextStyle ? 56 : 72,
            MinHeight = buttonHeight,
            Height = buttonHeight,
            Padding = new Thickness(horizontalPadding, 0, horizontalPadding, 0),
            CornerRadius = new CornerRadius(buttonHeight / 2.0),
            BorderThickness = new Thickness(0),
            Content = contentGrid,
        };

        var handle = new DialogButtonHandle(button, label, spinner, palette, type, isEnabled, isLoading);
        button.Click += (_, _) =>
        {
            if (handle.IsEnabled && !handle.IsLoading)
            {
                onClick();
            }
        };
        return handle;
    }

    public static DialogTextFieldHandle CreateDialogTextField(
        ThemePalette palette,
        string? fontUri,
        string label,
        string placeholder,
        string initialText,
        bool isMonospaced = false,
        Action<string>? onTextChanged = null,
        Action? onSubmit = null,
        FrameworkElement? trailing = null)
    {
        var fontFamily = isMonospaced
            ? new FontFamily("Consolas, Cascadia Mono, Courier New")
            : ThemeBrushHelper.ResolveFontFamily(fontUri);

        var labelBlock = new TextBlock
        {
            Text = label,
            FontFamily = ThemeBrushHelper.ResolveFontFamily(fontUri),
            FontSize = 11,
            FontWeight = FontWeights.Medium,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
            MaxLines = 1,
        };

        var input = new TextBox
        {
            Text = initialText,
            PlaceholderText = placeholder,
            FontFamily = fontFamily,
            FontSize = 14,
            Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface),
            Background = new SolidColorBrush(Colors.Transparent),
            BorderThickness = new Thickness(0),
            Padding = new Thickness(0, 2, 0, 0),
            MinHeight = 24,
            MinWidth = 0,
            HorizontalAlignment = HorizontalAlignment.Stretch,
            VerticalAlignment = VerticalAlignment.Center,
        };
        input.Resources["TextControlBackgroundPointerOver"] = new SolidColorBrush(Colors.Transparent);
        input.Resources["TextControlBackgroundFocused"] = new SolidColorBrush(Colors.Transparent);
        input.Resources["TextControlBorderBrush"] = new SolidColorBrush(Colors.Transparent);
        input.Resources["TextControlBorderBrushPointerOver"] = new SolidColorBrush(Colors.Transparent);
        input.Resources["TextControlBorderBrushFocused"] = new SolidColorBrush(Colors.Transparent);

        var fieldStack = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 1,
            VerticalAlignment = VerticalAlignment.Center,
        };
        fieldStack.Children.Add(labelBlock);
        fieldStack.Children.Add(input);

        var grid = new Grid
        {
            ColumnSpacing = 8,
            VerticalAlignment = VerticalAlignment.Center,
        };
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = new GridLength(1, GridUnitType.Star) });
        grid.ColumnDefinitions.Add(new ColumnDefinition { Width = GridLength.Auto });

        Grid.SetColumn(fieldStack, 0);
        grid.Children.Add(fieldStack);
        if (trailing is not null)
        {
            Grid.SetColumn(trailing, 1);
            grid.Children.Add(trailing);
        }

        var container = new Border
        {
            Height = 56,
            Padding = new Thickness(14, 6, 12, 6),
            CornerRadius = new CornerRadius(12),
            Background = ThemeBrushHelper.BrushFromArgb(palette.Scheme.SurfaceContainer),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant),
            BorderThickness = new Thickness(1),
            Child = grid,
        };

        input.GotFocus += (_, _) =>
        {
            container.BorderBrush = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary);
            container.BorderThickness = new Thickness(1.5);
            labelBlock.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.Primary);
        };
        input.LostFocus += (_, _) =>
        {
            container.BorderBrush = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant);
            container.BorderThickness = new Thickness(1);
            labelBlock.Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant);
        };
        input.TextChanged += (_, _) => onTextChanged?.Invoke(input.Text);
        input.KeyDown += (_, e) =>
        {
            if (e.Key == VirtualKey.Enter && onSubmit is not null)
            {
                e.Handled = true;
                onSubmit();
            }
        };
        container.Tapped += (_, _) => _ = input.Focus(FocusState.Programmatic);

        return new DialogTextFieldHandle(container, input);
    }

    public static DialogTextFieldHandle CreateDialogPortField(
        ThemePalette palette,
        string? fontUri,
        string label,
        string initialPort,
        Action<string> onPortChanged,
        Action? onSubmit = null,
        string placeholder = "13129")
    {
        TextBox? portInput = null;
        var suppressChange = false;

        void StepPort(int delta)
        {
            if (portInput is null)
            {
                return;
            }

            if (int.TryParse(portInput.Text.Trim(), out var current))
            {
                var next = Math.Clamp(current + delta, DevicesInputValidation.MinPort, DevicesInputValidation.MaxPort);
                portInput.Text = next.ToString();
            }
            else
            {
                var fallback = int.TryParse(placeholder, out var p) ? p : 13129;
                portInput.Text = Math.Clamp(fallback, DevicesInputValidation.MinPort, DevicesInputValidation.MaxPort).ToString();
            }
        }

        var upBtn = CreateStepperButton(palette, CrossPasteIcon.KeyboardArrowUp, () => StepPort(+1));
        var downBtn = CreateStepperButton(palette, CrossPasteIcon.KeyboardArrowDown, () => StepPort(-1));
        var stepper = new StackPanel
        {
            Orientation = Orientation.Vertical,
            Spacing = 2,
            VerticalAlignment = VerticalAlignment.Center,
        };
        stepper.Children.Add(upBtn);
        stepper.Children.Add(downBtn);

        var handle = CreateDialogTextField(
            palette: palette,
            fontUri: fontUri,
            label: label,
            placeholder: placeholder,
            initialText: initialPort,
            isMonospaced: true,
            onTextChanged: raw =>
            {
                if (suppressChange || portInput is null)
                {
                    return;
                }

                var sanitized = DevicesInputValidation.SanitizePortInput(raw);
                if (!string.Equals(sanitized, raw, StringComparison.Ordinal))
                {
                    suppressChange = true;
                    try
                    {
                        var caret = Math.Min(sanitized.Length, portInput.SelectionStart);
                        portInput.Text = sanitized;
                        portInput.SelectionStart = caret;
                    }
                    finally
                    {
                        suppressChange = false;
                    }
                }

                onPortChanged(sanitized);
            },
            onSubmit: onSubmit,
            trailing: stepper);

        portInput = handle.Input;
        return handle;
    }

    private static Button CreateStepperButton(ThemePalette palette, CrossPasteIcon icon, Action onClick)
    {
        var btn = new Button
        {
            Width = 24,
            Height = 18,
            MinWidth = 24,
            MinHeight = 18,
            Padding = new Thickness(0),
            CornerRadius = new CornerRadius(4),
            BorderThickness = new Thickness(0),
            Background = new SolidColorBrush(Colors.Transparent),
            Content = new CrossPasteIconView
            {
                Icon = icon,
                IconSize = 14,
                Foreground = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurfaceVariant),
            },
        };
        btn.Resources["ButtonBackgroundPointerOver"] = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface, 0.08);
        btn.Resources["ButtonBackgroundPressed"] = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OnSurface, 0.14);
        btn.Click += (_, _) => onClick();
        return btn;
    }

    public static Border CreateModalCard(
        ThemePalette palette,
        UIElement content,
        double width = StandardDialogWidth,
        uint? backgroundArgb = null,
        double cornerRadius = DialogCornerRadius,
        double padding = 20.0,
        bool showBorder = true)
    {
        var card = new Border
        {
            Width = width,
            Padding = new Thickness(padding),
            CornerRadius = new CornerRadius(cornerRadius),
            Background = ThemeBrushHelper.BrushFromArgb(backgroundArgb ?? palette.Scheme.Surface),
            BorderBrush = ThemeBrushHelper.BrushFromArgb(palette.Scheme.OutlineVariant, palette.IsDark ? 0.6 : 0.35),
            BorderThickness = new Thickness(showBorder ? 1 : 0),
            HorizontalAlignment = HorizontalAlignment.Center,
            VerticalAlignment = VerticalAlignment.Center,
            Child = content,
        };
        card.Tapped += (_, e) => e.Handled = true;
        return card;
    }
}
