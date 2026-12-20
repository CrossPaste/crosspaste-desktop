//! Shared CrossPaste color theme definitions (1:1 port of Kotlin `com.crosspaste.ui.theme`).
//!
//! All colors are represented as packed 32-bit sRGB ARGB values (`0xAARRGGBB`), matching
//! Compose's `Color(0xAARRGGBB)` literals byte for byte so macOS (SwiftUI/AppKit), Windows
//! (WinUI 3), and Linux (GTK4) render identical surfaces, cards, borders, semantic accents,
//! icon badges, and paste-type colors from a single source of truth.
//!
//! Kotlin references:
//! - `app/src/commonMain/kotlin/com/crosspaste/ui/theme/CrossPasteColor.kt`
//! - `app/src/commonMain/kotlin/com/crosspaste/ui/theme/AppUIColors.kt`
//! - `app/src/commonMain/kotlin/com/crosspaste/ui/theme/SemanticColorGroup.kt`
//! - `app/src/commonMain/kotlin/com/crosspaste/ui/theme/ThemeExt.kt`
//! - `app/src/commonMain/kotlin/com/crosspaste/ui/theme/CrossPasteBrand.kt`
//! - `app/src/commonMain/kotlin/com/crosspaste/ui/base/IconData.kt` (`IconColor`)
//! - `app/src/commonMain/kotlin/com/crosspaste/ui/base/PasteTypeColors.kt`
//! - `app/src/commonMain/kotlin/com/crosspaste/paste/PasteTypeExt.kt`

use crate::color::{BLACK_ARGB, WHITE_ARGB, composite_over, contrast_ratio};
use crate::model::PasteKind;
use crate::settings::ThemeMode;

/// Packed 32-bit sRGB ARGB color (`0xAARRGGBB`).
pub type ArgbColor = u32;

/// Replaces the alpha channel of an `ArgbColor` with `alpha` (`0.0..=1.0`),
/// matching Compose `Color.copy(alpha = ...)`.
#[inline]
pub fn with_alpha(argb: ArgbColor, alpha: f32) -> ArgbColor {
    let clamped = alpha.clamp(0.0, 1.0);
    let a = (clamped * 255.0).round() as u32;
    (a << 24) | (argb & 0x00FF_FFFF)
}

/// Resolves whether the effective theme is dark given the user's [`ThemeMode`]
/// preference and the OS dark-mode state, matching Kotlin `ThemeConfig.resolveIsDark`.
#[inline]
pub fn resolve_is_dark(theme_mode: ThemeMode, is_system_dark: bool) -> bool {
    match theme_mode {
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
        ThemeMode::System => is_system_dark,
    }
}

/// Material 3 color scheme matching Kotlin `CrossPasteColor.kt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeColorScheme {
    pub primary: ArgbColor,
    pub on_primary: ArgbColor,
    pub primary_container: ArgbColor,
    pub on_primary_container: ArgbColor,
    pub secondary: ArgbColor,
    pub on_secondary: ArgbColor,
    pub secondary_container: ArgbColor,
    pub on_secondary_container: ArgbColor,
    pub tertiary: ArgbColor,
    pub on_tertiary: ArgbColor,
    pub tertiary_container: ArgbColor,
    pub on_tertiary_container: ArgbColor,
    pub error: ArgbColor,
    pub on_error: ArgbColor,
    pub error_container: ArgbColor,
    pub on_error_container: ArgbColor,
    pub background: ArgbColor,
    pub on_background: ArgbColor,
    pub surface: ArgbColor,
    pub on_surface: ArgbColor,
    pub surface_variant: ArgbColor,
    pub on_surface_variant: ArgbColor,
    pub outline: ArgbColor,
    pub outline_variant: ArgbColor,
    pub scrim: ArgbColor,
    pub inverse_surface: ArgbColor,
    pub inverse_on_surface: ArgbColor,
    pub inverse_primary: ArgbColor,
    pub surface_dim: ArgbColor,
    pub surface_bright: ArgbColor,
    pub surface_container_lowest: ArgbColor,
    pub surface_container_low: ArgbColor,
    pub surface_container: ArgbColor,
    pub surface_container_high: ArgbColor,
    pub surface_container_highest: ArgbColor,
}

impl ThemeColorScheme {
    pub const LIGHT: Self = Self {
        primary: 0xFF3B_82F6,
        on_primary: 0xFFFF_FFFF,
        primary_container: 0xFFDB_EAFE,
        on_primary_container: 0xFF1E_3A8A,
        secondary: 0xFF63_66F1,
        on_secondary: 0xFFFF_FFFF,
        secondary_container: 0xFFE0_E7FF,
        on_secondary_container: 0xFF31_2E81,
        tertiary: 0xFFEC_4899,
        on_tertiary: 0xFFFF_FFFF,
        tertiary_container: 0xFFFC_E7F3,
        on_tertiary_container: 0xFF83_1843,
        error: 0xFFEF_4444,
        on_error: 0xFFFF_FFFF,
        error_container: 0xFFFE_E2E2,
        on_error_container: 0xFF7F_1D1D,
        background: 0xFFFF_FFFF,
        on_background: 0xFF1A_1A1A,
        surface: 0xFFFF_FFFF,
        on_surface: 0xFF1A_1A1A,
        surface_variant: 0xFFF3_F4F6,
        on_surface_variant: 0xFF6B_7280,
        outline: 0xFF9C_A3AF,
        outline_variant: 0xFFE5_E7EB,
        scrim: 0xFF00_0000,
        inverse_surface: 0xFF1F_2937,
        inverse_on_surface: 0xFFF3_F4F6,
        inverse_primary: 0xFF93_C5FD,
        surface_dim: 0xFFE5_E7EB,
        surface_bright: 0xFFFF_FFFF,
        surface_container_lowest: 0xFFFF_FFFF,
        surface_container_low: 0xFFFA_FAFA,
        surface_container: 0xFFF6_F7F8,
        surface_container_high: 0xFFF1_F3F5,
        surface_container_highest: 0xFFE5_E7EB,
    };

