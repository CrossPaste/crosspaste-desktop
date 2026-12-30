//! Devices pages, Detail views, Pairing Code, In-Window Modals, and Token Overlay CSS.

use std::fmt::Write;

use super::CssTokens;

pub(super) fn append_css(out: &mut String, tokens: &CssTokens) {
    let CssTokens {
        background,
        card_bg,
        card_border,
        content_bg,
        device_card_hover_bg,
        device_card_hover_shadow,
        devices_scrim_bg,
        dialog_disabled_bg,
        dialog_disabled_fg,
        error,
        error_bg,
        error_fg,
        error_soft,
        fab_border,
        fab_hover_shadow,
        fab_shadow,
        info_bg,
        info_fg,
        modal_border,
        modal_card_shadow,
        neutral_bg,
        neutral_fg,
        on_background,
        on_error,
        on_error_container_soft,
        on_primary,
        on_primary_container,
        on_secondary_container,
        on_surface,
        on_surface_variant,
        on_tertiary_container,
        outline,
        outline_variant,
        outline_variant_half,
        overflow_btn_bg,
        overflow_btn_hover_bg,
        pairing_modal_border,
        primary,
        primary_container,
        primary_half,
        qr_card_shadow,
        secondary_container,
        section_title,
        success_bg,
        success_color,
        success_fg,
        success_surface,
        surface,
        surface_container,
        surface_container_high,
        surface_container_low,
        surface_highest,
        surface_variant,
        tertiary_container,
        token_card_border,
        token_card_shadow,
        warning_bg,
        warning_color,
        warning_fg,
        ..
    } = tokens;
    let _ = write!(
        out,
        r#"
/* ============================================================================
 * Devices Pages, Detail Views, Pairing Code, In-Window Modals & Token Overlay
 * (1:1 Kotlin `ui/devices/*`, `TokenView.kt`, `PairingCodeContentView.kt`)
 * ============================================================================ */

@keyframes cp-spin {{
    from {{ transform: rotate(0deg); }}
    to   {{ transform: rotate(360deg); }}
}}

.cp-spinning {{
    animation: cp-spin 1s linear infinite;
}}

/* Individual Device Row Card (`DeviceRowContent.kt`: 16px radius, 16px padding) */
.cp-device-card {{
    background-color: {card_bg};
    border: 1px solid {card_border};
    border-radius: 16px;
    padding: 16px;
    transition: background-color 120ms ease, box-shadow 120ms ease;
}}

.cp-device-card.cp-clickable {{
    padding: 0;
}}

.cp-device-card.cp-clickable:hover {{
    background-color: {device_card_hover_bg};
    box-shadow: {device_card_hover_shadow};
}}

button.cp-device-card-main {{
    min-width: 0;
    min-height: 0;
    padding: 16px;
    margin: 0;
    border: none;
    border-radius: 15px;
    background-image: none;
    background-color: transparent;
    box-shadow: none;
    outline: none;
}}

button.cp-device-card-main.cp-has-trailing {{
    padding: 16px 8px 16px 16px;
}}

button.cp-device-card-main:hover,
button.cp-device-card-main:active {{
    background-image: none;
    background-color: transparent;
    box-shadow: none;
}}

button.cp-device-card-main:focus-visible {{
    outline: 2px solid {primary};
    outline-offset: -2px;
}}

.cp-device-card-trailing {{
    padding: 16px 16px 16px 0;
}}

.cp-device-platform-badge {{
    min-width: 48px;
    min-height: 48px;
    border-radius: 12px;
    background-color: {content_bg};
}}

.cp-device-name {{
    color: {on_background};
    font-size: 15px;
    font-weight: 600;
}}

.cp-device-this-marker {{
    color: {primary};
    font-size: 12px;
    font-weight: 700;
}}

.cp-device-os {{
    color: {on_surface_variant};
    font-size: 12px;
    font-weight: 400;
}}

.cp-device-channel-badge {{
    padding: 1px 7px;
    border-radius: 999px;
    font-size: 10px;
    font-weight: 600;
}}

.cp-device-channel-badge.cp-channel-lan {{
    background-color: {surface_container_high};
    color: {on_surface_variant};
}}

.cp-device-channel-badge.cp-channel-cloud-online {{
    background-color: {info_bg};
    color: {info_fg};
}}

.cp-device-channel-badge.cp-channel-cloud-offline {{
    background-color: {neutral_bg};
    color: {neutral_fg};
}}

.cp-device-channel-badge.cp-channel-dual {{
    background-color: {primary_container};
    color: {on_primary_container};
}}

.cp-device-legacy-hint {{
    margin-top: 2px;
    color: {warning_color};
    font-size: 11px;
    font-weight: 500;
}}

.cp-offline-toggle-lbl {{
    color: {on_surface_variant};
    font-size: 12px;
    font-weight: 500;
}}

/* Sync State Tag (`DeviceStateView.kt`: 24px height, 8px radius, 11px bold uppercase) */
.cp-sync-tag {{
    min-height: 24px;
    padding: 0 10px;
    border-radius: 8px;
    font-size: 11px;
    font-weight: 700;
    box-shadow: 0 1px 2px rgba(0, 0, 0, 0.08);
}}

.cp-sync-tag-connecting {{
    background-color: {primary};
    color: {on_primary};
}}

.cp-sync-tag-synced {{
    background-color: {success_bg};
    color: {success_fg};
}}

.cp-sync-tag-info {{
    background-color: {info_bg};
    color: {info_fg};
}}

.cp-sync-tag-paused {{
    background-color: {neutral_bg};
    color: {neutral_fg};
}}

.cp-sync-tag-disconnected {{
    background-color: {error_bg};
    color: {error_fg};
}}

.cp-sync-tag-warning {{
    background-color: {warning_bg};
    color: {warning_fg};
}}

.cp-sync-tag-incompatible {{
    background-color: {error};
    color: {on_error};
}}

/* Circular 32x32 Device Action & Overflow Buttons */
button.cp-device-circle-btn {{
    min-width: 32px;
    min-height: 32px;
    padding: 0;
    margin: 0;
    border-radius: 999px;
    background-image: none;
    border: none;
    box-shadow: none;
    outline: none;
    transition: background-color 120ms ease, opacity 120ms ease;
}}

button.cp-device-circle-btn:focus-visible {{
    outline: 2px solid {primary};
    outline-offset: 1px;
}}

button.cp-device-circle-btn.cp-circle-primary {{
    background-color: {primary_container};
    color: {on_primary_container};
}}

button.cp-device-circle-btn.cp-circle-primary:hover {{
    background-color: alpha({primary_container}, 0.85);
}}

button.cp-device-circle-btn.cp-circle-error {{
    background-color: {error_bg};
    color: {error_fg};
}}

button.cp-device-circle-btn.cp-circle-error:hover {{
    background-color: alpha({error_bg}, 0.85);
}}

button.cp-device-circle-btn.cp-circle-tertiary {{
    background-color: {tertiary_container};
    color: {on_tertiary_container};
}}

button.cp-device-circle-btn.cp-circle-tertiary:hover {{
    background-color: alpha({tertiary_container}, 0.85);
}}

button.cp-device-circle-btn.cp-circle-connecting {{
    background-color: {primary};
    color: {on_primary};
}}

button.cp-device-circle-btn.cp-circle-connecting:hover {{
    background-color: alpha({primary}, 0.88);
}}

button.cp-device-circle-btn.cp-circle-overflow {{
    background-color: {overflow_btn_bg};
    color: {on_surface_variant};
}}

button.cp-device-circle-btn.cp-circle-overflow:hover,
button.cp-device-circle-btn.cp-circle-overflow:active {{
    background-color: {overflow_btn_hover_bg};
}}

button.cp-nearby-refresh-btn {{
    min-width: 32px;
    min-height: 32px;
    padding: 0;
    margin: 0;
    border-radius: 999px;
    background-image: none;
    background-color: transparent;
    color: {primary};
    border: none;
    box-shadow: none;
    outline: none;
    transition: background-color 120ms ease;
}}

button.cp-nearby-refresh-btn:hover {{
    background-color: alpha({on_surface}, 0.06);
}}

button.cp-nearby-refresh-btn:disabled {{
    opacity: 0.9;
}}

/* Empty / Searching Nearby Devices Card (`24px` radius, `24px` padding) */
.cp-device-large-card {{
    background-color: {card_bg};
    border: 1px solid {card_border};
    border-radius: 24px;
    padding: 24px;
}}

.cp-device-empty-title {{
    color: {on_surface};
    font-size: 16px;
    font-weight: 500;
}}

.cp-device-empty-desc {{
    color: {on_surface_variant};
    font-size: 14px;
    font-weight: 400;
}}

.cp-promote-title {{
    color: {primary};
    font-size: 12px;
    font-weight: 600;
}}

button.cp-store-badge-btn {{
    min-height: 0;
    padding: 8px 12px;
    border-radius: 8px;
    background-image: none;
    background-color: {on_surface};
    color: {surface};
    border: none;
    box-shadow: none;
    outline: none;
    transition: background-color 120ms ease;
}}

button.cp-store-badge-btn:hover {{
    background-color: alpha({on_surface}, 0.88);
}}

.cp-store-badge-top {{
    color: {surface};
    font-size: 9px;
    font-weight: 400;
}}

.cp-store-badge-bottom {{
    color: {surface};
    font-size: 13px;
    font-weight: 600;
}}

/* Floating Action Button (`+ Add Device Manually`) */
button.cp-add-device-fab {{
    min-height: 40px;
    padding: 8px 16px;
    border-radius: 999px;
    background-image: none;
    background-color: {success_surface};
    color: {success_fg};
    border: 1px solid {fab_border};
    box-shadow: {fab_shadow};
    outline: none;
    font-size: 13px;
    font-weight: 500;
    transition: background-color 140ms ease, box-shadow 140ms ease;
}}

button.cp-add-device-fab:hover {{
    background-color: {success_bg};
    box-shadow: {fab_hover_shadow};
}}

button.cp-add-device-fab:focus-visible {{
    outline: 2px solid {primary};
    outline-offset: 2px;
}}

/* Incompatible Device Alert Card (`IncompatibleSection.kt`) */
.cp-incompatible-card {{
    background-color: {error_bg};
    border-radius: 24px;
    padding: 24px;
}}

.cp-incompatible-icon {{
    color: {error_soft};
}}

.cp-incompatible-title {{
    color: {error_fg};
    font-size: 16px;
    font-weight: 700;
}}

.cp-incompatible-desc {{
    color: {on_error_container_soft};
    font-size: 14px;
    font-weight: 400;
}}

/* Sync Control Section (`SyncControlSection.kt`) */
.cp-sync-control-card {{
    background-color: {card_bg};
    border: 1px solid {card_border};
    border-radius: 24px;
    padding: 12px 16px;
}}

.cp-sync-icon-tile {{
    min-width: 48px;
    min-height: 48px;
    border-radius: 12px;
    background-color: {secondary_container};
    color: {on_secondary_container};
}}

.cp-sync-row-title {{
    color: {on_surface};
    font-size: 14px;
    font-weight: 500;
}}

button.cp-sync-control-row {{
    padding: 4px 0;
    margin: 0;
    border-radius: 12px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
}}

button.cp-sync-control-row:hover {{
    background-color: alpha({on_surface}, 0.04);
}}

/* Device Info Card (`DeviceInfoSection.kt`, `CurrentDeviceDialog.kt`) */
.cp-device-info-card {{
    background-color: {card_bg};
    border: 1px solid {card_border};
    border-radius: 24px;
    padding: 8px 20px;
}}

.cp-device-info-card.cp-dialog-surface {{
    background-color: {surface_container};
    border: none;
}}

.cp-device-info-row {{
    padding: 12px 0;
}}

.cp-device-info-key {{
    color: {on_surface_variant};
    font-size: 14px;
    font-weight: 500;
}}

.cp-device-info-val {{
    color: {on_surface};
    font-size: 14px;
    font-weight: 400;
}}

.cp-device-info-sep {{
    min-height: 1px;
    background-color: {outline_variant_half};
}}

/* Pairing Code Page (`PairingCodeContentView.kt`) */
.cp-pairing-page-card {{
    background-color: {card_bg};
    border: 1px solid {card_border};
    border-radius: 24px;
}}

.cp-pairing-scanner-badge {{
    min-width: 48px;
    min-height: 48px;
    border-radius: 16px;
    background-color: {primary_container};
    color: {on_primary_container};
}}

.cp-pairing-locked-banner {{
    background-color: {error_bg};
    color: {error_fg};
    border-radius: 16px;
    padding: 12px 16px;
    font-size: 12px;
}}

.cp-pairing-title {{
    color: {on_surface};
    font-size: 24px;
    font-weight: 700;
}}

.cp-pairing-subtitle {{
    color: {on_surface_variant};
    font-size: 12px;
    font-weight: 400;
}}

.cp-pairing-qr-box {{
    background-color: #FFFFFF;
    border-radius: 24px;
    border: 1px solid {outline_variant};
    box-shadow: {qr_card_shadow};
}}

.cp-pairing-security-icon {{
    color: {success_color};
}}

.cp-pairing-security-text {{
    color: {on_surface_variant};
    font-size: 11px;
    font-weight: 500;
}}

.cp-pairing-expiry-text {{
    color: {outline};
    font-size: 11px;
    font-weight: 500;
    letter-spacing: 0.5px;
}}

button.cp-pairing-remote-row {{
    min-height: 56px;
    padding: 12px 16px;
    border-radius: 12px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    color: {on_surface};
    font-size: 14px;
    font-weight: 400;
    transition: background-color 120ms ease;
}}

button.cp-pairing-remote-row:hover {{
    background-color: alpha({on_surface}, 0.04);
}}

/* Centered In-Window Devices Modal Overlay (`DevicesModalOverlay`) */
.cp-devices-modal-scrim {{
    background-color: {devices_scrim_bg};
}}

.cp-devices-modal-card {{
    background-color: {surface};
    border: 1px solid {modal_border};
    border-radius: 24px;
    padding: 20px;
    box-shadow: {modal_card_shadow};
}}

/* Pairing v3 Material 3 AlertDialog surface (`PairingV3TrustDeviceDialog.kt`: surfaceContainerHigh, 28px radius, 24px padding) */
.cp-devices-modal-card.cp-pairing-modal-card {{
    background-color: {surface_container_high};
    border: 1px solid {pairing_modal_border};
    border-radius: 28px;
    padding: 24px;
}}

.cp-dialog-title {{
    color: {on_surface};
    font-size: 20px;
    font-weight: 600;
}}

.cp-pairing-dialog-title {{
    color: {on_surface};
    font-size: 24px;
    font-weight: 400;
}}

.cp-dialog-desc {{
    color: {on_surface_variant};
    font-size: 13px;
    font-weight: 400;
}}

.cp-pairing-dialog-desc {{
    color: {on_surface_variant};
    font-size: 14px;
    font-weight: 400;
}}

.cp-dialog-field-label {{
    color: {on_surface_variant};
    font-size: 12px;
    font-weight: 500;
}}

entry.cp-dialog-entry {{
    min-height: 40px;
    padding: 0 12px;
    border-radius: 10px;
    background-image: none;
    background-color: {surface_container_low};
    color: {on_surface};
    border: 1px solid {outline_variant};
    box-shadow: none;
    outline: none;
    font-size: 14px;
}}

entry.cp-dialog-entry.cp-mono {{
    font-family: monospace;
}}

entry.cp-dialog-entry:focus-within {{
    border-color: {primary};
}}

button.cp-dialog-close-btn {{
    min-width: 32px;
    min-height: 32px;
    padding: 0;
    border-radius: 999px;
    background-image: none;
    background-color: transparent;
    color: {on_surface_variant};
    border: none;
    box-shadow: none;
    outline: none;
}}

button.cp-dialog-close-btn:hover {{
    background-color: alpha({on_surface}, 0.08);
    color: {on_surface};
}}

button.cp-dialog-text-btn {{
    min-height: 40px;
    padding: 0 12px;
    border-radius: 999px;
    background-image: none;
    background-color: transparent;
    color: {primary};
    border: none;
    box-shadow: none;
    outline: none;
    font-size: 14px;
    font-weight: 500;
}}

button.cp-dialog-text-btn:hover {{
    background-color: alpha({primary}, 0.08);
}}

button.cp-dialog-text-btn:disabled,
button.cp-dialog-text-btn:disabled label {{
    color: {dialog_disabled_fg};
    opacity: 1.0;
}}

button.cp-dialog-error-text-btn {{
    min-height: 40px;
    padding: 0 12px;
    border-radius: 999px;
    background-image: none;
    background-color: transparent;
    color: {error};
    border: none;
    box-shadow: none;
    outline: none;
    font-size: 14px;
    font-weight: 500;
}}

button.cp-dialog-error-text-btn:hover {{
    background-color: alpha({error}, 0.08);
}}

button.cp-dialog-error-text-btn:disabled,
button.cp-dialog-error-text-btn:disabled label {{
    color: {dialog_disabled_fg};
    opacity: 1.0;
}}

button.cp-dialog-filled-btn {{
    min-height: 40px;
    padding: 0 24px;
    border-radius: 999px;
    background-image: none;
    background-color: {primary};
    color: {on_primary};
    border: none;
    box-shadow: none;
    outline: none;
    font-size: 14px;
    font-weight: 500;
}}

button.cp-dialog-filled-btn:hover {{
    background-color: alpha({primary}, 0.88);
}}

button.cp-dialog-filled-btn:disabled {{
    background-color: {dialog_disabled_bg};
    color: {dialog_disabled_fg};
    opacity: 1.0;
}}

button.cp-dialog-filled-btn:disabled label {{
    color: {dialog_disabled_fg};
    opacity: 1.0;
}}

button.cp-dialog-error-btn {{
    min-height: 40px;
    padding: 0 24px;
    border-radius: 999px;
    background-image: none;
    background-color: {error};
    color: {on_error};
    border: none;
    box-shadow: none;
    outline: none;
    font-size: 14px;
    font-weight: 500;
}}

button.cp-dialog-error-btn:hover {{
    background-color: alpha({error}, 0.88);
}}

button.cp-dialog-error-btn:disabled {{
    background-color: {dialog_disabled_bg};
    color: {dialog_disabled_fg};
    opacity: 1.0;
}}

button.cp-dialog-error-btn:disabled label {{
    color: {dialog_disabled_fg};
    opacity: 1.0;
}}

button.cp-dialog-tonal-btn {{
    min-height: 40px;
    padding: 0 24px;
    border-radius: 999px;
    background-image: none;
    background-color: {secondary_container};
    color: {on_secondary_container};
    border: none;
    box-shadow: none;
    outline: none;
    font-size: 14px;
    font-weight: 500;
}}

button.cp-dialog-tonal-btn:hover {{
    background-color: alpha({secondary_container}, 0.85);
}}

button.cp-dialog-tonal-btn:disabled {{
    background-color: {dialog_disabled_bg};
    color: {dialog_disabled_fg};
    opacity: 1.0;
}}

button.cp-dialog-tonal-btn:disabled label {{
    color: {dialog_disabled_fg};
    opacity: 1.0;
}}

spinner.cp-dialog-btn-spinner {{
    min-width: 16px;
    min-height: 16px;
    color: currentColor;
}}

.cp-dialog-title-sm {{
    font-size: 17px;
    font-weight: 600;
    color: {on_surface};
}}

/* Secondary Settings Sub-Pages (MCP, OCR, CLI Tool, Plugins, Notifications, ChangeLog, Share, Shortcuts) */
.cp-code-text {{
    font-family: monospace;
    font-size: 12px;
    color: {on_surface_variant};
}}

.cp-shortcut-capture-box {{
    min-height: 44px;
    padding: 0 16px;
    border-radius: 8px;
    border: 1.5px solid {primary};
    background-color: {surface_container};
}}

.cp-shortcut-waiting {{
    font-size: 12.5px;
    color: {on_surface_variant};
}}

.cp-shortcut-unassigned {{
    font-size: 12px;
    font-weight: 500;
    color: {on_surface_variant};
}}

/* Total min-height 48px = 28px content + 10px*2 padding (matches Kotlin xxxxLarge 48dp & macOS/Windows 48px) */
.cp-ocr-lang-row {{
    min-height: 28px;
    padding: 10px 16px;
}}

.cp-ocr-index-lbl {{
    font-size: 13px;
    font-weight: 500;
    color: {on_surface_variant};
}}

.cp-ocr-lang-name-selected {{
    font-size: 14px;
    font-weight: 500;
    color: {on_surface};
}}

.cp-ocr-lang-code {{
    font-family: monospace;
    font-size: 11px;
    color: {on_surface_variant};
}}

button.cp-ocr-move-btn {{
    min-width: 24px;
    min-height: 24px;
    padding: 0;
    border-radius: 6px;
    background-image: none;
    background-color: transparent;
    color: {on_surface_variant};
    border: none;
    box-shadow: none;
}}

button.cp-ocr-move-btn:hover {{
    background-color: alpha({on_surface}, 0.06);
}}

button.cp-ocr-move-btn:disabled {{
    opacity: 0.30;
}}

button.cp-ocr-pill-add {{
    min-height: 26px;
    padding: 3px 12px;
    border-radius: 12px;
    background-image: none;
    background-color: {primary_container};
    color: {on_primary_container};
    border: none;
    box-shadow: none;
    font-size: 12px;
    font-weight: 500;
}}

button.cp-ocr-pill-add:hover {{
    background-color: alpha({primary_container}, 0.85);
}}

button.cp-ocr-pill-remove {{
    min-height: 26px;
    padding: 3px 12px;
    border-radius: 12px;
    background-image: none;
    background-color: alpha({error}, 0.18);
    color: {error};
    border: none;
    box-shadow: none;
    font-size: 12px;
    font-weight: 500;
}}

button.cp-ocr-pill-remove:hover {{
    background-color: alpha({error}, 0.26);
}}

.cp-row-disabled {{
    opacity: 0.55;
}}

button.cp-cli-action-btn {{
    min-height: 30px;
    padding: 4px 10px;
    border-radius: 6px;
    background-image: none;
    background-color: transparent;
    color: {primary};
    border: none;
    box-shadow: none;
    font-size: 13px;
    font-weight: 600;
}}

button.cp-cli-action-btn:hover {{
    background-color: alpha({primary}, 0.08);
}}

button.cp-cli-action-btn:disabled {{
    color: {on_surface_variant};
    opacity: 0.65;
}}

.cp-cli-status-available {{
    font-size: 12px;
    color: {primary};
}}

.cp-cli-status-unavailable {{
    font-size: 12px;
    color: {error};
}}

.cp-cli-status-muted {{
    font-size: 12px;
    color: {on_surface_variant};
}}

/* Total min-height 44px = 24px content + 10px*2 padding (matches macOS/Windows 44px shell row) */
.cp-cli-shell-row {{
    min-height: 24px;
    padding: 10px 16px;
}}

.cp-cli-shell-name {{
    font-family: monospace;
    font-size: 13px;
    color: {on_surface};
}}

.cp-cli-shell-path {{
    font-family: monospace;
    font-size: 11px;
    color: {on_surface_variant};
}}

/* Total min-height 60px = 40px content + 10px*2 padding inherited from .cp-setting-row (matches Kotlin/macOS/Windows 60px) */
.cp-plugin-row {{
    min-height: 40px;
}}

.cp-plugin-disabled-text {{
    opacity: 0.38;
}}

.cp-plugins-empty-lbl {{
    font-size: 13px;
    color: {on_surface_variant};
}}

.cp-plugin-consent-detail {{
    font-size: 12px;
    color: {on_surface};
}}

button.cp-notif-header-btn {{
    min-height: 28px;
    padding: 4px 8px;
    border-radius: 6px;
    background-image: none;
    background-color: transparent;
    color: {primary};
    border: none;
    box-shadow: none;
    font-size: 13px;
    font-weight: 500;
}}

button.cp-notif-header-btn:hover {{
    background-color: alpha({primary}, 0.08);
}}

button.cp-notif-header-btn:disabled {{
    color: alpha({on_surface_variant}, 0.40);
}}

.cp-notif-empty-lbl {{
    font-size: 14px;
    color: {on_surface_variant};
}}

.cp-notif-time-lbl {{
    font-size: 11px;
    color: {on_surface_variant};
}}

.cp-notif-entry-card {{
    padding: 16px;
}}

.cp-notif-entry-title {{
    font-size: 14px;
    font-weight: 500;
    color: {on_surface};
}}

.cp-notif-entry-msg {{
    font-size: 12px;
    color: {on_surface_variant};
}}

.cp-changelog-update-banner {{
    background-color: {primary_container};
    border-radius: 12px;
    padding: 16px;
}}

.cp-changelog-update-title {{
    font-size: 14px;
    font-weight: 600;
    color: {on_primary_container};
}}

.cp-changelog-version {{
    font-size: 20px;
    font-weight: 700;
    color: {on_surface};
}}

.cp-changelog-date {{
    font-size: 12px;
    color: {on_surface_variant};
}}

.cp-changelog-heading {{
    font-size: 14px;
    font-weight: 600;
    color: {on_surface};
}}

.cp-changelog-body {{
    font-size: 13px;
    color: {on_surface_variant};
}}

button.cp-changelog-toggle-btn {{
    min-height: 28px;
    padding: 4px 8px 4px 4px;
    border-radius: 6px;
    background-image: none;
    background-color: transparent;
    color: {primary};
    border: none;
    box-shadow: none;
    font-size: 13px;
    font-weight: 600;
}}

button.cp-changelog-toggle-btn:hover {{
    background-color: alpha({primary}, 0.08);
}}

.cp-share-preview-text {{
    font-size: 14px;
    font-weight: 400;
    color: {on_surface_variant};
}}

button.cp-share-tile-btn {{
    min-width: 0;
    min-height: 0;
    padding: 8px 0;
    border-radius: 12px;
    background-image: none;
    background-color: transparent;
    border: none;
    box-shadow: none;
    outline: none;
    transition: background-color 120ms ease;
}}

button.cp-share-tile-btn:hover {{
    background-image: none;
    background-color: alpha({on_surface}, 0.06);
}}

button.cp-share-tile-btn:active {{
    background-image: none;
    background-color: alpha({on_surface}, 0.10);
}}

button.cp-share-tile-btn:focus-visible {{
    background-image: none;
    background-color: alpha({on_surface}, 0.06);
    outline: 2px solid {primary};
    outline-offset: 1px;
}}

.cp-share-tile-label {{
    font-size: 12px;
    font-weight: 500;
    color: {section_title};
}}

/* Pairing v3 Peer Identity Row & 6-Digit PIN Boxes (`PlatformScope.kt#tokenDeviceStyle`, `TokenInputRow.kt`, `TokenView.kt`) */
.cp-pairing-peer-row {{
    background-color: transparent;
    padding: 0;
}}

.cp-device-platform-badge.cp-token-device-badge {{
    background-color: {background};
}}

.cp-pairing-fingerprint {{
    font-family: monospace;
    font-size: 12px;
    font-weight: 500;
    color: {on_surface_variant};
}}

.cp-pin-row.cp-locked {{
    opacity: 0.5;
}}

.cp-pin-digit-box {{
    min-width: 32px;
    min-height: 44px;
    padding: 1px;
    border-radius: 12px;
    background-color: {surface_highest};
    border: 1px solid {outline_variant};
}}

.cp-pin-digit-box.cp-active {{
    padding: 0;
    border: 2px solid {primary};
}}

.cp-pin-digit-box.cp-error {{
    padding: 0;
    border: 2px solid {error};
}}

.cp-pin-digit-box.cp-token-display {{
    padding: 1px;
    border: 1px solid {primary_half};
}}

@keyframes cp-caret-blink {{
    0% {{ opacity: 1.0; }}
    49% {{ opacity: 1.0; }}
    50% {{ opacity: 0.0; }}
    99% {{ opacity: 0.0; }}
    100% {{ opacity: 1.0; }}
}}

.cp-pin-caret {{
    min-width: 2px;
    min-height: 28px;
    border-radius: 1px;
    background-color: {primary};
    animation: cp-caret-blink 1.06s linear infinite;
}}

.cp-pin-digit-lbl {{
    font-family: monospace;
    font-size: 28px;
    font-weight: 400;
    color: {primary};
}}

.cp-pin-digit-box.cp-error .cp-pin-digit-lbl {{
    color: {error};
}}

.cp-pairing-error-lbl {{
    color: {error};
    font-size: 12px;
    font-weight: 400;
}}

/* Floating Top-Centered Acceptor Token Card (`TokenPopupOverlay` / `TokenView.kt`) */
.cp-token-popup-card {{
    min-width: 320px;
    background-color: {surface_container};
    border: 1px solid {token_card_border};
    border-radius: 16px;
    box-shadow: {token_card_shadow};
}}

.cp-token-popup-title {{
    color: {on_surface_variant};
    font-size: 22px;
    font-weight: 400;
}}

.cp-token-popup-device {{
    color: {on_surface};
    font-size: 14px;
    font-weight: 500;
}}

.cp-token-popup-meta {{
    color: {on_surface_variant};
    font-size: 12px;
    font-weight: 400;
}}

.cp-token-popup-state-primary {{
    color: {primary};
    font-size: 12px;
    font-weight: 400;
}}

.cp-token-popup-state-error {{
    color: {error};
    font-size: 12px;
    font-weight: 400;
}}

.cp-token-progress-track {{
    min-height: 6px;
    border-radius: 999px;
    background-color: {surface_variant};
}}

.cp-token-progress-fill {{
    min-height: 6px;
    border-radius: 999px;
    background-color: {primary};
}}

"#
    );
}
