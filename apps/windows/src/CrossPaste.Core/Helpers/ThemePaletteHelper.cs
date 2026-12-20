using CrossPaste.FFI;

namespace CrossPaste.Core;

/// <summary>
/// Resolves shared Rust <see cref="ThemePalette"/> tokens and paste-type colors for Windows UI,
/// matching Kotlin <c>CrossPasteColor.kt</c>, <c>AppUIColors.kt</c>, and <c>PasteTypeColors.kt</c>.
/// </summary>
public static class ThemePaletteHelper
{
    public static ThemePalette Resolve(ThemeMode mode, bool isSystemDark)
    {
        try
        {
            return CrosspasteFfiMethods.ResolveThemePalette(mode, isSystemDark);
        }
        catch (Exception ex) when (
            ex is DllNotFoundException
            || (ex is TypeInitializationException tie
                && tie.InnerException is DllNotFoundException or EntryPointNotFoundException))
        {
            var isDark = ResolveIsDark(mode, isSystemDark);
            return CreateFallbackPalette(isDark);
        }
    }

    public static bool ResolveIsDark(ThemeMode mode, bool isSystemDark) => mode switch
    {
        ThemeMode.Light => false,
        ThemeMode.Dark => true,
        _ => isSystemDark,
    };

    /// <summary>
    /// Microsoft's recommended luminance heuristic for Windows <c>UISettings.GetColorValue(UIColorType.Foreground)</c>:
    /// a light foreground color indicates the OS is currently in Dark mode.
    /// </summary>
    public static bool IsLightForegroundRgb(byte r, byte g, byte b) =>
        (5 * g + 2 * r + b) > (8 * 128);

    /// <summary>
    /// Interprets Windows registry <c>HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize\AppsUseLightTheme</c>:
    /// <c>0</c> means Dark mode, non-zero means Light mode, <c>null</c> means unknown.
    /// </summary>
    public static bool? IsAppsUseLightThemeDark(int? appsUseLightTheme) =>
        appsUseLightTheme.HasValue ? appsUseLightTheme.Value == 0 : null;

    public static uint HeaderBackgroundArgb(ThemePalette palette, PasteKind kind) => kind switch
    {
        PasteKind.Color => palette.PasteTypeSideBar.Color,
        PasteKind.File => palette.PasteTypeSideBar.File,
        PasteKind.Html => palette.PasteTypeSideBar.Html,
        PasteKind.Image => palette.PasteTypeSideBar.Image,
        PasteKind.Rtf => palette.PasteTypeSideBar.Rtf,
        PasteKind.Text => palette.PasteTypeSideBar.Text,
        PasteKind.Url => palette.PasteTypeSideBar.Url,
        _ => palette.IsDark ? 0xFF20_252Fu : 0xFFEB_EEF3u,
    };

    /// <summary>
    /// Resolves contrast-verified (&gt;= 4.5:1) title and subtitle colors for a source-recognized
    /// header painted with <paramref name="backgroundArgb"/>, sourced from
    /// <c>crosspaste-ui-core::theme</c> with a managed offline fallback.
    /// </summary>
    public static SourceCardHeaderTextColors SourceCardHeaderTextColors(
        uint backgroundArgb,
        double preferredSubtitleAlpha)
    {
        try
        {
            return CrosspasteFfiMethods.SourceCardHeaderTextColors(backgroundArgb, preferredSubtitleAlpha);
        }
        catch (Exception ex) when (
            ex is DllNotFoundException
            || (ex is TypeInitializationException tie
                && tie.InnerException is DllNotFoundException or EntryPointNotFoundException))
        {
            return CreateSourceCardHeaderTextColors(backgroundArgb, preferredSubtitleAlpha);
        }
    }