    pub const DARK: Self = Self {
        primary: 0xFF60_A5FA,
        on_primary: 0xFF1E_3A5F,
        primary_container: 0xFF1E_3A8A,
        on_primary_container: 0xFFDB_EAFE,
        secondary: 0xFF81_8CF8,
        on_secondary: 0xFF1E_1B4B,
        secondary_container: 0xFF31_2E81,
        on_secondary_container: 0xFFE0_E7FF,
        tertiary: 0xFFF4_72B6,
        on_tertiary: 0xFF50_0724,
        tertiary_container: 0xFF83_1843,
        on_tertiary_container: 0xFFFC_E7F3,
        error: 0xFFF8_7171,
        on_error: 0xFF45_0A0A,
        error_container: 0xFF7F_1D1D,
        on_error_container: 0xFFFE_E2E2,
        background: 0xFF0A_0A0A,
        on_background: 0xFFFA_FAFA,
        surface: 0xFF0A_0A0A,
        on_surface: 0xFFFA_FAFA,
        surface_variant: 0xFF37_4151,
        on_surface_variant: 0xFF9C_A3AF,
        outline: 0xFF6B_7280,
        outline_variant: 0xFF37_4151,
        scrim: 0xFF00_0000,
        inverse_surface: 0xFFF3_F4F6,
        inverse_on_surface: 0xFF1F_2937,
        inverse_primary: 0xFF3B_82F6,
        surface_dim: 0xFF0A_0A0A,
        surface_bright: 0xFF37_4151,
        surface_container_lowest: 0xFF05_0505,
        surface_container_low: 0xFF11_1111,
        surface_container: 0xFF17_1717,
        surface_container_high: 0xFF1F_1F1F,
        surface_container_highest: 0xFF2A_2A2A,
    };
}

/// High-level surface and chrome color tokens matching Kotlin `AppUIColors.kt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppUiColors {
    pub app_background: ArgbColor,
    pub content_background: ArgbColor,
    pub section_card_background: ArgbColor,
    pub sidebar_background: ArgbColor,
    pub section_card_border: ArgbColor,
    pub section_title_color: ArgbColor,
    pub general_background: ArgbColor,
    pub light_border_color: ArgbColor,
    pub important_color: ArgbColor,
    pub menu_background: ArgbColor,
    pub paste_background: ArgbColor,
    pub paste_shimmer_color: ArgbColor,
    pub selected_menu_background: ArgbColor,
    pub top_background: ArgbColor,
}

impl AppUiColors {
    pub fn from_scheme(scheme: &ThemeColorScheme, is_dark: bool) -> Self {
        Self {
            app_background: scheme.surface,
            content_background: if is_dark {
                scheme.surface
            } else {
                scheme.surface_container
            },
            section_card_background: if is_dark {
                scheme.surface_container_high
            } else {
                scheme.surface_container_lowest
            },
            sidebar_background: if is_dark {
                scheme.surface_container
            } else {
                scheme.surface_container_lowest
            },
            section_card_border: scheme.outline_variant,
            section_title_color: scheme.on_surface_variant,
            general_background: scheme.surface_container_highest,
            light_border_color: with_alpha(scheme.outline, 0.1),
            important_color: scheme.primary,
            menu_background: scheme.surface_bright,
            paste_background: scheme.background,
            paste_shimmer_color: scheme.secondary_container,
            selected_menu_background: scheme.primary_container,
            top_background: scheme.surface_container_lowest,
        }
    }
}

/// Five-role semantic color group matching Kotlin `SemanticColorGroup.kt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SemanticColorGroup {
    pub color: ArgbColor,
    pub on_color: ArgbColor,
    pub container: ArgbColor,
    pub on_container: ArgbColor,
    pub surface: ArgbColor,
}

impl SemanticColorGroup {
    pub const LIGHT_SUCCESS: Self = Self {
        color: 0xFF22_C55E,
        on_color: 0xFFFF_FFFF,
        container: 0xFFDC_FCE7,
        on_container: 0xFF14_532D,
        surface: 0xFFF0_FDF4,
    };

    pub const DARK_SUCCESS: Self = Self {
        color: 0xFF4A_DE80,
        on_color: 0xFF14_532D,
        container: 0xFF14_532D,
        on_container: 0xFFDC_FCE7,
        surface: 0xFF05_2E16,
    };

