//! Selectable retention duration presets and option resolution for expiration cleanup.

use crosspaste_core::paste::PasteType;

/// Minimum persisted text retention period in minutes (`0` = disabled / keep forever).
pub const MIN_TEXT_RETENTION_MINUTES: i32 = 0;
/// Maximum persisted text retention period in minutes (365 days = 1 year).
pub const MAX_TEXT_RETENTION_MINUTES: i32 = 365 * 24 * 60;

/// All non-media, text-derived paste types governed by text expiration cleanup.
///
/// Includes `COLOR` because 6- and 8-digit TOTP/2FA codes (e.g. `482910`) are parsed as hex colors
/// by `TextToColorPlugin` and sorted ahead of plain `TEXT` by `SortPlugin`, as well as `HTML`/`RTF`
/// copied from browsers, mail clients, or editors, and `URL` magic links.
pub const TEXT_EXPIRATION_PASTE_TYPES: [i32; 5] = [
    PasteType::TEXT.code,
    PasteType::URL.code,
    PasteType::HTML.code,
    PasteType::RTF.code,
    PasteType::COLOR.code,
];

/// One selectable retention preset for text expiration cleanup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TextRetentionOption {
    /// Retention period in minutes (`0` means Forever / disabled).
    pub minutes: i32,
    pub quantity: i32,
    pub unit_key: &'static str,
}

/// Ordered preset durations for the "Keep text for" setting (covering 1–30 minute 2FA windows
/// plus longer intervals, defaulting to `0` / Forever).
pub const TEXT_RETENTION_OPTIONS: [TextRetentionOption; 12] = [
    TextRetentionOption {
        minutes: 0,
        quantity: 0,
        unit_key: "forever",
    },
    TextRetentionOption {
        minutes: 1,
        quantity: 1,
        unit_key: "minute",
    },
    TextRetentionOption {
        minutes: 2,
        quantity: 2,
        unit_key: "minute",
    },
    TextRetentionOption {
        minutes: 5,
        quantity: 5,
        unit_key: "minute",
    },
    TextRetentionOption {
        minutes: 10,
        quantity: 10,
        unit_key: "minute",
    },
    TextRetentionOption {
        minutes: 15,
        quantity: 15,
        unit_key: "minute",
    },
    TextRetentionOption {
        minutes: 30,
        quantity: 30,
        unit_key: "minute",
    },
    TextRetentionOption {
        minutes: 60,
        quantity: 1,
        unit_key: "hour",
    },
    TextRetentionOption {
        minutes: 24 * 60,
        quantity: 1,
        unit_key: "day",
    },
    TextRetentionOption {
        minutes: 7 * 24 * 60,
        quantity: 1,
        unit_key: "week",
    },
    TextRetentionOption {
        minutes: 30 * 24 * 60,
        quantity: 1,
        unit_key: "month",
    },
    TextRetentionOption {
        minutes: 365 * 24 * 60,
        quantity: 1,
        unit_key: "year",
    },
];

/// Clamps a persisted text retention value defensively to `0..=MAX_TEXT_RETENTION_MINUTES`.
pub const fn clamp_text_retention_minutes(minutes: i32) -> i32 {
    if minutes < MIN_TEXT_RETENTION_MINUTES {
        MIN_TEXT_RETENTION_MINUTES
    } else if minutes > MAX_TEXT_RETENTION_MINUTES {
        MAX_TEXT_RETENTION_MINUTES
    } else {
        minutes
    }
}

