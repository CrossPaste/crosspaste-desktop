//! Export and Import pages for the GTK4 Main Window (1:1 parity with Kotlin
//! `PasteExportContentView.kt` / `PasteImportContentView.kt`, macOS `StorageViews.swift`,
//! and Windows `StorageViews.cs`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use crosspaste_ui_core::{NotificationMessageType, PasteKind, TextArg};
use gtk4::glib;
use gtk4::pango;
use gtk4::prelude::*;

use crate::icons::CrossPasteIcon;
use crate::stores::storage_store::{
    EXPORTABLE_PASTE_KINDS, ImportOutcomeModel, ImportOutcomePresentation, clamp_transfer_progress,
    export_kind_css_class, export_kind_icon, export_kind_label_key,
    format_selected_import_file_details, transfer_progress_percent,
};
use crate::ui::icons::icon_image;
use crate::ui::main_window::MainWindowController;
use crate::ui::main_window::widgets::{
    DIVIDER_INSET_NORMAL, SettingRowOptions, WrapFlowBox, open_file_chooser, open_folder_chooser,
    section_header, setting_counter_control, setting_list_item, setting_list_item_with_options,
    setting_section_card, setting_switch_item,
};
use crate::ui::search::paste_card::sanitize_for_gtk_label;

/// Identifies whether a mounted bottom action bar belongs to Export or Import.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransferBottomBarMode {
    Export,
    Import,
}

/// Weak handle to the mounted Export/Import bottom action bar (`InnerScaffold.bottomBar`)
/// enabling flicker-free in-place progress updates without rebuilding the page.
#[derive(Clone)]
pub struct TransferBottomBarHandle {
    mode: TransferBottomBarMode,
    progress_bar: glib::WeakRef<gtk4::ProgressBar>,
    action_btn: glib::WeakRef<gtk4::Button>,
    action_label: glib::WeakRef<gtk4::Label>,
}

impl TransferBottomBarHandle {
    pub fn mode(&self) -> TransferBottomBarMode {
        self.mode
    }

    /// Updates progress bar visibility/fraction and bottom button label/sensitivity in place.
    /// Returns `false` if any underlying widget has been dropped.
    pub fn sync(
        &self,
        ctrl: &MainWindowController,
        running: bool,
        progress: f32,
        can_run: bool,
    ) -> bool {
        let (Some(bar), Some(btn), Some(lbl)) = (
            self.progress_bar.upgrade(),
            self.action_btn.upgrade(),
            self.action_label.upgrade(),
        ) else {
            return false;
        };

        let clamped = clamp_transfer_progress(progress);
        let pct = transfer_progress_percent(clamped);

        bar.set_visible(running);
        bar.set_fraction(f64::from(clamped));

        let text = match self.mode {
            TransferBottomBarMode::Export => {
                if running {
                    format!("{pct}%")
                } else {
                    ctrl.translate("export")
                }
            }
            TransferBottomBarMode::Import => {
                if running {
                    ctrl.translate_arg("importing_progress", "percent", &pct.to_string())
                } else {
                    ctrl.translate("import")
                }
            }
        };
        lbl.set_text(&sanitize_for_gtk_label(&text));
        btn.set_sensitive(can_run);
        true
    }
}

/// Weak handle to mounted Export type chips so toggling selection updates chip classes
/// in place without tearing down the page or disturbing keyboard focus.
#[derive(Clone)]
pub struct ActiveExportChipsHandle {
    chips: Vec<(PasteKind, glib::WeakRef<gtk4::Button>)>,
}

impl ActiveExportChipsHandle {
    /// Synchronizes every mounted chip's `cp-selected` class in place.
    /// Returns `false` if any underlying button has been dropped.
    pub fn sync_selected(&self, selected_kinds: &HashSet<PasteKind>) -> bool {
        if self.chips.is_empty() {
            return false;
        }
        for (kind, weak_btn) in &self.chips {
            let Some(btn) = weak_btn.upgrade() else {
                return false;
            };
            if selected_kinds.contains(kind) {
                btn.add_css_class("cp-selected");
            } else {
                btn.remove_css_class("cp-selected");
            }
        }
        true
    }
}

// ============================================================================
// Export Route (`PasteExportContentView.kt`)
// ============================================================================