    pub const LIGHT_INFO: Self = Self {
        color: 0xFF3B_82F6,
        on_color: 0xFFFF_FFFF,
        container: 0xFFDB_EAFE,
        on_container: 0xFF1E_3A8A,
        surface: 0xFFEF_F6FF,
    };

    pub const DARK_INFO: Self = Self {
        color: 0xFF60_A5FA,
        on_color: 0xFF1E_3A5F,
        container: 0xFF1E_3A8A,
        on_container: 0xFFDB_EAFE,
        surface: 0xFF17_2554,
    };

    pub const LIGHT_NEUTRAL: Self = Self {
        color: 0xFF6B_7280,
        on_color: 0xFFFF_FFFF,
        container: 0xFFF3_F4F6,
        on_container: 0xFF1F_2937,
        surface: 0xFFF9_FAFB,
    };

    pub const DARK_NEUTRAL: Self = Self {
        color: 0xFF9C_A3AF,
        on_color: 0xFF1F_2937,
        container: 0xFF37_4151,
        on_container: 0xFFF3_F4F6,
        surface: 0xFF11_1827,
    };

    pub const LIGHT_WARNING: Self = Self {
        color: 0xFFD9_7706,
        on_color: 0xFFFF_FFFF,
        container: 0xFFFE_F3C7,
        on_container: 0xFF78_350F,
        surface: 0xFFFF_FBEB,
    };

    pub const DARK_WARNING: Self = Self {
        color: 0xFFFB_BF24,
        on_color: 0xFF78_350F,
        container: 0xFF78_350F,
        on_container: 0xFFFE_F3C7,
        surface: 0xFF45_1A03,
    };
}

/// Foreground/background pair for icon badges matching Kotlin `IconColor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IconColorPair {
    pub bg_color: ArgbColor,
    pub color: ArgbColor,
}

/// The 10 named icon badge palettes matching Kotlin `ThemeExt` / `IconColor`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IconColorSet {
    pub amber: IconColorPair,
    pub blue: IconColorPair,
    pub cyan: IconColorPair,
    pub green: IconColorPair,
    pub indigo: IconColorPair,
    pub purple: IconColorPair,
    pub red: IconColorPair,
    pub rose: IconColorPair,
    pub violet: IconColorPair,
    pub yellow: IconColorPair,
}

impl IconColorSet {
    pub const LIGHT: Self = Self {
        amber: IconColorPair {
            bg_color: 0xFFFE_F3E8,
            color: 0xFFD9_7706,
        },
        blue: IconColorPair {
            bg_color: 0xFFDB_EAFE,
            color: 0xFF3B_82F6,
        },
        cyan: IconColorPair {
            bg_color: 0xFFE0_F2FE,
            color: 0xFF0E_A5E9,
        },
        green: IconColorPair {
            bg_color: 0xFFDC_FCE7,
            color: 0xFF22_C55E,
        },
        indigo: IconColorPair {
            bg_color: 0xFFE0_E7FF,
            color: 0xFF63_66F1,
        },
        purple: IconColorPair {
            bg_color: 0xFFF3_E8FF,
            color: 0xFF8B_5CF6,
        },
        red: IconColorPair {
            bg_color: 0xFFFE_E2E2,
            color: 0xFFEF_4444,
        },
        rose: IconColorPair {
            bg_color: 0xFFFF_E4E6,
            color: 0xFFF4_3F5E,
        },
        violet: IconColorPair {
            bg_color: 0xFFED_E9FE,
            color: 0xFF7C_3AED,
        },
        yellow: IconColorPair {
            bg_color: 0xFFFE_F3C7,
            color: 0xFFF5_9E0B,
        },
    };

    pub const DARK: Self = Self {
        amber: IconColorPair {
            bg_color: 0xFF78_350F,
            color: 0xFFFB_BF24,
        },
        blue: IconColorPair {
            bg_color: 0xFF1E_3A8A,
            color: 0xFF93_C5FD,
        },
        cyan: IconColorPair {
            bg_color: 0xFF16_4E63,
            color: 0xFF7D_D3FC,
        },
        green: IconColorPair {
            bg_color: 0xFF14_532D,
            color: 0xFF86_EFAC,
        },
        indigo: IconColorPair {
            bg_color: 0xFF31_2E81,
            color: 0xFFA5_B4FC,
        },
        purple: IconColorPair {
            bg_color: 0xFF58_1C87,
            color: 0xFFC4_B5FD,
        },
        red: IconColorPair {
            bg_color: 0xFF7F_1D1D,
            color: 0xFFFC_A5A5,
        },
        rose: IconColorPair {
            bg_color: 0xFF88_1337,
            color: 0xFFFD_A4AF,
        },
        violet: IconColorPair {
            bg_color: 0xFF4C_1D95,
            color: 0xFFC4_B5FD,
        },
        yellow: IconColorPair {
            bg_color: 0xFF71_3F12,
            color: 0xFFFC_D34D,
        },
    };
}

/// Per-`PasteKind` icon badge colors using a unified Tailwind × Radix tonal palette
/// (same hue family as [`PasteTypeColorSet`] with WCAG AA+ foreground contrast).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteTypeIconColorSet {
    pub text: IconColorPair,
    pub image: IconColorPair,
    pub file: IconColorPair,
    pub url: IconColorPair,
    pub color: IconColorPair,
    pub html: IconColorPair,
    pub rtf: IconColorPair,
}