    public static SourceCardHeaderTextColors CreateSourceCardHeaderTextColors(
        uint backgroundArgb,
        double preferredSubtitleAlpha)
    {
        const double MinContrast = 4.5;
        const uint BlackArgb = 0xFF00_0000u;
        const uint WhiteArgb = 0xFFFF_FFFFu;

        static double SrgbToLinear(double c) =>
            c <= 0.04045 ? c / 12.92 : Math.Pow((c + 0.055) / 1.055, 2.4);

        static double RelativeLuminance(uint argb)
        {
            var r = ((argb >> 16) & 0xFF) / 255.0;
            var g = ((argb >> 8) & 0xFF) / 255.0;
            var b = (argb & 0xFF) / 255.0;
            return 0.2126 * SrgbToLinear(r) + 0.7152 * SrgbToLinear(g) + 0.0722 * SrgbToLinear(b);
        }

        static double Contrast(uint a, uint b)
        {
            var l1 = RelativeLuminance(a);
            var l2 = RelativeLuminance(b);
            return (Math.Max(l1, l2) + 0.05) / (Math.Min(l1, l2) + 0.05);
        }

        static uint CompositeOverOpaque(uint fgWithAlpha, uint opaqueBg)
        {
            var fa = ((fgWithAlpha >> 24) & 0xFF) / 255.0;
            if (fa >= 1.0) return fgWithAlpha;
            if (fa <= 0.0) return opaqueBg;
            var fr = ((fgWithAlpha >> 16) & 0xFF) / 255.0;
            var fg = ((fgWithAlpha >> 8) & 0xFF) / 255.0;
            var fb = (fgWithAlpha & 0xFF) / 255.0;
            var br = ((opaqueBg >> 16) & 0xFF) / 255.0;
            var bg = ((opaqueBg >> 8) & 0xFF) / 255.0;
            var bb = (opaqueBg & 0xFF) / 255.0;
            var outR = (uint)Math.Round(Math.Clamp(fr * fa + br * (1.0 - fa), 0.0, 1.0) * 255.0, MidpointRounding.AwayFromZero);
            var outG = (uint)Math.Round(Math.Clamp(fg * fa + bg * (1.0 - fa), 0.0, 1.0) * 255.0, MidpointRounding.AwayFromZero);
            var outB = (uint)Math.Round(Math.Clamp(fb * fa + bb * (1.0 - fa), 0.0, 1.0) * 255.0, MidpointRounding.AwayFromZero);
            return 0xFF00_0000u | (outR << 16) | (outG << 8) | outB;
        }

        var opaqueBg = backgroundArgb | 0xFF00_0000u;
        var titleColor = Contrast(opaqueBg, BlackArgb) > Contrast(opaqueBg, WhiteArgb)
            ? BlackArgb
            : WhiteArgb;

        var startAlpha = double.IsFinite(preferredSubtitleAlpha)
            ? Math.Clamp(preferredSubtitleAlpha, 0.0, 1.0)
            : 1.0;
        var startByte = (uint)Math.Round(startAlpha * 255.0, MidpointRounding.AwayFromZero);
        var initial = CompositeOverOpaque((startByte << 24) | (titleColor & 0x00FF_FFFFu), opaqueBg);
        if (Contrast(initial, opaqueBg) >= MinContrast)
        {
            return new SourceCardHeaderTextColors(titleColor, initial);
        }

        var lo = startByte;
        var hi = 255u;
        var best = titleColor;
        while (lo <= hi)
        {
            var mid = lo + (hi - lo) / 2;
            var candidate = CompositeOverOpaque((mid << 24) | (titleColor & 0x00FF_FFFFu), opaqueBg);
            if (Contrast(candidate, opaqueBg) >= MinContrast)
            {
                best = candidate;
                if (mid == 0) break;
                hi = mid - 1;
            }
            else
            {
                lo = mid + 1;
            }
        }

        return new SourceCardHeaderTextColors(titleColor, best);
    }

    /// <summary>
    /// Resolves the fallback card/detail header visual style (Quiet Tinted Surface + floating
    /// app-style solid squircle badge) from <c>crosspaste-ui-core::theme</c>, with a managed
    /// fallback for offline unit tests running without <c>crosspaste_ffi.dll</c>.
    /// </summary>
    public static FallbackCardHeaderStyle FallbackCardHeaderStyle(PasteKind kind, bool isDark)
    {
        try
        {
            return CrosspasteFfiMethods.FallbackCardHeaderStyle(kind, isDark);
        }
        catch (Exception ex) when (
            ex is DllNotFoundException
            || (ex is TypeInitializationException tie
                && tie.InnerException is DllNotFoundException or EntryPointNotFoundException))
        {
            return CreateFallbackCardHeaderStyle(kind, isDark);
        }
    }