/// Builds the Export page body, its fixed bottom bar (`InnerScaffold.bottomBar`), and weak
/// in-place handles for the bottom bar and type chips.
pub fn build_export_page(
    ctrl: &Rc<MainWindowController>,
) -> (
    gtk4::Widget,
    gtk4::Widget,
    TransferBottomBarHandle,
    ActiveExportChipsHandle,
) {
    let palette = ctrl.palette.get();
    let state = ctrl.stores.storage.borrow().export_state().clone();
    let is_exporting = state.is_exporting;

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 8);

    // 1. Select export type (`FlowRow` of tinted pill chips)
    root.append(&section_header(
        &ctrl.translate("select_export_type"),
        0,
        None,
    ));

    let type_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    type_card.add_css_class("cp-setting-card");
    type_card.set_overflow(gtk4::Overflow::Hidden);

    let flow = WrapFlowBox::new(8, 8);
    flow.add_css_class("cp-export-chip-flow");
    flow.set_margin_top(12);
    flow.set_margin_bottom(12);
    flow.set_margin_start(16);
    flow.set_margin_end(16);

    let mut chip_refs = Vec::with_capacity(EXPORTABLE_PASTE_KINDS.len());
    for kind in EXPORTABLE_PASTE_KINDS {
        let selected = state.selected_kinds.contains(&kind);
        let label = ctrl.translate(export_kind_label_key(kind));
        let chip = build_export_type_chip(ctrl, kind, &label, selected, !is_exporting);
        chip_refs.push((kind, chip.downgrade()));
        flow.append(&chip);
    }
    type_card.append(&flow);
    root.append(&type_card);
    let chips_handle = ActiveExportChipsHandle { chips: chip_refs };

    // 2. Advanced filtering (`Export tagged items only`, `Max backup file size` toggle + counter)
    root.append(&section_header(
        &ctrl.translate("advanced_filtering"),
        16,
        None,
    ));

    let mut filter_rows: Vec<gtk4::Widget> = vec![
        {
            let c = ctrl.clone();
            setting_switch_item(
                Some((CrossPasteIcon::Sell, palette.icon_colors.green)),
                &ctrl.translate("export_tagged_only"),
                None,
                state.tagged_only,
                !is_exporting,
                Box::new(move |enabled| c.set_export_tagged_only(enabled)),
            )
        },
        {
            let c = ctrl.clone();
            setting_switch_item(
                Some((CrossPasteIcon::Storage, palette.icon_colors.amber)),
                &ctrl.translate("max_back_up_file_size"),
                None,
                state.size_filter_enabled,
                !is_exporting,
                Box::new(move |enabled| c.set_export_size_filter_enabled(enabled)),
            )
        },
    ];

    if state.size_filter_enabled {
        let (counter, _counter_handle) = {
            let c = ctrl.clone();
            setting_counter_control(
                state.max_file_size_mib.max(0),
                0,
                None,
                1,
                "MB",
                !is_exporting,
                Rc::new(move |next_val| c.set_export_max_file_size_mib(next_val)),
            )
        };
        filter_rows.push(setting_list_item(
            Some((CrossPasteIcon::Storage, palette.icon_colors.amber)),
            &ctrl.translate("max_back_up_file_size"),
            None,
            Some(counter.upcast()),
            false,
            None,
        ));
    }

    root.append(&setting_section_card(filter_rows, DIVIDER_INSET_NORMAL));

    // 3. Fixed bottom action bar
    let (bottom_bar, handle) = build_transfer_bottom_bar(
        ctrl,
        TransferBottomBarMode::Export,
        is_exporting,
        state.progress,
        state.can_export(),
        {
            let c = ctrl.clone();
            Rc::new(move || {
                if !c.stores.storage.borrow().export_state().can_export() {
                    return;
                }
                let c2 = c.clone();
                open_folder_chooser(
                    &c.window,
                    &c.translate("export"),
                    &c.translate("confirm"),
                    &c.translate("cancel"),
                    Box::new(move |export_dir| {
                        c2.start_configured_export(export_dir);
                    }),
                );
            })
        },
    );

    (root.upcast(), bottom_bar, handle, chips_handle)
}