impl PasteTypeIconColorSet {
    pub const LIGHT: Self = Self {
        text: IconColorPair {
            bg_color: 0xFFEA_F2FF,
            color: 0xFF1D_4ED8,
        },
        image: IconColorPair {
            bg_color: 0xFFFF_F0F2,
            color: 0xFFBE_123C,
        },
        file: IconColorPair {
            bg_color: 0xFFEE_F2FF,
            color: 0xFF43_38CA,
        },
        url: IconColorPair {
            bg_color: 0xFFE8_FBF1,
            color: 0xFF04_7857,
        },
        color: IconColorPair {
            bg_color: 0xFFFD_F2FF,
            color: 0xFFA2_1CAF,
        },
        html: IconColorPair {
            bg_color: 0xFFFF_F3E6,
            color: 0xFFC2_410C,
        },
        rtf: IconColorPair {
            bg_color: 0xFFE6_FAFD,
            color: 0xFF0E_7490,
        },
    };

    pub const DARK: Self = Self {
        text: IconColorPair {
            bg_color: 0xFF1E_3A5F,
            color: 0xFF60_A5FA,
        },
        image: IconColorPair {
            bg_color: 0xFF5C_1E30,
            color: 0xFFFB_7185,
        },
        file: IconColorPair {
            bg_color: 0xFF2C_306E,
            color: 0xFFA5_B4FC,
        },
        url: IconColorPair {
            bg_color: 0xFF16_4A35,
            color: 0xFF34_D399,
        },
        color: IconColorPair {
            bg_color: 0xFF59_1C64,
            color: 0xFFF0_ABFC,
        },
        html: IconColorPair {
            bg_color: 0xFF5F_3114,
            color: 0xFFFB_923C,
        },
        rtf: IconColorPair {
            bg_color: 0xFF16_4E63,
            color: 0xFF22_D3EE,
        },
    };

    pub fn for_kind(&self, kind: PasteKind) -> IconColorPair {
        match kind {
            PasteKind::Text | PasteKind::Unknown => self.text,
            PasteKind::Image => self.image,
            PasteKind::File => self.file,
            PasteKind::Url => self.url,
            PasteKind::Color => self.color,
            PasteKind::Html => self.html,
            PasteKind::Rtf => self.rtf,
        }
    }
}

/// Visual token set for clipboard card and detail headers when no recognized source app icon
/// is available (Quiet Tinted Surface + floating app-style solid squircle badge).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FallbackCardHeaderStyle {
    pub bg_top: ArgbColor,
    pub bg_bottom: ArgbColor,
    pub title_color: ArgbColor,
    pub subtitle_color: ArgbColor,
    pub divider_color: ArgbColor,
    pub badge_bg_top: ArgbColor,
    pub badge_bg_bottom: ArgbColor,
    pub badge_border: ArgbColor,
    pub badge_icon_color: ArgbColor,
}

impl FallbackCardHeaderStyle {
    pub const LIGHT_TITLE_COLOR: ArgbColor = 0xFF14_1922;
    pub const LIGHT_SUBTITLE_COLOR: ArgbColor = 0xFF5E_697B;
    pub const DARK_TITLE_COLOR: ArgbColor = 0xFFF4_F7FB;
    pub const DARK_SUBTITLE_COLOR: ArgbColor = 0xFF9A_A7BA;
    pub const LIGHT_BADGE_BORDER: ArgbColor = 0x29FF_FFFF;
    pub const DARK_BADGE_BORDER: ArgbColor = 0x30FF_FFFF;
    pub const BADGE_ICON_COLOR: ArgbColor = 0xFFFF_FFFF;

