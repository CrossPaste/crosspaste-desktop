//! Wrapping horizontal FlowRow container (`WrapFlowLayout` / `WrapFlowBox`) and layout math.

use super::*;

// ============================================================================
// Variable-width Wrapping Flow Container (`FlowRow` / `WrappingFlowLayout` / `FlowWrapPanel`)
// ============================================================================

mod wrap_flow_imp {
    use std::cell::Cell;

    use gtk4::glib;
    use gtk4::prelude::*;
    use gtk4::subclass::prelude::*;

    use super::compute_wrap_flow_layout;

    #[derive(Default)]
    pub struct WrapFlowLayout {
        pub(super) h_spacing: Cell<i32>,
        pub(super) v_spacing: Cell<i32>,
    }

    #[glib::object_subclass]
    impl ObjectSubclass for WrapFlowLayout {
        const NAME: &'static str = "CrossPasteWrapFlowLayout";
        type Type = super::WrapFlowLayout;
        type ParentType = gtk4::LayoutManager;
    }

    impl ObjectImpl for WrapFlowLayout {}

    impl LayoutManagerImpl for WrapFlowLayout {
        fn request_mode(&self, _widget: &gtk4::Widget) -> gtk4::SizeRequestMode {
            gtk4::SizeRequestMode::HeightForWidth
        }

        fn measure(
            &self,
            widget: &gtk4::Widget,
            orientation: gtk4::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let h_gap = self.h_spacing.get().max(0);
            let v_gap = self.v_spacing.get().max(0);

            let mut sizes: Vec<(i32, i32)> = Vec::new();
            let mut max_child_min_w = 0i32;
            let mut total_nat_w = 0i32;
            let mut child_opt = widget.first_child();
            while let Some(child) = child_opt {
                if child.should_layout() {
                    let (min_w, nat_w, _, _) = child.measure(gtk4::Orientation::Horizontal, -1);
                    let (_min_h, nat_h, _, _) = child.measure(gtk4::Orientation::Vertical, -1);
                    max_child_min_w = max_child_min_w.max(min_w);
                    if !sizes.is_empty() {
                        total_nat_w = total_nat_w.saturating_add(h_gap);
                    }
                    total_nat_w = total_nat_w.saturating_add(nat_w);
                    sizes.push((nat_w, nat_h));
                }
                child_opt = child.next_sibling();
            }

            if sizes.is_empty() {
                return (0, 0, -1, -1);
            }

            match orientation {
                gtk4::Orientation::Horizontal => {
                    let nat = total_nat_w.max(max_child_min_w);
                    (max_child_min_w, nat, -1, -1)
                }
                gtk4::Orientation::Vertical => {
                    let avail_w = if for_size > 0 {
                        for_size
                    } else {
                        total_nat_w.max(1)
                    };
                    let (_, total_h) = compute_wrap_flow_layout(&sizes, avail_w, h_gap, v_gap);
                    (total_h, total_h, -1, -1)
                }
                _ => (0, 0, -1, -1),
            }
        }

        fn allocate(&self, widget: &gtk4::Widget, width: i32, _height: i32, _baseline: i32) {
            let h_gap = self.h_spacing.get().max(0);
            let v_gap = self.v_spacing.get().max(0);

            let mut children: Vec<gtk4::Widget> = Vec::new();
            let mut sizes: Vec<(i32, i32)> = Vec::new();
            let mut child_opt = widget.first_child();
            while let Some(child) = child_opt {
                if child.should_layout() {
                    let (_min_w, nat_w, _, _) = child.measure(gtk4::Orientation::Horizontal, -1);
                    let (_min_h, nat_h, _, _) = child.measure(gtk4::Orientation::Vertical, -1);
                    children.push(child.clone());
                    sizes.push((nat_w, nat_h));
                }
                child_opt = child.next_sibling();
            }

            let (placements, _) = compute_wrap_flow_layout(&sizes, width.max(1), h_gap, v_gap);
            for (child, rect) in children.into_iter().zip(placements) {
                child.size_allocate(
                    &gtk4::Allocation::new(rect.x, rect.y, rect.width, rect.height),
                    -1,
                );
            }
        }
    }

    #[derive(Default)]
    pub struct WrapFlowBox;

    #[glib::object_subclass]
    impl ObjectSubclass for WrapFlowBox {
        const NAME: &'static str = "CrossPasteWrapFlowBox";
        type Type = super::WrapFlowBox;
        type ParentType = gtk4::Widget;

        fn class_init(klass: &mut Self::Class) {
            klass.set_css_name("box");
        }
    }

    impl ObjectImpl for WrapFlowBox {
        fn dispose(&self) {
            while let Some(child) = self.obj().first_child() {
                child.unparent();
            }
        }
    }

    impl WidgetImpl for WrapFlowBox {}
}