    public static FallbackCardHeaderStyle CreateFallbackCardHeaderStyle(PasteKind kind, bool isDark)
    {
        var (badgeTop, badgeBottom) = kind switch
        {
            PasteKind.Text => (0xFF4B_8DF8u, 0xFF25_63EBu),
            PasteKind.Image => (0xFFF2_5779u, 0xFFD4_2A54u),
            PasteKind.File => (0xFF6E_72F5u, 0xFF4C_44DEu),
            PasteKind.Url => (0xFF16_A378u, 0xFF05_855Cu),
            PasteKind.Color => (0xFFB0_58F5u, 0xFF8E_2EE3u),
            PasteKind.Html => (0xFFE8_721Eu, 0xFFCA_4E0Eu),
            PasteKind.Rtf => (0xFF11_9DB5u, 0xFF06_7F9Bu),
            _ => (0xFF76_859Bu, 0xFF52_6075u),
        };

        if (!isDark)
        {
            var (bgTop, bgBottom, divider) = kind switch
            {
                PasteKind.Text => (0xFFF1_F6FFu, 0xFFE8_F0FEu, 0xFFD8_E6FCu),
                PasteKind.Image => (0xFFFF_F2F5u, 0xFFFD_E9EEu, 0xFFF7_D5DEu),
                PasteKind.File => (0xFFF2_F3FFu, 0xFFE9_EBFEu, 0xFFDA_DDFBu),
                PasteKind.Url => (0xFFED_FAF5u, 0xFFE3_F6EEu, 0xFFCC_EDE0u),
                PasteKind.Color => (0xFFF7_F1FFu, 0xFFF1_E7FEu, 0xFFE5_D4FBu),
                PasteKind.Html => (0xFFFF_F5ECu, 0xFFFD_EDE0u, 0xFFF7_DEC6u),
                PasteKind.Rtf => (0xFFED_F9FCu, 0xFFE3_F4F8u, 0xFFCA_EAF1u),
                _ => (0xFFF3_F5F8u, 0xFFEB_EEF3u, 0xFFDD_E2EAu),
            };
            return new FallbackCardHeaderStyle(
                BgTop: bgTop,
                BgBottom: bgBottom,
                TitleColor: 0xFF14_1922u,
                SubtitleColor: 0xFF5E_697Bu,
                DividerColor: divider,
                BadgeBgTop: badgeTop,
                BadgeBgBottom: badgeBottom,
                BadgeBorder: 0x29FF_FFFFu,
                BadgeIconColor: 0xFFFF_FFFFu);
        }

        var (darkTop, darkBottom, darkDivider) = kind switch
        {
            PasteKind.Text => (0xFF20_2D42u, 0xFF1A_2537u, 0xFF2D_405Eu),
            PasteKind.Image => (0xFF37_212Bu, 0xFF2E_1B23u, 0xFF4F_2F3Du),
            PasteKind.File => (0xFF26_2845u, 0xFF1F_213Au, 0xFF37_3A63u),
            PasteKind.Url => (0xFF19_332Du, 0xFF14_2A25u, 0xFF24_4A41u),
            PasteKind.Color => (0xFF31_2240u, 0xFF28_1C35u, 0xFF47_315Cu),
            PasteKind.Html => (0xFF39_271Cu, 0xFF30_2017u, 0xFF52_3828u),
            PasteKind.Rtf => (0xFF19_313Bu, 0xFF14_2831u, 0xFF24_4654u),
            _ => (0xFF27_2D38u, 0xFF20_252Fu, 0xFF38_404Fu),
        };
        return new FallbackCardHeaderStyle(
            BgTop: darkTop,
            BgBottom: darkBottom,
            TitleColor: 0xFFF4_F7FBu,
            SubtitleColor: 0xFF9A_A7BAu,
            DividerColor: darkDivider,
            BadgeBgTop: badgeTop,
            BadgeBgBottom: badgeBottom,
            BadgeBorder: 0x30FF_FFFFu,
            BadgeIconColor: 0xFFFF_FFFFu);
    }