    /// Resolves the fallback card/detail header visual tokens for `kind` in light or dark mode.
    pub fn for_kind(kind: PasteKind, is_dark: bool) -> Self {
        // App-style solid squircle gradient (WCAG 1.4.11 non-text contrast >= 3.0:1 against white glyph).
        let (badge_bg_top, badge_bg_bottom) = match kind {
            PasteKind::Text => (0xFF4B_8DF8, 0xFF25_63EB),
            PasteKind::Image => (0xFFF2_5779, 0xFFD4_2A54),
            PasteKind::File => (0xFF6E_72F5, 0xFF4C_44DE),
            PasteKind::Url => (0xFF16_A378, 0xFF05_855C),
            PasteKind::Color => (0xFFB0_58F5, 0xFF8E_2EE3),
            PasteKind::Html => (0xFFE8_721E, 0xFFCA_4E0E),
            PasteKind::Rtf => (0xFF11_9DB5, 0xFF06_7F9B),
            PasteKind::Unknown => (0xFF76_859B, 0xFF52_6075),
        };

        if !is_dark {
            let (bg_top, bg_bottom, divider_color) = match kind {
                PasteKind::Text => (0xFFF1_F6FF, 0xFFE8_F0FE, 0xFFD8_E6FC),
                PasteKind::Image => (0xFFFF_F2F5, 0xFFFD_E9EE, 0xFFF7_D5DE),
                PasteKind::File => (0xFFF2_F3FF, 0xFFE9_EBFE, 0xFFDA_DDFB),
                PasteKind::Url => (0xFFED_FAF5, 0xFFE3_F6EE, 0xFFCC_EDE0),
                PasteKind::Color => (0xFFF7_F1FF, 0xFFF1_E7FE, 0xFFE5_D4FB),
                PasteKind::Html => (0xFFFF_F5EC, 0xFFFD_EDE0, 0xFFF7_DEC6),
                PasteKind::Rtf => (0xFFED_F9FC, 0xFFE3_F4F8, 0xFFCA_EAF1),
                PasteKind::Unknown => (0xFFF3_F5F8, 0xFFEB_EEF3, 0xFFDD_E2EA),
            };
            Self {
                bg_top,
                bg_bottom,
                title_color: Self::LIGHT_TITLE_COLOR,
                subtitle_color: Self::LIGHT_SUBTITLE_COLOR,
                divider_color,
                badge_bg_top,
                badge_bg_bottom,
                badge_border: Self::LIGHT_BADGE_BORDER,
                badge_icon_color: Self::BADGE_ICON_COLOR,
            }
        } else {
            let (bg_top, bg_bottom, divider_color) = match kind {
                PasteKind::Text => (0xFF20_2D42, 0xFF1A_2537, 0xFF2D_405E),
                PasteKind::Image => (0xFF37_212B, 0xFF2E_1B23, 0xFF4F_2F3D),
                PasteKind::File => (0xFF26_2845, 0xFF1F_213A, 0xFF37_3A63),
                PasteKind::Url => (0xFF19_332D, 0xFF14_2A25, 0xFF24_4A41),
                PasteKind::Color => (0xFF31_2240, 0xFF28_1C35, 0xFF47_315C),
                PasteKind::Html => (0xFF39_271C, 0xFF30_2017, 0xFF52_3828),
                PasteKind::Rtf => (0xFF19_313B, 0xFF14_2831, 0xFF24_4654),
                PasteKind::Unknown => (0xFF27_2D38, 0xFF20_252F, 0xFF38_404F),
            };
            Self {
                bg_top,
                bg_bottom,
                title_color: Self::DARK_TITLE_COLOR,
                subtitle_color: Self::DARK_SUBTITLE_COLOR,
                divider_color,
                badge_bg_top,
                badge_bg_bottom,
                badge_border: Self::DARK_BADGE_BORDER,
                badge_icon_color: Self::BADGE_ICON_COLOR,
            }
        }
    }
}

/// Resolves the fallback card/detail header visual style for `kind` in light or dark mode.
#[inline]
pub fn fallback_card_header_style(kind: PasteKind, is_dark: bool) -> FallbackCardHeaderStyle {
    FallbackCardHeaderStyle::for_kind(kind, is_dark)
}

/// Contrast-verified title and subtitle foreground colors for a source-recognized card or detail
/// header painted with an extracted dominant app-icon background color.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceCardHeaderTextColors {
    /// Higher-contrast opaque black or white title foreground (`>= 4.58:1` on every sRGB color).
    pub title_color: ArgbColor,
    /// Opaque composited subtitle foreground guaranteed to meet WCAG AA (`>= 4.5:1`) over
    /// `background_argb`, raising alpha from `preferred_subtitle_alpha` up to `1.0` when needed.
    pub subtitle_color: ArgbColor,
}

/// Resolves WCAG AA (`>= 4.5:1`) title and subtitle foreground colors for a source-recognized
/// header painted with `background_argb`.
///
/// Picks whichever of pure black or pure white yields higher WCAG contrast on `background_argb`,
/// then composites that foreground at `preferred_subtitle_alpha` over the opaque background and
/// increases alpha toward `1.0` only as much as needed to reach `4.5:1`.
pub fn source_card_header_text_colors(
    background_argb: ArgbColor,
    preferred_subtitle_alpha: f64,
) -> SourceCardHeaderTextColors {
    const MIN_CONTRAST: f64 = 4.5;
    let opaque_bg = background_argb | 0xFF00_0000;
    let black_contrast = contrast_ratio(opaque_bg, BLACK_ARGB);
    let white_contrast = contrast_ratio(opaque_bg, WHITE_ARGB);
    let title_color = if black_contrast > white_contrast {
        BLACK_ARGB
    } else {
        WHITE_ARGB
    };

    let start_alpha = if preferred_subtitle_alpha.is_finite() {
        preferred_subtitle_alpha.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let start_byte = (start_alpha * 255.0).round() as u32;
    let initial = composite_over((start_byte << 24) | (title_color & 0x00FF_FFFF), opaque_bg);
    if contrast_ratio(initial, opaque_bg) >= MIN_CONTRAST {
        return SourceCardHeaderTextColors {
            title_color,
            subtitle_color: initial,
        };
    }

    // Contrast against `opaque_bg` increases monotonically as alpha steps from `start_byte` to 255.
    let mut lo = start_byte;
    let mut hi = 255u32;
    let mut best = title_color;
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let candidate = composite_over((mid << 24) | (title_color & 0x00FF_FFFF), opaque_bg);
        if contrast_ratio(candidate, opaque_bg) >= MIN_CONTRAST {
            best = candidate;
            if mid == 0 {
                break;
            }
            hi = mid - 1;
        } else {
            lo = mid + 1;
        }
    }

    SourceCardHeaderTextColors {
        title_color,
        subtitle_color: best,
    }
}

