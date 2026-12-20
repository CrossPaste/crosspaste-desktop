//! In-window modal cards, confirm dialogs, and native GTK4 file/folder choosers.

use super::*;

mod fixed_width_imp {
    use std::cell::Cell;

    use gtk4::glib;
    use gtk4::prelude::*;
    use gtk4::subclass::prelude::*;

    #[derive(Default)]
    pub struct FixedWidthLayout {
        pub(super) width: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for FixedWidthLayout {
        const NAME: &'static str = "CrossPasteFixedWidthLayout";
        type Type = super::FixedWidthLayout;
        type ParentType = gtk4::LayoutManager;
    }

    impl ObjectImpl for FixedWidthLayout {}

    impl LayoutManagerImpl for FixedWidthLayout {
        fn request_mode(&self, _widget: &gtk4::Widget) -> gtk4::SizeRequestMode {
            gtk4::SizeRequestMode::HeightForWidth
        }

        fn measure(
            &self,
            widget: &gtk4::Widget,
            orientation: gtk4::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let target_w = self.width.get().max(1);
            let Some(child) = widget.first_child().filter(|c| c.should_layout()) else {
                return match orientation {
                    gtk4::Orientation::Horizontal => (target_w, target_w, -1, -1),
                    _ => (0, 0, -1, -1),
                };
            };

            let (child_min_w, _, _, _) = child.measure(gtk4::Orientation::Horizontal, -1);
            let clamped_w = target_w.max(child_min_w);

            match orientation {
                gtk4::Orientation::Horizontal => (clamped_w, clamped_w, -1, -1),
                gtk4::Orientation::Vertical => {
                    let measure_w = if for_size > 0 {
                        for_size.min(clamped_w).max(child_min_w)
                    } else {
                        clamped_w
                    };
                    child.measure(gtk4::Orientation::Vertical, measure_w)
                }
                _ => (0, 0, -1, -1),
            }
        }

        fn allocate(&self, widget: &gtk4::Widget, width: i32, height: i32, baseline: i32) {
            if let Some(child) = widget.first_child().filter(|c| c.should_layout()) {
                child.size_allocate(&gtk4::Allocation::new(0, 0, width, height), baseline);
            }
        }
    }
}

glib::wrapper! {
    /// Single-child `GtkLayoutManager` that clamps outer width to an exact logical width
    /// (matching Compose `Modifier.width(dp)`, SwiftUI `.frame(width:)`, and WinUI `Width`) so
    /// wrapping `GtkLabel` children never stretch centered modal cards to their unwrapped width.
    pub struct FixedWidthLayout(ObjectSubclass<fixed_width_imp::FixedWidthLayout>)
        @extends gtk4::LayoutManager;
}

impl FixedWidthLayout {
    fn new(width: i32) -> Self {
        let obj: Self = glib::Object::new();
        let imp = gtk4::subclass::prelude::ObjectSubclassIsExt::imp(&obj);
        imp.width.set(width.max(1));
        obj
    }
}

/// Wraps modal card content inside a centered `cp-devices-modal-card` container of exact `width` px
/// so backdrop scrim hit-testing (`is_inside_devices_modal_card`) works consistently across all
/// Main Window modals.
pub fn wrap_centered_modal_card(content: &gtk4::Widget, width: i32) -> gtk4::Box {
    wrap_centered_modal_card_with_classes(content, width, &[])
}

/// Same as [`wrap_centered_modal_card`] with optional extra CSS modifier classes on the card box.
pub fn wrap_centered_modal_card_with_classes(
    content: &gtk4::Widget,
    width: i32,
    extra_classes: &[&str],
) -> gtk4::Box {
    let center = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    center.set_halign(gtk4::Align::Center);
    center.set_valign(gtk4::Align::Center);
    center.set_hexpand(true);
    center.set_vexpand(true);

    let frame = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    frame.set_halign(gtk4::Align::Center);
    frame.set_valign(gtk4::Align::Center);

    let card = gtk4::Box::new(gtk4::Orientation::Vertical, 0);
    card.add_css_class("cp-devices-modal-card");
    for cls in extra_classes {
        card.add_css_class(cls);
    }
    card.append(content);

    frame.append(&card);
    frame.set_layout_manager(Some(FixedWidthLayout::new(width)));

    center.append(&frame);
    center
}

/// Builds a centered in-window confirmation modal matching macOS/Windows `CrossPasteDialogButton`
/// layout (340 px width, title + body + right-aligned Cancel / Confirm actions).
pub fn build_in_window_confirm_modal(
    ctrl: &Rc<crate::ui::main_window::MainWindowController>,
    pending: crate::ui::main_window::PendingConfirmModal,
) -> gtk4::Widget {
    let stack = gtk4::Box::new(gtk4::Orientation::Vertical, 16);

    let title_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&pending.title)));
    title_lbl.add_css_class("cp-dialog-title-sm");
    title_lbl.set_xalign(0.0);
    title_lbl.set_wrap(true);
    stack.append(&title_lbl);

    let body_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(&pending.body)));
    body_lbl.add_css_class("cp-dialog-desc");
    body_lbl.set_xalign(0.0);
    body_lbl.set_wrap(true);
    stack.append(&body_lbl);

    let actions = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    actions.set_halign(gtk4::Align::End);

    let cancel_btn = gtk4::Button::with_label(&pending.cancel_label);
    cancel_btn.add_css_class("cp-dialog-text-btn");
    {
        let c = ctrl.clone();
        cancel_btn.connect_clicked(move |_| c.close_app_modal());
    }

    let confirm_btn = gtk4::Button::with_label(&pending.confirm_label);
    confirm_btn.add_css_class(if pending.destructive {
        "cp-dialog-error-btn"
    } else {
        "cp-dialog-filled-btn"
    });
    {
        let c = ctrl.clone();
        let on_confirm = pending.on_confirm;
        confirm_btn.connect_clicked(move |_| {
            c.close_app_modal();
            on_confirm();
        });
    }

    actions.append(&cancel_btn);
    actions.append(&confirm_btn);
    stack.append(&actions);

    let cancel_weak = cancel_btn.downgrade();
    glib::idle_add_local_once(move || {
        if let Some(b) = cancel_weak.upgrade() {
            b.grab_focus();
        }
    });

    wrap_centered_modal_card(stack.upcast_ref(), 340).upcast()
}