fn build_export_type_chip(
    ctrl: &Rc<MainWindowController>,
    kind: PasteKind,
    label: &str,
    selected: bool,
    enabled: bool,
) -> gtk4::Button {
    let btn = gtk4::Button::new();
    btn.add_css_class("cp-export-type-chip");
    btn.add_css_class(export_kind_css_class(kind));
    if selected {
        btn.add_css_class("cp-selected");
    }
    btn.set_sensitive(enabled);
    btn.set_valign(gtk4::Align::Center);
    btn.set_halign(gtk4::Align::Start);

    let inner = gtk4::Box::new(gtk4::Orientation::Horizontal, 6);
    inner.set_valign(gtk4::Align::Center);

    let icon = icon_image(export_kind_icon(kind), 16);
    icon.add_css_class("cp-export-chip-icon");
    inner.append(&icon);

    let lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(label)));
    lbl.add_css_class("cp-export-chip-label");
    lbl.set_single_line_mode(true);
    inner.append(&lbl);

    btn.set_child(Some(&inner));

    let c = ctrl.clone();
    btn.connect_clicked(move |_| c.toggle_export_kind(kind));
    btn
}

// ============================================================================
// Import Route (`PasteImportContentView.kt`)
// ============================================================================

/// Builds the Import page body and its fixed bottom bar (`ImportBottomBar`).
pub fn build_import_page(
    ctrl: &Rc<MainWindowController>,
) -> (gtk4::Widget, gtk4::Widget, TransferBottomBarHandle) {
    let state = ctrl.stores.storage.borrow().import_state().clone();
    let is_importing = state.is_importing;

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 16);
    root.set_vexpand(false);

    // 1. File picker card (`EmptyFilePicker` or `SelectedFileRow`)
    let file_card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    file_card.add_css_class("cp-setting-card");
    file_card.set_vexpand(false);
    file_card.set_overflow(gtk4::Overflow::Hidden);

    let file_content = if let Some(ref path) = state.selected_path {
        build_selected_file_row(ctrl, path, !is_importing)
    } else {
        build_empty_file_picker(ctrl, !is_importing)
    };
    file_card.append(&file_content);
    root.append(&file_card);

    // 2. Dismissible import outcome card (`ImportOutcomeCard`)
    if let Some(ref outcome) = state.outcome {
        root.append(&build_import_outcome_card(ctrl, outcome));
    }

    // 3. Persistent merge notice banner (`AlertCard`)
    root.append(&build_inline_alert_card(
        &ctrl.translate("import_data_merge_notice"),
        None,
        NotificationMessageType::Info,
        None,
    ));

    // 4. Fixed bottom action bar (`ImportBottomBar`)
    let (bottom_bar, handle) = build_transfer_bottom_bar(
        ctrl,
        TransferBottomBarMode::Import,
        is_importing,
        state.progress,
        state.can_import(),
        {
            let c = ctrl.clone();
            Rc::new(move || c.start_selected_import())
        },
    );

    (root.upcast(), bottom_bar, handle)
}

fn open_import_file_picker(ctrl: &Rc<MainWindowController>) {
    if ctrl.stores.storage.borrow().import_state().is_importing {
        return;
    }
    let c = ctrl.clone();
    open_file_chooser(
        &ctrl.window,
        &ctrl.translate("select_import_file"),
        &ctrl.translate("confirm"),
        &ctrl.translate("cancel"),
        Some(("CrossPaste Archive (*.data)", "*.data")),
        Box::new(move |path| {
            c.select_import_file(PathBuf::from(path));
        }),
    );
}

fn build_empty_file_picker(ctrl: &Rc<MainWindowController>, enabled: bool) -> gtk4::Widget {
    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    stack.add_css_class("cp-import-empty-picker");
    stack.set_halign(gtk4::Align::Fill);
    stack.set_hexpand(true);

    // 64×64 primaryContainer circular hero badge with 32px UploadFile icon
    // (`enormous = 64dp`, `RoundedCornerShape(xxLarge = 32dp)` in `PasteImportContentView.kt`).
    let badge = gtk4::Box::new(gtk4::Orientation::Horizontal, 0);
    badge.add_css_class("cp-import-hero-badge");
    badge.set_size_request(64, 64);
    badge.set_hexpand(false);
    badge.set_vexpand(false);
    badge.set_halign(gtk4::Align::Center);
    badge.set_valign(gtk4::Align::Center);
    let icon = icon_image(CrossPasteIcon::UploadFile, 32);
    icon.set_halign(gtk4::Align::Center);
    icon.set_valign(gtk4::Align::Center);
    icon.set_hexpand(true);
    icon.set_vexpand(false);
    badge.append(&icon);
    stack.append(&badge);

    let title = gtk4::Label::new(Some(&sanitize_for_gtk_label(
        &ctrl.translate("select_import_file"),
    )));
    title.add_css_class("cp-import-empty-title");
    title.set_wrap(true);
    title.set_justify(gtk4::Justification::Center);
    title.set_halign(gtk4::Align::Center);
    title.set_margin_top(16);
    stack.append(&title);

    let hint = gtk4::Label::new(Some(&sanitize_for_gtk_label(
        &ctrl.translate("import_file_hint"),
    )));
    hint.add_css_class("cp-import-empty-hint");
    hint.set_wrap(true);
    hint.set_justify(gtk4::Justification::Center);
    hint.set_halign(gtk4::Align::Center);
    hint.set_margin_top(6);
    stack.append(&hint);

    let browse_btn =
        gtk4::Button::with_label(&sanitize_for_gtk_label(&ctrl.translate("browse_files")));
    browse_btn.add_css_class("cp-import-browse-btn");
    browse_btn.set_halign(gtk4::Align::Center);
    browse_btn.set_margin_top(16);
    browse_btn.set_sensitive(enabled);
    {
        let c = ctrl.clone();
        browse_btn.connect_clicked(move |_| open_import_file_picker(&c));
    }
    stack.append(&browse_btn);

    stack.upcast()
}

