use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PasteTag {
    pub id: i64,
    pub name: String,
    /// ARGB as an unsigned 32-bit value stored in a Long.
    pub color: i64,
    pub sort_order: i64,
}

impl PasteTag {
    pub const COLORS: [i64; 8] = [
        0xFFFF_3B30,
        0xFFFF_9500,
        0xFFFF_CC00,
        0xFF4C_D964,
        0xFF00_7AFF,
        0xFFAF_52DE,
        0xFFFF_2D55,
        0xFF8E_8E93,
    ];

    /// Negative sort orders wrap around; Kotlin indexes with `%` and would throw. Sort orders
    /// are never negative in practice.
    pub fn color_for(sort_order: i64) -> i64 {
        Self::COLORS[sort_order.rem_euclid(Self::COLORS.len() as i64) as usize]
    }

    /// A new unsaved tag (`id = -1`) placed after `max_sort_order`.
    pub fn new_default(name: String, max_sort_order: i64) -> PasteTag {
        let sort_order = max_sort_order + 1;
        PasteTag {
            id: -1,
            name,
            color: Self::color_for(sort_order),
            sort_order,
        }
    }
}