/// Builds a clean modal confirmation dialog parented to `transient_for`.
#[allow(dead_code)]
pub fn show_confirm_dialog(
    parent: &gtk4::Window,
    title: &str,
    body: &str,
    cancel_label: &str,
    confirm_label: &str,
    destructive: bool,
    on_confirm: Box<dyn FnOnce()>,
) {
    let dialog = gtk4::Window::builder()
        .transient_for(parent)
        .modal(true)
        .title(title)
        .default_width(360)
        .resizable(false)
        .build();
    dialog.add_css_class("cp-main-window");

    let root = gtk4::Box::new(gtk4::Orientation::Vertical, 12);
    root.set_margin_top(18);
    root.set_margin_bottom(18);
    root.set_margin_start(18);
    root.set_margin_end(18);

    let title_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(title)));
    title_lbl.add_css_class("cp-row-title");
    title_lbl.set_xalign(0.0);
    root.append(&title_lbl);

    let body_lbl = gtk4::Label::new(Some(&sanitize_for_gtk_label(body)));
    body_lbl.add_css_class("cp-row-subtitle");
    body_lbl.set_xalign(0.0);
    body_lbl.set_wrap(true);
    body_lbl.set_max_width_chars(46);
    root.append(&body_lbl);

    let btn_row = gtk4::Box::new(gtk4::Orientation::Horizontal, 8);
    btn_row.set_halign(gtk4::Align::End);
    btn_row.set_margin_top(6);

    let cancel_btn = gtk4::Button::with_label(cancel_label);
    cancel_btn.add_css_class("cp-tonal-btn");
    let dlg_cancel = dialog.clone();
    cancel_btn.connect_clicked(move |_| dlg_cancel.close());

    let confirm_btn = gtk4::Button::with_label(confirm_label);
    confirm_btn.add_css_class(if destructive {
        "cp-destructive-btn"
    } else {
        "cp-primary-btn"
    });
    let cb_cell = std::cell::RefCell::new(Some(on_confirm));
    let dlg_ok = dialog.clone();
    confirm_btn.connect_clicked(move |_| {
        dlg_ok.close();
        if let Some(cb) = cb_cell.borrow_mut().take() {
            cb();
        }
    });

    btn_row.append(&cancel_btn);
    btn_row.append(&confirm_btn);
    root.append(&btn_row);

    dialog.set_child(Some(&root));
    dialog.present();
}

