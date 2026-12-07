//! A small scroll-wheel number picker for the menu bar panel (SPEC §11).
//!
//! Shows five values with the selected one in a highlighted band. Trackpad or mouse
//! scrolling turns it; clicking the value above or below the band steps by one. Values
//! wrap around. Drawing uses semantic colours, so it follows light and dark mode.

use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBezierPath, NSColor, NSEvent, NSFont, NSFontAttributeName, NSFontWeightRegular,
    NSFontWeightSemibold, NSForegroundColorAttributeName, NSResponder, NSStringDrawing, NSView,
};
use objc2_foundation::{NSDictionary, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString};
use std::cell::Cell;

/// Trackpad scroll distance (points) per step.
const PRECISE_STEP: f64 = 14.0;

pub struct WheelState {
    /// Index of the selected position, `0..count`.
    index: Cell<i32>,
    count: i32,
    /// Displayed value = index * step.
    step: i32,
    /// Zero-pad to two digits.
    pad2: Cell<bool>,
    accum: Cell<f64>,
    /// Drawn faded (the panel's `∞` preset is selected).
    dimmed: Cell<bool>,
    on_change: fn(),
}

define_class!(
    // SAFETY: NSView subclass with no extra requirements; all state is in Rust ivars and
    // the overridden methods match AppKit's signatures.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "AwakeWheelView"]
    #[ivars = WheelState]
    pub struct WheelView;

    unsafe impl NSObjectProtocol for WheelView {}

    impl WheelView {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            self.draw();
        }

        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, event: &NSEvent) {
            let dy = event.scrollingDeltaY();
            if event.hasPreciseScrollingDeltas() {
                let st = self.ivars();
                let mut acc = st.accum.get() + dy;
                while acc >= PRECISE_STEP {
                    self.step_by(-1);
                    acc -= PRECISE_STEP;
                }
                while acc <= -PRECISE_STEP {
                    self.step_by(1);
                    acc += PRECISE_STEP;
                }
                st.accum.set(acc);
            } else if dy > 0.0 {
                self.step_by(-1);
            } else if dy < 0.0 {
                self.step_by(1);
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let p = self.convertPoint_fromView(event.locationInWindow(), None);
            let h = self.bounds().size.height;
            let row = h / 5.0;
            if p.y < h / 2.0 - row / 2.0 {
                self.step_by(-1);
            } else if p.y > h / 2.0 + row / 2.0 {
                self.step_by(1);
            }
        }
    }
);

impl WheelView {
    /// `count` positions showing `0, step, 2*step, …`; `on_change` runs after each step.
    pub fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        count: i32,
        step: i32,
        pad2: bool,
        on_change: fn(),
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(WheelState {
            index: Cell::new(0),
            count,
            step,
            pad2: Cell::new(pad2),
            accum: Cell::new(0.0),
            dimmed: Cell::new(false),
            on_change,
        });
        // SAFETY: NSView's designated initializer on a freshly allocated instance.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    pub fn value(&self) -> i32 {
        self.ivars().index.get() * self.ivars().step
    }

    pub fn set_value(&self, v: i32) {
        let st = self.ivars();
        st.index.set((v / st.step).rem_euclid(st.count));
        self.setNeedsDisplay(true);
    }

    pub fn set_pad2(&self, on: bool) {
        self.ivars().pad2.set(on);
        self.setNeedsDisplay(true);
    }

    pub fn set_dimmed(&self, on: bool) {
        if self.ivars().dimmed.replace(on) != on {
            self.setNeedsDisplay(true);
        }
    }

    fn step_by(&self, d: i32) {
        let st = self.ivars();
        st.index.set((st.index.get() + d).rem_euclid(st.count));
        self.setNeedsDisplay(true);
        (st.on_change)();
    }

    fn text(&self, index: i32) -> String {
        let st = self.ivars();
        let v = index.rem_euclid(st.count) * st.step;
        if st.pad2.get() {
            format!("{v:02}")
        } else {
            v.to_string()
        }
    }

    fn draw(&self) {
        let b = self.bounds();
        let (w, h) = (b.size.width, b.size.height);
        let row = h / 5.0;
        NSColor::quaternarySystemFillColor().setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(b, 8.0, 8.0).fill();
        let band = NSRect::new(
            NSPoint::new(3.0, h / 2.0 - row / 2.0 - 1.0),
            NSSize::new(w - 6.0, row + 2.0),
        );
        NSColor::tertiarySystemFillColor().setFill();
        NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(band, 6.0, 6.0).fill();

        let idx = self.ivars().index.get();
        for off in -2..=2 {
            // SAFETY: reading AppKit's constant font weights.
            let (size, weight) = if off == 0 {
                (17.0, unsafe { NSFontWeightSemibold })
            } else {
                (13.0, unsafe { NSFontWeightRegular })
            };
            let font = NSFont::monospacedDigitSystemFontOfSize_weight(size, weight);
            let color = match off {
                0 => NSColor::labelColor(),
                -1 | 1 => NSColor::secondaryLabelColor(),
                _ => NSColor::tertiaryLabelColor(),
            };
            let color = if self.ivars().dimmed.get() {
                color.colorWithAlphaComponent(0.25)
            } else {
                color
            };
            let font_obj: &AnyObject = &font;
            let color_obj: &AnyObject = &color;
            // SAFETY: reading AppKit's constant attribute keys.
            let keys = unsafe { [NSFontAttributeName, NSForegroundColorAttributeName] };
            let attrs = NSDictionary::from_slices(&keys, &[font_obj, color_obj]);
            let s = NSString::from_str(&self.text(idx + off));
            // SAFETY: the attributes dictionary has the documented key and value types.
            let sz = unsafe { s.sizeWithAttributes(Some(&attrs)) };
            let yc = h / 2.0 + f64::from(off) * row;
            let pt = NSPoint::new((w - sz.width) / 2.0, yc - sz.height / 2.0);
            // SAFETY: as above; called from drawRect: with a focused graphics context.
            unsafe { s.drawAtPoint_withAttributes(pt, Some(&attrs)) };
        }
    }
}