glib::wrapper! {
    pub struct WrapFlowLayout(ObjectSubclass<wrap_flow_imp::WrapFlowLayout>)
        @extends gtk4::LayoutManager;
}

impl WrapFlowLayout {
    pub fn new(h_spacing: i32, v_spacing: i32) -> Self {
        let obj: Self = glib::Object::new();
        let imp = gtk4::subclass::prelude::ObjectSubclassIsExt::imp(&obj);
        imp.h_spacing.set(h_spacing);
        imp.v_spacing.set(v_spacing);
        obj
    }
}

glib::wrapper! {
    /// Horizontal wrapping container matching Compose `FlowRow`, macOS `WrappingFlowLayout`,
    /// and Windows `FlowWrapPanel`.
    pub struct WrapFlowBox(ObjectSubclass<wrap_flow_imp::WrapFlowBox>)
        @extends gtk4::Widget,
        @implements gtk4::Accessible, gtk4::Buildable, gtk4::ConstraintTarget;
}

impl WrapFlowBox {
    pub fn new(h_spacing: i32, v_spacing: i32) -> Self {
        let obj: Self = glib::Object::new();
        obj.set_layout_manager(Some(WrapFlowLayout::new(h_spacing, v_spacing)));
        obj.set_hexpand(true);
        obj.set_halign(gtk4::Align::Fill);
        obj
    }

    pub fn append(&self, child: &impl IsA<gtk4::Widget>) {
        child.set_parent(self);
    }
}