/// Resolves a text retention duration (in minutes) into a display option, reducing custom
/// CLI-configured values to their largest clean unit (`year` / `month` / `week` / `day` / `hour` /
/// `minute`).
pub fn text_retention_option_for_minutes(minutes: i32) -> TextRetentionOption {
    let clamped = clamp_text_retention_minutes(minutes);
    if let Some(&preset) = TEXT_RETENTION_OPTIONS
        .iter()
        .find(|opt| opt.minutes == clamped)
    {
        return preset;
    }
    const MINUTES_PER_YEAR: i32 = 365 * 24 * 60;
    const MINUTES_PER_MONTH: i32 = 30 * 24 * 60;
    const MINUTES_PER_WEEK: i32 = 7 * 24 * 60;
    const MINUTES_PER_DAY: i32 = 24 * 60;
    const MINUTES_PER_HOUR: i32 = 60;

    if clamped % MINUTES_PER_YEAR == 0 {
        TextRetentionOption {
            minutes: clamped,
            quantity: clamped / MINUTES_PER_YEAR,
            unit_key: "year",
        }
    } else if clamped % MINUTES_PER_MONTH == 0 {
        TextRetentionOption {
            minutes: clamped,
            quantity: clamped / MINUTES_PER_MONTH,
            unit_key: "month",
        }
    } else if clamped % MINUTES_PER_WEEK == 0 {
        TextRetentionOption {
            minutes: clamped,
            quantity: clamped / MINUTES_PER_WEEK,
            unit_key: "week",
        }
    } else if clamped % MINUTES_PER_DAY == 0 {
        TextRetentionOption {
            minutes: clamped,
            quantity: clamped / MINUTES_PER_DAY,
            unit_key: "day",
        }
    } else if clamped % MINUTES_PER_HOUR == 0 {
        TextRetentionOption {
            minutes: clamped,
            quantity: clamped / MINUTES_PER_HOUR,
            unit_key: "hour",
        }
    } else {
        TextRetentionOption {
            minutes: clamped,
            quantity: clamped,
            unit_key: "minute",
        }
    }
}

/// Returns [`TEXT_RETENTION_OPTIONS`] plus a sorted custom entry if `selected_minutes` is a valid
/// positive custom value not already present in the standard presets.
pub fn text_retention_options_for_value(selected_minutes: i32) -> Vec<TextRetentionOption> {
    let clamped = clamp_text_retention_minutes(selected_minutes);
    let mut options = TEXT_RETENTION_OPTIONS.to_vec();
    if clamped > 0 && !options.iter().any(|opt| opt.minutes == clamped) {
        let custom = text_retention_option_for_minutes(clamped);
        let pos = options
            .iter()
            .position(|opt| opt.minutes > clamped)
            .unwrap_or(options.len());
        options.insert(pos, custom);
    }
    options
}

/// Kotlin `CleanTime`: selectable retention periods for expiration-based cleanup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CleanTimeOption {
    pub index: i32,
    pub days: i32,
    pub quantity: i32,
    pub unit_key: &'static str,
}

/// Ordered 1:1 with Kotlin `CleanTime.entries` so stored config indexes remain compatible.
pub const CLEAN_TIME_OPTIONS: [CleanTimeOption; 16] = [
    CleanTimeOption {
        index: 0,
        days: 1,
        quantity: 1,
        unit_key: "day",
    },
    CleanTimeOption {
        index: 1,
        days: 2,
        quantity: 2,
        unit_key: "day",
    },
    CleanTimeOption {
        index: 2,
        days: 3,
        quantity: 3,
        unit_key: "day",
    },
    CleanTimeOption {
        index: 3,
        days: 4,
        quantity: 4,
        unit_key: "day",
    },
    CleanTimeOption {
        index: 4,
        days: 5,
        quantity: 5,
        unit_key: "day",
    },
    CleanTimeOption {
        index: 5,
        days: 6,
        quantity: 6,
        unit_key: "day",
    },
    CleanTimeOption {
        index: 6,
        days: 7,
        quantity: 1,
        unit_key: "week",
    },
    CleanTimeOption {
        index: 7,
        days: 14,
        quantity: 2,
        unit_key: "week",
    },
    CleanTimeOption {
        index: 8,
        days: 21,
        quantity: 3,
        unit_key: "week",
    },
    CleanTimeOption {
        index: 9,
        days: 30,
        quantity: 1,
        unit_key: "month",
    },
    CleanTimeOption {
        index: 10,
        days: 60,
        quantity: 2,
        unit_key: "month",
    },
    CleanTimeOption {
        index: 11,
        days: 90,
        quantity: 3,
        unit_key: "month",
    },
    CleanTimeOption {
        index: 12,
        days: 120,
        quantity: 4,
        unit_key: "month",
    },
    CleanTimeOption {
        index: 13,
        days: 150,
        quantity: 5,
        unit_key: "month",
    },
    CleanTimeOption {
        index: 14,
        days: 182,
        quantity: 6,
        unit_key: "month",
    },
    CleanTimeOption {
        index: 15,
        days: 365,
        quantity: 1,
        unit_key: "year",
    },
];

/// Resolves a stored `CleanTime` ordinal index, clamping out-of-range values defensively.
pub fn clean_time_by_index(index: i32) -> CleanTimeOption {
    let clamped = index.clamp(0, (CLEAN_TIME_OPTIONS.len() - 1) as i32) as usize;
    CLEAN_TIME_OPTIONS[clamped]
}