/// Per-`PasteKind` single-color palette for card headers (`LIGHT_SIDE_BAR` / `DARK_SIDE_BAR`)
/// and accent tint (`SIDE_ICON`), aligned with [`FallbackCardHeaderStyle`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PasteTypeColorSet {
    pub color: ArgbColor,
    pub file: ArgbColor,
    pub html: ArgbColor,
    pub image: ArgbColor,
    pub rtf: ArgbColor,
    pub text: ArgbColor,
    pub url: ArgbColor,
}

impl PasteTypeColorSet {
    pub const LIGHT_SIDE_BAR: Self = Self {
        color: 0xFFF1_E7FE,
        file: 0xFFE9_EBFE,
        html: 0xFFFD_EDE0,
        image: 0xFFFD_E9EE,
        rtf: 0xFFE3_F4F8,
        text: 0xFFE8_F0FE,
        url: 0xFFE3_F6EE,
    };

    pub const DARK_SIDE_BAR: Self = Self {
        color: 0xFF28_1C35,
        file: 0xFF1F_213A,
        html: 0xFF30_2017,
        image: 0xFF2E_1B23,
        rtf: 0xFF14_2831,
        text: 0xFF1A_2537,
        url: 0xFF14_2A25,
    };

    pub const SIDE_ICON: Self = Self {
        color: 0xFFA2_1CAF,
        file: 0xFF43_38CA,
        html: 0xFFC2_410C,
        image: 0xFFBE_123C,
        rtf: 0xFF0E_7490,
        text: 0xFF1D_4ED8,
        url: 0xFF04_7857,
    };

    pub fn for_kind(&self, kind: PasteKind) -> ArgbColor {
        match kind {
            PasteKind::Color => self.color,
            PasteKind::File => self.file,
            PasteKind::Html => self.html,
            PasteKind::Image => self.image,
            PasteKind::Rtf => self.rtf,
            PasteKind::Text | PasteKind::Unknown => self.text,
            PasteKind::Url => self.url,
        }
    }
}

/// Top-to-bottom blue gradient matching Kotlin `CrossPasteBrand.kt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BrandGradient {
    pub top: ArgbColor,
    pub middle: ArgbColor,
    pub bottom: ArgbColor,
}

impl BrandGradient {
    pub const DEFAULT: Self = Self {
        top: 0xFF35_88FC,
        middle: 0xFF17_58FE,
        bottom: 0xFF08_42FC,
    };
}

/// Complete resolved theme palette shared across macOS, Windows, and Linux shells.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemePalette {
    pub is_dark: bool,
    pub scheme: ThemeColorScheme,
    pub ui: AppUiColors,
    pub success: SemanticColorGroup,
    pub info: SemanticColorGroup,
    pub neutral: SemanticColorGroup,
    pub warning: SemanticColorGroup,
    pub icon_colors: IconColorSet,
    pub paste_type_icons: PasteTypeIconColorSet,
    pub paste_type_side_bar: PasteTypeColorSet,
    pub paste_type_side_icon: PasteTypeColorSet,
    pub brand_gradient: BrandGradient,
    pub muted_text: ArgbColor,
}

impl ThemePalette {
    pub const LIGHT_UNKNOWN_SIDE_BAR: ArgbColor = 0xFFEB_EEF3;
    pub const DARK_UNKNOWN_SIDE_BAR: ArgbColor = 0xFF20_252F;

    pub const LIGHT_UNKNOWN_ICON: IconColorPair = IconColorPair {
        bg_color: 0xFFF1_F5F9,
        color: 0xFF47_5569,
    };

    pub const DARK_UNKNOWN_ICON: IconColorPair = IconColorPair {
        bg_color: 0xFF33_3E4F,
        color: 0xFFCB_D5E1,
    };

    /// Resolves the fallback card/detail header visual style for any [`PasteKind`].
    #[inline]
    pub fn fallback_card_header_for_kind(&self, kind: PasteKind) -> FallbackCardHeaderStyle {
        fallback_card_header_style(kind, self.is_dark)
    }

    /// Resolves the fallback card header background ARGB for any [`PasteKind`],
    /// returning the neutral Slate fallback for [`PasteKind::Unknown`].
    pub fn header_background_for_kind(&self, kind: PasteKind) -> ArgbColor {
        match kind {
            PasteKind::Unknown => {
                if self.is_dark {
                    Self::DARK_UNKNOWN_SIDE_BAR
                } else {
                    Self::LIGHT_UNKNOWN_SIDE_BAR
                }
            }
            other => self.paste_type_side_bar.for_kind(other),
        }
    }

    /// Resolves the default type icon badge color pair for any [`PasteKind`],
    /// returning the neutral Slate fallback for [`PasteKind::Unknown`].
    pub fn type_icon_for_kind(&self, kind: PasteKind) -> IconColorPair {
        match kind {
            PasteKind::Unknown => {
                if self.is_dark {
                    Self::DARK_UNKNOWN_ICON
                } else {
                    Self::LIGHT_UNKNOWN_ICON
                }
            }
            other => self.paste_type_icons.for_kind(other),
        }
    }
}