fn build_selected_file_row(
    ctrl: &Rc<MainWindowController>,
    path: &Path,
    enabled: bool,
) -> gtk4::Widget {
    let palette = ctrl.palette.get();
    let (file_name, details) = format_selected_import_file_details(path);

    let trailing = gtk4::Box::new(gtk4::Orientation::Horizontal, 4);
    trailing.set_valign(gtk4::Align::Center);

    let change_btn = gtk4::Button::with_label(&sanitize_for_gtk_label(&ctrl.translate("change")));
    change_btn.add_css_class("cp-text-btn");
    change_btn.set_sensitive(enabled);
    {
        let c = ctrl.clone();
        change_btn.connect_clicked(move |_| open_import_file_picker(&c));
    }
    trailing.append(&change_btn);

    let remove_btn = gtk4::Button::new();
    remove_btn.add_css_class("cp-import-remove-btn");
    remove_btn.set_size_request(28, 28);
    remove_btn.set_valign(gtk4::Align::Center);
    remove_btn.set_sensitive(enabled);
    remove_btn.set_tooltip_text(Some(&ctrl.translate("remove")));
    remove_btn.set_child(Some(&icon_image(CrossPasteIcon::Close, 16)));
    {
        let c = ctrl.clone();
        remove_btn.connect_clicked(move |_| c.clear_selected_import_file());
    }
    trailing.append(&remove_btn);

    setting_list_item_with_options(
        Some((CrossPasteIcon::FolderZip, palette.icon_colors.amber)),
        &file_name,
        Some(&details),
        Some(trailing.upcast()),
        false,
        SettingRowOptions::middle_ellipsize_single_line(),
        None,
    )
}

fn build_import_outcome_card(
    ctrl: &Rc<MainWindowController>,
    outcome: &ImportOutcomeModel,
) -> gtk4::Widget {
    let presentation = ImportOutcomePresentation::classify(&outcome.result);
    let title = match presentation {
        ImportOutcomePresentation::Failed => ctrl.translate("import_fail"),
        ImportOutcomePresentation::Empty => ctrl.translate("nothing_to_import"),
        ImportOutcomePresentation::Partial { imported, total } => ctrl.translate_args(
            "import_result_partial",
            &[
                TextArg::new("imported", imported.to_string()),
                TextArg::new("total", total.to_string()),
            ],
        ),
        ImportOutcomePresentation::All { count } => {
            ctrl.translate_arg("import_result_all", "count", &count.to_string())
        }
    };

    let c = ctrl.clone();
    build_inline_alert_card(
        &title,
        Some(&outcome.file_name),
        presentation.message_type(),
        Some(Box::new(move || c.dismiss_import_outcome())),
    )
}