    public static IconColorPair DefaultTypeIconColors(ThemePalette palette, PasteKind kind) => kind switch
    {
        PasteKind.Text => palette.PasteTypeIcons.Text,
        PasteKind.Image => palette.PasteTypeIcons.Image,
        PasteKind.File => palette.PasteTypeIcons.File,
        PasteKind.Url => palette.PasteTypeIcons.Url,
        PasteKind.Color => palette.PasteTypeIcons.Color,
        PasteKind.Html => palette.PasteTypeIcons.Html,
        PasteKind.Rtf => palette.PasteTypeIcons.Rtf,
        _ => palette.IsDark
            ? new IconColorPair(BgColor: 0xFF33_3E4Fu, Color: 0xFFCB_D5E1u)
            : new IconColorPair(BgColor: 0xFFF1_F5F9u, Color: 0xFF47_5569u),
    };

    /// <summary>
    /// Managed fallback palette matching <c>crosspaste-ui-core::theme</c> for offline unit tests
    /// running without <c>crosspaste_ffi.dll</c>.
    /// </summary>
    public static ThemePalette CreateFallbackPalette(bool isDark)
    {
        var scheme = isDark
            ? new ThemeColorScheme(
                Primary: 0xFF9E_CAFFu, OnPrimary: 0xFF00_3258u,
                PrimaryContainer: 0xFF00_497Du, OnPrimaryContainer: 0xFFD1_E4FFu,
                Secondary: 0xFFBB_C7DBu, OnSecondary: 0xFF25_3140u,
                SecondaryContainer: 0xFF3B_4858u, OnSecondaryContainer: 0xFFD7_E3F7u,
                Tertiary: 0xFFD6_BEE4u, OnTertiary: 0xFF3B_2948u,
                TertiaryContainer: 0xFF52_3F5Fu, OnTertiaryContainer: 0xFFF2_DAFFu,
                Error: 0xFFFF_B4ABu, OnError: 0xFF69_0005u,
                ErrorContainer: 0xFF93_000Au, OnErrorContainer: 0xFFFF_DAD6u,
                Background: 0xFF1A_1C1Eu, OnBackground: 0xFFE2_E2E6u,
                Surface: 0xFF1A_1C1Eu, OnSurface: 0xFFE2_E2E6u,
                SurfaceVariant: 0xFF43_474Eu, OnSurfaceVariant: 0xFFC3_C7CFu,
                Outline: 0xFF8D_9199u, OutlineVariant: 0xFF43_474Eu,
                Scrim: 0xFF00_0000u, InverseSurface: 0xFFE2_E2E6u,
                InverseOnSurface: 0xFF2F_3033u, InversePrimary: 0xFF00_61A4u,
                SurfaceDim: 0xFF12_1316u, SurfaceBright: 0xFF38_393Cu,
                SurfaceContainerLowest: 0xFF0C_0E11u, SurfaceContainerLow: 0xFF1A_1C1Eu,
                SurfaceContainer: 0xFF1E_2022u, SurfaceContainerHigh: 0xFF28_2A2Du,
                SurfaceContainerHighest: 0xFF33_3538u)
            : new ThemeColorScheme(
                Primary: 0xFF00_61A4u, OnPrimary: 0xFFFF_FFFFu,
                PrimaryContainer: 0xFFD1_E4FFu, OnPrimaryContainer: 0xFF00_1D36u,
                Secondary: 0xFF53_5F70u, OnSecondary: 0xFFFF_FFFFu,
                SecondaryContainer: 0xFFD7_E3F7u, OnSecondaryContainer: 0xFF10_1C2Bu,
                Tertiary: 0xFF6B_5778u, OnTertiary: 0xFFFF_FFFFu,
                TertiaryContainer: 0xFFF2_DAFFu, OnTertiaryContainer: 0xFF25_1431u,
                Error: 0xFFBA_1A1Au, OnError: 0xFFFF_FFFFu,
                ErrorContainer: 0xFFFF_DAD6u, OnErrorContainer: 0xFF41_0002u,
                Background: 0xFFFD_FCFFu, OnBackground: 0xFF1A_1C1Eu,
                Surface: 0xFFFD_FCFFu, OnSurface: 0xFF1A_1C1Eu,
                SurfaceVariant: 0xFFDF_E2EBu, OnSurfaceVariant: 0xFF43_474Eu,
                Outline: 0xFF73_777Fu, OutlineVariant: 0xFFC3_C7CFu,
                Scrim: 0xFF00_0000u, InverseSurface: 0xFF2F_3033u,
                InverseOnSurface: 0xFFF1_F0F4u, InversePrimary: 0xFF9E_CAFFu,
                SurfaceDim: 0xFFDD_D9E0u, SurfaceBright: 0xFFFD_FCFFu,
                SurfaceContainerLowest: 0xFFFF_FFFFu, SurfaceContainerLow: 0xFFF7_F5FAu,
                SurfaceContainer: 0xFFF1_EFF4u, SurfaceContainerHigh: 0xFFEB_E9EEu,
                SurfaceContainerHighest: 0xFFE5_E3E8u);

        var ui = isDark
            ? new AppUiColors(
                AppBackground: 0xFF18_1A1Du, ContentBackground: 0xFF1E_2024u,
                SectionCardBackground: 0xFF25_282Cu, SidebarBackground: 0xFF1A_1C1Eu,
                SectionCardBorder: 0xFF3A_3D42u, SectionTitleColor: 0xFF9E_A3ABu,
                GeneralBackground: 0xFF20_2225u, LightBorderColor: 0xFF3E_4147u,
                ImportantColor: 0xFF57_8FCAu, MenuBackground: 0xFF28_2A2Du,
                PasteBackground: 0xFF24_262Au, PasteShimmerColor: 0xFF33_3538u,
                SelectedMenuBackground: 0xFF33_3B46u, TopBackground: 0xFF2C_2E33u)
            : new AppUiColors(
                AppBackground: 0xFFF5_F6F8u, ContentBackground: 0xFFFF_FFFFu,
                SectionCardBackground: 0xFFFF_FFFFu, SidebarBackground: 0xFFF3_F4F6u,
                SectionCardBorder: 0xFFE2_E4E8u, SectionTitleColor: 0xFF6B_7280u,
                GeneralBackground: 0xFFF2_F3F5u, LightBorderColor: 0xFFD9_DCE1u,
                ImportantColor: 0xFF00_61A4u, MenuBackground: 0xFFFF_FFFFu,
                PasteBackground: 0xFFFF_FFFFu, PasteShimmerColor: 0xFFE5_E7EBu,
                SelectedMenuBackground: 0xFFE3_EEFCu, TopBackground: 0xFFF6_F7F9u);

        var sideBar = isDark
            ? new PasteTypeColorSet(
                Color: 0xFF28_1C35u, File: 0xFF1F_213Au, Html: 0xFF30_2017u,
                Image: 0xFF2E_1B23u, Rtf: 0xFF14_2831u, Text: 0xFF1A_2537u, Url: 0xFF14_2A25u)
            : new PasteTypeColorSet(
                Color: 0xFFF1_E7FEu, File: 0xFFE9_EBFEu, Html: 0xFFFD_EDE0u,
                Image: 0xFFFD_E9EEu, Rtf: 0xFFE3_F4F8u, Text: 0xFFE8_F0FEu, Url: 0xFFE3_F6EEu);

        var sideIcon = new PasteTypeColorSet(
            Color: 0xFFA2_1CAFu, File: 0xFF43_38CAu, Html: 0xFFC2_410Cu,
            Image: 0xFFBE_123Cu, Rtf: 0xFF0E_7490u, Text: 0xFF1D_4ED8u, Url: 0xFF04_7857u);

        var pasteTypeIcons = isDark
            ? new PasteTypeIconColorSet(
                Text: new IconColorPair(BgColor: 0xFF1E_3A5Fu, Color: 0xFF60_A5FAu),
                Image: new IconColorPair(BgColor: 0xFF5C_1E30u, Color: 0xFFFB_7185u),
                File: new IconColorPair(BgColor: 0xFF2C_306Eu, Color: 0xFFA5_B4FCu),
                Url: new IconColorPair(BgColor: 0xFF16_4A35u, Color: 0xFF34_D399u),
                Color: new IconColorPair(BgColor: 0xFF59_1C64u, Color: 0xFFF0_ABFCu),
                Html: new IconColorPair(BgColor: 0xFF5F_3114u, Color: 0xFFFB_923Cu),
                Rtf: new IconColorPair(BgColor: 0xFF16_4E63u, Color: 0xFF22_D3EEu))
            : new PasteTypeIconColorSet(
                Text: new IconColorPair(BgColor: 0xFFEA_F2FFu, Color: 0xFF1D_4ED8u),
                Image: new IconColorPair(BgColor: 0xFFFF_F0F2u, Color: 0xFFBE_123Cu),
                File: new IconColorPair(BgColor: 0xFFEE_F2FFu, Color: 0xFF43_38CAu),
                Url: new IconColorPair(BgColor: 0xFFE8_FBF1u, Color: 0xFF04_7857u),
                Color: new IconColorPair(BgColor: 0xFFFD_F2FFu, Color: 0xFFA2_1CAFu),
                Html: new IconColorPair(BgColor: 0xFFFF_F3E6u, Color: 0xFFC2_410Cu),
                Rtf: new IconColorPair(BgColor: 0xFFE6_FAFDu, Color: 0xFF0E_7490u));

        var neutralPair = new IconColorPair(BgColor: ui.TopBackground, Color: scheme.Primary);
        var semantic = new SemanticColorGroup(scheme.Primary, scheme.OnPrimary, scheme.PrimaryContainer, scheme.OnPrimaryContainer, scheme.Surface);
        var warning = isDark
            ? new SemanticColorGroup(
                Color: 0xFFFB_BF24u,
                OnColor: 0xFF78_350Fu,
                Container: 0xFF78_350Fu,
                OnContainer: 0xFFFE_F3C7u,
                Surface: 0xFF45_1A03u)
            : new SemanticColorGroup(
                Color: 0xFFD9_7706u,
                OnColor: 0xFFFF_FFFFu,
                Container: 0xFFFE_F3C7u,
                OnContainer: 0xFF78_350Fu,
                Surface: 0xFFFF_FBEBu);

        return new ThemePalette(
            IsDark: isDark,
            Scheme: scheme,
            Ui: ui,
            Success: semantic,
            Info: semantic,
            Neutral: semantic,
            Warning: warning,
            IconColors: new IconColorSet(
                neutralPair, neutralPair, neutralPair, neutralPair, neutralPair,
                neutralPair, neutralPair, neutralPair, neutralPair, neutralPair),
            PasteTypeIcons: pasteTypeIcons,
            PasteTypeSideBar: sideBar,
            PasteTypeSideIcon: sideIcon,
            BrandGradient: new BrandGradient(0xFF4F_9CF9u, 0xFF3B_82F6u, 0xFF25_63EBu),
            MutedText: isDark ? 0xFF9C_A3AFu : 0xFF6B_7280u);
    }
}

