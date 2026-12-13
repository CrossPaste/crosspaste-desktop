import CrossPasteFFI
import Foundation
import SwiftUI

public enum ColorFormatting {
    public struct RGBAComponents: Equatable, Sendable {
        public let red: Double
        public let green: Double
        public let blue: Double
        public let alpha: Double
    }

    /// Converts a signed 32-bit ARGB integer (`0xAARRGGBB`) from Rust into normalized RGBA channels.
    public static func components(fromArgb argb: Int32) -> RGBAComponents {
        let bits = UInt32(bitPattern: argb)
        let alpha = Double((bits >> 24) & 0xFF) / 255.0
        let red = Double((bits >> 16) & 0xFF) / 255.0
        let green = Double((bits >> 8) & 0xFF) / 255.0
        let blue = Double(bits & 0xFF) / 255.0
        return RGBAComponents(red: red, green: green, blue: blue, alpha: alpha)
    }

    public static func swiftUIColor(fromArgb argb: Int32) -> Color {
        let c = components(fromArgb: argb)
        return Color(.sRGB, red: c.red, green: c.green, blue: c.blue, opacity: c.alpha)
    }

    public static func hexString(fromArgb argb: Int32) -> String {
        CrossPasteFFI.formatArgbHex(argb: argb)
    }

    /// Formats a signed 32-bit ARGB integer (`0xAARRGGBB`) in CSS/Kotlin CLI `#RRGGBB` / `#RRGGBBAA`
    /// notation (alpha last, matching Kotlin `PasteColor.toHexString` and `PasteContentEditor.parseColorHex`).
    public static func rgbaHexString(fromArgb argb: Int32) -> String {
        CrossPasteFFI.formatRgbaHex(argb: argb)
    }

    /// Formats a signed 32-bit ARGB integer (`0xAARRGGBB`) identically to Kotlin
    /// `PasteColor.toHexString()`: always 8 uppercase hex digits `#RRGGBBAA` (alpha last).
    public static func kotlinColorHexString(fromArgb argb: Int32) -> String {
        CrossPasteFFI.formatKotlinRgbaHex(argb: argb)
    }

    /// Parses `#RRGGBB` (alpha = `0xFF`) or `#RRGGBBAA` (alpha last) into a signed 32-bit ARGB integer,
    /// matching Kotlin `PasteContentEditor.parseColorHex`.
    public static func parseHexColor(_ raw: String) -> Int32? {
        CrossPasteFFI.parseHexColor(raw: raw)
    }

    /// Formats byte sizes identically to Kotlin `FileUtils.formatBytes`: binary 1024-based units
    /// (`B`, `KB`, `MB`, `GB`, `TB`) truncated to at most one decimal place without trailing `.0`.
    public static func formatByteCount(_ bytes: Int64) -> String {
        guard bytes > 0 else { return "" }
        if bytes < 1024 {
            return "\(bytes) B"
        }
        let units = ["B", "KB", "MB", "GB", "TB"]
        var value = Double(bytes)
        var unitIndex = 0
        while value >= 1024 && unitIndex < units.count - 1 {
            value /= 1024
            unitIndex += 1
        }
        let scaledTenths = Int64(value * 10.0)
        let whole = scaledTenths / 10
        let frac = scaledTenths % 10
        let formattedValue = frac == 0 ? "\(whole)" : "\(whole).\(frac)"
        return "\(formattedValue) \(units[unitIndex])"
    }

    public static func formatTimestamp(ms: Int64, now: Date = Date()) -> String {
        guard ms > 0 else { return "" }
        let date = Date(timeIntervalSince1970: TimeInterval(ms) / 1000.0)
        let delta = max(0, now.timeIntervalSince(date))
        if delta < 60 {
            return "Just now"
        }
        if delta < 3600 {
            return "\(Int(delta / 60))m ago"
        }
        if delta < 86_400 {
            return "\(Int(delta / 3600))h ago"
        }
        let formatter = DateFormatter()
        formatter.dateStyle = .short
        formatter.timeStyle = .short
        return formatter.string(from: date)
    }
}