/// Inline alert banner matching Kotlin `AlertCard.kt`, macOS `inlineAlertCard`,
/// and Windows `BuildInlineAlertCard` (`12px` radius, `12px 14px` padding, `18px` filled icon,
/// optional subtitle and `24×24` dismiss icon button).
pub fn build_inline_alert_card(
    title: &str,
    message: Option<&str>,
    message_type: NotificationMessageType,
    on_dismiss: Option<Box<dyn Fn()>>,
) -> gtk4::Widget {
    let (tone_class, icon_kind) = match message_type {
        NotificationMessageType::Info => ("cp-inline-alert-info", CrossPasteIcon::InfoFilled),
        NotificationMessageType::Success => {
            ("cp-inline-alert-success", CrossPasteIcon::CheckCircleFilled)
        }
        NotificationMessageType::Warning => ("cp-inline-alert-warn", CrossPasteIcon::WarningFilled),
        NotificationMessageType::Error => ("cp-inline-alert-error", CrossPasteIcon::ErrorFilled),
    };

    let has_message = message.is_some_and(|m| !m.trim().is_empty());

    let card = gtk4::Box::new(gtk4::Orientation::Horizontal, 16);
    card.add_css_class("cp-inline-alert");
    card.add_css_class(tone_class);
    card.set_hexpand(true);
    card.set_vexpand(false);
    card.set_halign(gtk4::Align::Fill);

    let icon = icon_image(icon_kind, 24);
    icon.add_css_class("cp-inline-alert-icon");
    if has_message {
        icon.set_valign(gtk4::Align::Start);
        icon.set_margin_top(2);
    } else {
        icon.set_valign(gtk4::Align::Center);
    }
    card.append(&icon);

    let text_col = gtk4::Box::new(gtk4::Orientation::Vertical, 3);
    text_col.set_hexpand(true);
    text_col.set_valign(gtk4::Align::Center);

    let title_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(title)));
    title_lbl.add_css_class("cp-inline-alert-title");
    title_lbl.set_xalign(0.0);
    title_lbl.set_wrap(true);
    title_lbl.set_wrap_mode(pango::WrapMode::WordChar);
    text_col.append(&title_lbl);

    if let Some(msg) = message
        && !msg.trim().is_empty()
    {
        let clean = sanitize_for_gtk_label(msg);
        let msg_lbl = gtk4::Label::new(Some(&clean));
        msg_lbl.add_css_class("cp-inline-alert-message");
        msg_lbl.set_xalign(0.0);
        msg_lbl.set_single_line_mode(true);
        msg_lbl.set_ellipsize(pango::EllipsizeMode::Middle);
        msg_lbl.set_tooltip_text(Some(&clean));
        text_col.append(&msg_lbl);
    }

    card.append(&text_col);

    if let Some(dismiss_cb) = on_dismiss {
        let dismiss_btn = gtk4::Button::new();
        dismiss_btn.add_css_class("cp-inline-alert-dismiss");
        dismiss_btn.set_size_request(24, 24);
        dismiss_btn.set_valign(gtk4::Align::Center);
        dismiss_btn.set_child(Some(&icon_image(CrossPasteIcon::Close, 18)));
        dismiss_btn.connect_clicked(move |_| dismiss_cb());
        card.append(&dismiss_btn);
    }

    card.upcast()
}

// ============================================================================
// Shared Fixed Bottom Action Bar (`InnerScaffold.bottomBar`)
// ============================================================================

fn build_transfer_bottom_bar(
    ctrl: &MainWindowController,
    mode: TransferBottomBarMode,
    running: bool,
    progress: f32,
    can_run: bool,
    on_action: Rc<dyn Fn()>,
) -> (gtk4::Widget, TransferBottomBarHandle) {
    let bar_box = gtk4::Box::new(gtk4::Orientation::Vertical, 8);
    bar_box.add_css_class("cp-transfer-bottom-bar");
    bar_box.set_hexpand(true);
    bar_box.set_halign(gtk4::Align::Fill);

    let progress_bar = gtk4::ProgressBar::new();
    progress_bar.add_css_class("cp-transfer-progress");
    progress_bar.set_hexpand(true);
    progress_bar.set_margin_start(4);
    progress_bar.set_margin_end(4);
    progress_bar.set_visible(running);
    progress_bar.set_fraction(f64::from(clamp_transfer_progress(progress)));
    bar_box.append(&progress_bar);

    let action_label = gtk4::Label::new(None);
    action_label.add_css_class("cp-transfer-action-label");
    action_label.set_halign(gtk4::Align::Center);
    action_label.set_valign(gtk4::Align::Center);

    let action_btn = gtk4::Button::new();
    action_btn.add_css_class("cp-transfer-action-btn");
    action_btn.set_hexpand(true);
    action_btn.set_halign(gtk4::Align::Fill);
    action_btn.set_child(Some(&action_label));
    action_btn.connect_clicked(move |_| on_action());
    bar_box.append(&action_btn);

    let handle = TransferBottomBarHandle {
        mode,
        progress_bar: progress_bar.downgrade(),
        action_btn: action_btn.downgrade(),
        action_label: action_label.downgrade(),
    };
    handle.sync(ctrl, running, progress, can_run);

    (bar_box.upcast(), handle)
}