/// <summary>
/// Tracks live OS dark-mode queries separately from the last-notified state so a synchronous
/// <see cref="QueryIsSystemDark"/> read before a queued <see cref="Refresh"/> never swallows
/// <see cref="SystemThemeChanged"/> for other subscribers.
/// </summary>
public sealed class SystemThemeTracker
{
    private readonly Func<bool> _queryLiveIsSystemDark;
    private bool _lastNotifiedIsSystemDark;

    public SystemThemeTracker(Func<bool> queryLiveIsSystemDark)
    {
        _queryLiveIsSystemDark = queryLiveIsSystemDark;
        _lastNotifiedIsSystemDark = _queryLiveIsSystemDark();
    }

    public event Action<bool>? SystemThemeChanged;

    public bool LastNotifiedIsSystemDark => _lastNotifiedIsSystemDark;

    /// <summary>
    /// Returns the live OS dark-mode state without modifying the last-notified baseline.
    /// </summary>
    public bool QueryIsSystemDark() => _queryLiveIsSystemDark();

    /// <summary>
    /// Re-queries the live OS dark-mode state and notifies subscribers iff it differs from the
    /// last published value.
    /// </summary>
    public bool Refresh()
    {
        var next = _queryLiveIsSystemDark();
        if (next == _lastNotifiedIsSystemDark)
        {
            return false;
        }

        _lastNotifiedIsSystemDark = next;
        SystemThemeChanged?.Invoke(next);
        return true;
    }
}