/// Builds the full [`ThemePalette`] for light (`is_dark == false`) or dark (`is_dark == true`).
pub fn theme_palette(is_dark: bool) -> ThemePalette {
    let scheme = if is_dark {
        ThemeColorScheme::DARK
    } else {
        ThemeColorScheme::LIGHT
    };
    let ui = AppUiColors::from_scheme(&scheme, is_dark);

    ThemePalette {
        is_dark,
        scheme,
        ui,
        success: if is_dark {
            SemanticColorGroup::DARK_SUCCESS
        } else {
            SemanticColorGroup::LIGHT_SUCCESS
        },
        info: if is_dark {
            SemanticColorGroup::DARK_INFO
        } else {
            SemanticColorGroup::LIGHT_INFO
        },
        neutral: if is_dark {
            SemanticColorGroup::DARK_NEUTRAL
        } else {
            SemanticColorGroup::LIGHT_NEUTRAL
        },
        warning: if is_dark {
            SemanticColorGroup::DARK_WARNING
        } else {
            SemanticColorGroup::LIGHT_WARNING
        },
        icon_colors: if is_dark {
            IconColorSet::DARK
        } else {
            IconColorSet::LIGHT
        },
        paste_type_icons: if is_dark {
            PasteTypeIconColorSet::DARK
        } else {
            PasteTypeIconColorSet::LIGHT
        },
        paste_type_side_bar: if is_dark {
            PasteTypeColorSet::DARK_SIDE_BAR
        } else {
            PasteTypeColorSet::LIGHT_SIDE_BAR
        },
        paste_type_side_icon: PasteTypeColorSet::SIDE_ICON,
        brand_gradient: BrandGradient::DEFAULT,
        muted_text: if is_dark { 0xFF9C_A3AF } else { 0xFF6B_7280 },
    }
}