/// Placement rectangle produced by [`compute_wrap_flow_layout`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WrapFlowPlacement {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// Pure horizontal wrapping flow layout algorithm matching Compose `FlowRow`, macOS
/// `WrappingFlowLayout`, and Windows `FlowWrapPanel`.
///
/// Returns `(placements, total_height)` for children with natural `(width, height)` sizes
/// inside `max_width` with `h_spacing` / `v_spacing` gaps.
pub fn compute_wrap_flow_layout(
    sizes: &[(i32, i32)],
    max_width: i32,
    h_spacing: i32,
    v_spacing: i32,
) -> (Vec<WrapFlowPlacement>, i32) {
    if sizes.is_empty() {
        return (Vec::new(), 0);
    }

    let limit = max_width.max(1);
    let h_gap = h_spacing.max(0);
    let v_gap = v_spacing.max(0);

    let mut placements: Vec<WrapFlowPlacement> = Vec::with_capacity(sizes.len());
    let mut x = 0i32;
    let mut y = 0i32;
    let mut line_height = 0i32;
    let mut line_start_idx = 0usize;

    for &(raw_w, raw_h) in sizes {
        let w = raw_w.max(0).min(limit);
        let h = raw_h.max(0);
        if x > 0 && x.saturating_add(w) > limit {
            // Vertically center items on the finished line when heights differ.
            for item in &mut placements[line_start_idx..] {
                item.y += (line_height - item.height) / 2;
            }
            x = 0;
            y = y.saturating_add(line_height).saturating_add(v_gap);
            line_height = 0;
            line_start_idx = placements.len();
        }
        placements.push(WrapFlowPlacement {
            x,
            y,
            width: w,
            height: h,
        });
        line_height = line_height.max(h);
        x = x.saturating_add(w).saturating_add(h_gap);
    }

    for item in &mut placements[line_start_idx..] {
        item.y += (line_height - item.height) / 2;
    }

    (placements, y.saturating_add(line_height))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    fn find_counter_parts(container: &gtk4::Box) -> (gtk4::Button, gtk4::Entry, gtk4::Button) {
        let dec = container
            .first_child()
            .and_then(|w| w.downcast::<gtk4::Button>().ok())
            .expect("first child should be decrement button");
        let inc = container
            .last_child()
            .and_then(|w| w.downcast::<gtk4::Button>().ok())
            .expect("last child should be increment button");
        let value_box = dec
            .next_sibling()
            .and_then(|w| w.next_sibling())
            .and_then(|w| w.downcast::<gtk4::Box>().ok())
            .expect("middle child should be value_box");
        let entry = value_box
            .first_child()
            .and_then(|w| w.downcast::<gtk4::Entry>().ok())
            .expect("value_box first child should be Entry");
        (dec, entry, inc)
    }

    /// Invoked from the single GTK4 Xvfb test thread in `ui::tests::xvfb_gtk4_menus_css_and_submenus`.
    pub(crate) fn assert_xvfb_setting_counter_control_behavior() {
        // 1. Multi-digit typing does not trigger intermediate writes until activate/step.
        let committed = Rc::new(std::cell::RefCell::new(Vec::<i64>::new()));
        let committed_cb = committed.clone();
        let (counter, handle) = setting_counter_control(
            10,
            10,
            Some(50),
            1,
            "%",
            true,
            Rc::new(move |v| committed_cb.borrow_mut().push(v)),
        );
        let (dec, entry, inc) = find_counter_parts(&counter);

        assert!(
            !dec.is_sensitive(),
            "decrement should be disabled at min=10"
        );
        assert!(inc.is_sensitive(), "increment should be enabled at 10<50");

        // Typing a valid prefix/draft ("3" -> "30") must NOT invoke on_change mid-keystroke.
        entry.set_text("3");
        assert!(committed.borrow().is_empty());
        assert!(!dec.is_sensitive(), "invalid draft < min keeps min state");

        entry.set_text("30");
        assert!(
            committed.borrow().is_empty(),
            "typing 30 must not write before submit"
        );
        assert!(
            dec.is_sensitive(),
            "typing valid draft 30 must immediately enable decrement button"
        );

        // Unchanged persisted snapshot sync must preserve uncommitted draft text.
        assert!(handle.sync_value(10));
        assert_eq!(entry.text().as_str(), "30");

        // Clicking `-` steps from the valid draft (30 -> 29) and commits once.
        dec.emit_clicked();
        assert_eq!(entry.text().as_str(), "29");
        assert_eq!(*committed.borrow(), vec![29]);

        // Submitting a new multi-digit value via activate commits once.
        entry.set_text("42");
        assert_eq!(*committed.borrow(), vec![29]);
        entry.emit_activate();
        assert_eq!(entry.text().as_str(), "42");
        assert_eq!(*committed.borrow(), vec![29, 42]);

        // External persisted value change syncs entry and stepper buttons in place.
        assert!(handle.sync_value(50));
        assert_eq!(entry.text().as_str(), "50");
        assert!(!inc.is_sensitive());

        // Invalid draft reverts on activate without calling on_change.
        entry.set_text("999");
        entry.emit_activate();
        assert_eq!(entry.text().as_str(), "50");
        assert_eq!(*committed.borrow(), vec![29, 42]);

        // 2. WeakRef cycle check: dropping all strong handles frees child widgets even while handle lives.
        let dec_weak = dec.downgrade();
        let entry_weak = entry.downgrade();
        let inc_weak = inc.downgrade();
        let container_weak = counter.downgrade();
        drop((dec, entry, inc, counter));
        assert!(container_weak.upgrade().is_none(), "counter box leaked");
        assert!(dec_weak.upgrade().is_none(), "decrement button leaked");
        assert!(entry_weak.upgrade().is_none(), "counter entry leaked");
        assert!(inc_weak.upgrade().is_none(), "increment button leaked");
        assert!(!handle.sync_value(20));
    }

    #[test]
    fn counter_bounds_match_kotlin() {
        assert_eq!(counter_stepped_value(1, -1, 1, Some(64)), None);
        assert_eq!(counter_stepped_value(1, 1, 1, Some(64)), Some(2));
        assert_eq!(counter_stepped_value(64, 1, 1, Some(64)), None);
        assert_eq!(counter_stepped_value(0, -1, 0, None), None);
        assert_eq!(counter_stepped_value(0, 1, 0, None), Some(1));

        assert_eq!(counter_parse_value("", 1, Some(64)), None);
        assert_eq!(counter_parse_value("-5", 0, None), None);
        assert_eq!(counter_parse_value("0", 1, Some(64)), None);
        assert_eq!(counter_parse_value("65", 1, Some(64)), None);
        assert_eq!(counter_parse_value("32", 1, Some(64)), Some(32));
        assert_eq!(counter_parse_value("256", 256, None), Some(256));
    }

    #[test]
    fn wrap_flow_layout_wraps_variable_width_chips_cleanly() {
        // Row 1: 70 + 8 + 80 + 8 + 90 = 256 <= 280
        // Row 2: 110 + 8 + 95 = 213 <= 280
        let sizes = [(70, 32), (80, 32), (90, 32), (110, 32), (95, 32)];
        let (placements, total_h) = compute_wrap_flow_layout(&sizes, 280, 8, 8);
        assert_eq!(total_h, 72); // 32 + 8 + 32
        assert_eq!(
            placements,
            vec![
                WrapFlowPlacement {
                    x: 0,
                    y: 0,
                    width: 70,
                    height: 32
                },
                WrapFlowPlacement {
                    x: 78,
                    y: 0,
                    width: 80,
                    height: 32
                },
                WrapFlowPlacement {
                    x: 166,
                    y: 0,
                    width: 90,
                    height: 32
                },
                WrapFlowPlacement {
                    x: 0,
                    y: 40,
                    width: 110,
                    height: 32
                },
                WrapFlowPlacement {
                    x: 118,
                    y: 40,
                    width: 95,
                    height: 32
                },
            ]
        );
    }
}