thread_local! {
    static ACTIVE_NATIVE_FILE_CHOOSERS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Returns `true` while any native folder/file chooser opened from the Main Window is active.
pub fn has_active_native_file_chooser() -> bool {
    ACTIVE_NATIVE_FILE_CHOOSERS.with(|c| c.get() > 0)
}

/// Opens a GTK 4.8-compatible native folder chooser dialog.
#[allow(deprecated)]
pub fn open_folder_chooser(
    parent: &gtk4::Window,
    title: &str,
    confirm_label: &str,
    cancel_label: &str,
    on_selected: Box<dyn FnOnce(String)>,
) {
    let chooser = gtk4::FileChooserNative::new(
        Some(title),
        Some(parent),
        gtk4::FileChooserAction::SelectFolder,
        Some(confirm_label),
        Some(cancel_label),
    );
    ACTIVE_NATIVE_FILE_CHOOSERS.with(|c| c.set(c.get().saturating_add(1)));
    let released = std::cell::Cell::new(false);
    let cb_cell = std::cell::RefCell::new(Some(on_selected));
    let keep_alive = std::cell::RefCell::new(Some(chooser.clone()));
    chooser.connect_response(move |dlg, resp| {
        if !released.replace(true) {
            ACTIVE_NATIVE_FILE_CHOOSERS.with(|c| c.set(c.get().saturating_sub(1)));
        }
        if resp == gtk4::ResponseType::Accept
            && let Some(file) = dlg.file()
            && let Some(path) = file.path()
            && let Some(cb) = cb_cell.borrow_mut().take()
        {
            cb(path.to_string_lossy().into_owned());
        }
        dlg.destroy();
        keep_alive.borrow_mut().take();
    });
    chooser.show();
}

/// Opens a GTK 4.8-compatible native file chooser dialog with optional extension filter.
#[allow(deprecated)]
pub fn open_file_chooser(
    parent: &gtk4::Window,
    title: &str,
    confirm_label: &str,
    cancel_label: &str,
    pattern: Option<(&str, &str)>,
    on_selected: Box<dyn FnOnce(String)>,
) {
    open_file_chooser_in_dir(
        parent,
        title,
        confirm_label,
        cancel_label,
        pattern,
        None,
        on_selected,
    );
}

/// Opens a GTK 4.8-compatible native file chooser dialog with optional extension filter and
/// initial directory (e.g. `/usr/share/applications` for `.desktop` app pickers).
#[allow(deprecated)]
pub fn open_file_chooser_in_dir(
    parent: &gtk4::Window,
    title: &str,
    confirm_label: &str,
    cancel_label: &str,
    pattern: Option<(&str, &str)>,
    initial_dir: Option<&std::path::Path>,
    on_selected: Box<dyn FnOnce(String)>,
) {
    let chooser = gtk4::FileChooserNative::new(
        Some(title),
        Some(parent),
        gtk4::FileChooserAction::Open,
        Some(confirm_label),
        Some(cancel_label),
    );
    if let Some(dir) = initial_dir
        && dir.is_dir()
    {
        let _ = chooser.set_current_folder(Some(&gtk4::gio::File::for_path(dir)));
    }
    if let Some((filter_name, glob)) = pattern {
        let filter = gtk4::FileFilter::new();
        filter.set_name(Some(filter_name));
        filter.add_pattern(glob);
        chooser.add_filter(&filter);
    }
    ACTIVE_NATIVE_FILE_CHOOSERS.with(|c| c.set(c.get().saturating_add(1)));
    let released = std::cell::Cell::new(false);
    let cb_cell = std::cell::RefCell::new(Some(on_selected));
    let keep_alive = std::cell::RefCell::new(Some(chooser.clone()));
    chooser.connect_response(move |dlg, resp| {
        if !released.replace(true) {
            ACTIVE_NATIVE_FILE_CHOOSERS.with(|c| c.set(c.get().saturating_sub(1)));
        }
        if resp == gtk4::ResponseType::Accept
            && let Some(file) = dlg.file()
            && let Some(path) = file.path()
            && let Some(cb) = cb_cell.borrow_mut().take()
        {
            cb(path.to_string_lossy().into_owned());
        }
        dlg.destroy();
        keep_alive.borrow_mut().take();
    });
    chooser.show();
}