/// Resolves the active [`ThemePalette`] from user preference + OS dark-mode state.
#[inline]
pub fn resolve_theme_palette(theme_mode: ThemeMode, is_system_dark: bool) -> ThemePalette {
    theme_palette(resolve_is_dark(theme_mode, is_system_dark))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_is_dark_matches_kotlin_theme_config() {
        assert!(!resolve_is_dark(ThemeMode::Light, false));
        assert!(!resolve_is_dark(ThemeMode::Light, true));
        assert!(resolve_is_dark(ThemeMode::Dark, false));
        assert!(resolve_is_dark(ThemeMode::Dark, true));
        assert!(!resolve_is_dark(ThemeMode::System, false));
        assert!(resolve_is_dark(ThemeMode::System, true));
    }

    #[test]
    fn light_palette_matches_kotlin_surface_hierarchy() {
        let p = theme_palette(false);
        assert!(!p.is_dark);
        // Light ground is tinted grey (#F6F7F8), cards & sidebar are pure white (#FFFFFF).
        assert_eq!(p.ui.content_background, 0xFFF6_F7F8);
        assert_eq!(p.ui.section_card_background, 0xFFFF_FFFF);
        assert_eq!(p.ui.sidebar_background, 0xFFFF_FFFF);
        assert_eq!(p.ui.section_card_border, 0xFFE5_E7EB);
        assert_eq!(p.ui.section_title_color, 0xFF6B_7280);
        assert_eq!(p.scheme.on_surface, 0xFF1A_1A1A);
        assert_eq!(p.scheme.primary, 0xFF3B_82F6);
        assert_eq!(p.scheme.primary_container, 0xFFDB_EAFE);
        assert_eq!(p.scheme.on_primary_container, 0xFF1E_3A8A);
        // Settings icons
        assert_eq!(p.icon_colors.indigo.bg_color, 0xFFE0_E7FF);
        assert_eq!(p.icon_colors.indigo.color, 0xFF63_66F1);
        assert_eq!(p.icon_colors.purple.bg_color, 0xFFF3_E8FF);
        assert_eq!(p.icon_colors.purple.color, 0xFF8B_5CF6);
        assert_eq!(p.icon_colors.rose.bg_color, 0xFFFF_E4E6);
        assert_eq!(p.icon_colors.rose.color, 0xFFF4_3F5E);
        assert_eq!(p.icon_colors.amber.bg_color, 0xFFFE_F3E8);
        assert_eq!(p.icon_colors.amber.color, 0xFFD9_7706);
        assert_eq!(p.muted_text, 0xFF6B_7280);
    }

    #[test]
    fn dark_palette_matches_kotlin_surface_hierarchy() {
        let p = theme_palette(true);
        assert!(p.is_dark);
        // Dark ground is #0A0A0A, sidebar #171717, cards #1F1F1F.
        assert_eq!(p.ui.content_background, 0xFF0A_0A0A);
        assert_eq!(p.ui.sidebar_background, 0xFF17_1717);
        assert_eq!(p.ui.section_card_background, 0xFF1F_1F1F);
        assert_eq!(p.ui.section_card_border, 0xFF37_4151);
        assert_eq!(p.ui.section_title_color, 0xFF9C_A3AF);
        assert_eq!(p.scheme.on_surface, 0xFFFA_FAFA);
        assert_eq!(p.scheme.primary, 0xFF60_A5FA);
        assert_eq!(p.muted_text, 0xFF9C_A3AF);
    }

    #[test]
    fn with_alpha_computes_expected_byte() {
        assert_eq!(with_alpha(0xFF9C_A3AF, 0.1), 0x1A9C_A3AF);
        assert_eq!(with_alpha(0xFF9C_A3AF, 0.0), 0x009C_A3AF);
        assert_eq!(with_alpha(0xFF9C_A3AF, 1.0), 0xFF9C_A3AF);
    }

    #[test]
    fn resolve_theme_palette_switches_with_mode_and_system() {
        assert!(!resolve_theme_palette(ThemeMode::Light, true).is_dark);
        assert!(resolve_theme_palette(ThemeMode::Dark, false).is_dark);
        assert!(!resolve_theme_palette(ThemeMode::System, false).is_dark);
        assert!(resolve_theme_palette(ThemeMode::System, true).is_dark);
    }

    #[test]
    fn paste_type_palettes_meet_wcag_aa_contrast_in_light_and_dark() {
        fn luminance(argb: ArgbColor) -> f64 {
            let lin = |ch: u32| {
                let c = (ch as f64) / 255.0;
                if c <= 0.03928 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * lin((argb >> 16) & 0xFF)
                + 0.7152 * lin((argb >> 8) & 0xFF)
                + 0.0722 * lin(argb & 0xFF)
        }

        fn contrast(a: ArgbColor, b: ArgbColor) -> f64 {
            let (l1, l2) = (luminance(a), luminance(b));
            (l1.max(l2) + 0.05) / (l1.min(l2) + 0.05)
        }

        let kinds = [
            PasteKind::Text,
            PasteKind::Image,
            PasteKind::File,
            PasteKind::Url,
            PasteKind::Color,
            PasteKind::Html,
            PasteKind::Rtf,
            PasteKind::Unknown,
        ];

        for is_dark in [false, true] {
            let palette = theme_palette(is_dark);
            let text_fg = if is_dark { 0xFFFF_FFFF } else { 0xFF00_0000 };

            assert_eq!(
                palette.header_background_for_kind(PasteKind::Unknown),
                if is_dark {
                    ThemePalette::DARK_UNKNOWN_SIDE_BAR
                } else {
                    ThemePalette::LIGHT_UNKNOWN_SIDE_BAR
                }
            );
            assert_eq!(
                palette.type_icon_for_kind(PasteKind::Unknown),
                if is_dark {
                    ThemePalette::DARK_UNKNOWN_ICON
                } else {
                    ThemePalette::LIGHT_UNKNOWN_ICON
                }
            );

            for kind in kinds {
                let bar = palette.header_background_for_kind(kind);
                let icon = palette.type_icon_for_kind(kind);
                let header = palette.fallback_card_header_for_kind(kind);
                assert_eq!(
                    bar, header.bg_bottom,
                    "flat header fallback must stay aligned with FallbackCardHeaderStyle::bg_bottom for {kind:?} (is_dark={is_dark})"
                );
                assert!(
                    contrast(bar, text_fg) >= 12.0,
                    "header text contrast too low for {kind:?} (is_dark={is_dark})"
                );
                assert!(
                    contrast(header.bg_top, header.title_color) >= 12.0
                        && contrast(header.bg_bottom, header.title_color) >= 12.0,
                    "fallback header title contrast too low for {kind:?} (is_dark={is_dark})"
                );
                assert!(
                    contrast(header.bg_top, header.subtitle_color) >= 4.5
                        && contrast(header.bg_bottom, header.subtitle_color) >= 4.5,
                    "fallback header subtitle contrast too low for {kind:?} (is_dark={is_dark})"
                );
                assert!(
                    contrast(header.badge_bg_top, header.badge_icon_color) >= 3.0
                        && contrast(header.badge_bg_bottom, header.badge_icon_color) >= 4.2,
                    "fallback header squircle badge glyph contrast too low for {kind:?} (is_dark={is_dark})"
                );
                assert!(
                    contrast(icon.bg_color, icon.color) >= 4.5,
                    "icon badge contrast too low for {kind:?} (is_dark={is_dark})"
                );
            }
        }

        // Source-recognized extracted header backgrounds must satisfy WCAG AA (>= 4.5:1) for both
        // title and subtitle across bright blues, medium blues, mid-grays, and extremes.
        for bg in [
            0xFF44_A5E5u32, // #0099FF extracted sky blue (black gives 7.76:1 vs white 2.71:1)
            0xFF3D_60CCu32, // #0033CC extracted blue (white 5.61:1; 0.78 alpha needs boost)
            0xFF76_7676u32, // mid-gray near WCAG crossover
            0xFFFF_FFFFu32,
            0xFF00_0000u32,
        ] {
            for alpha in [0.78, 0.85] {
                let colors = source_card_header_text_colors(bg, alpha);
                assert!(
                    contrast_ratio(colors.title_color, bg) >= 4.5,
                    "source title contrast below 4.5:1 for #{bg:08X}"
                );
                assert!(
                    contrast_ratio(colors.subtitle_color, bg) >= 4.5,
                    "source subtitle contrast below 4.5:1 for #{bg:08X} at alpha={alpha}"
                );
            }
        }
        assert_eq!(
            source_card_header_text_colors(0xFF44_A5E5, 0.85).title_color,
            BLACK_ARGB
        );
        assert_eq!(
            source_card_header_text_colors(0xFF3D_60CC, 0.78).title_color,
            WHITE_ARGB
        );
    }
}
