//! Pull left for timestamps. Keep scrolling, zooming and selection in WebKit.
use super::*;
use std::{cell::Cell, rc::Rc};
use web_sys::PointerEvent;

#[derive(Clone, Copy)]
struct Pull {
    pointer: i32,
    x: i32,
    y: i32,
    moving: bool,
}

fn release() {
    let list = el("messages");
    let _ = list.class_list().remove_1("revealing");
    let _ = list.style().remove_property("--pull");
}

pub(super) fn start() {
    let drag = Rc::new(Cell::new(None));
    let init = drag.clone();
    let area = el("thread");
    on(&area, "pointerdown", move |e| {
        let p: PointerEvent = e.unchecked_into();
        if !p.is_primary() || p.button() != 0 || is_shell() {
            init.set(None);
            release();
            return;
        }
        init.set(Some(Pull {
            pointer: p.pointer_id(),
            x: p.client_x(),
            y: p.client_y(),
            moving: false,
        }));
    });
    let track = drag.clone();
    on(&area, "pointermove", move |e| {
        let Some(mut d) = track.get() else { return };
        let p: PointerEvent = e.unchecked_into();
        if p.pointer_id() != d.pointer {
            return;
        }
        let dx = d.x - p.client_x();
        let dy = (p.client_y() - d.y).abs();
        if !d.moving {
            if dy > 7 && dy >= dx || dx < -7 {
                track.set(None);
                return;
            }
            if dx < 7 || dx < dy {
                return;
            }
            d.moving = true;
            track.set(Some(d));
            // Touch pointers already belong to the element under the finger.
            // Moving capture to its ancestor fires lostpointercapture on the
            // bubble and ends a swipe prematurely in Safari.
            if p.pointer_type() == "mouse" {
                let _ = el("thread").set_pointer_capture(d.pointer);
            }
            let _ = el("messages").class_list().add_1("revealing");
        }
        let _ = el("messages")
            .style()
            .set_property("--pull", &format!("-{}px", dx.clamp(0, 88)));
    });
    for event in [
        "pointerup",
        "pointercancel",
        "lostpointercapture",
        "pagehide",
        "blur",
    ] {
        let end = drag.clone();
        on(&window(), event, move |_| {
            if end.take().is_some() {
                release()
            }
        });
    }
    on(&area, "click", |_| {
        if is_shell()
            && window()
                .get_selection()
                .ok()
                .flatten()
                .is_none_or(|s| s.is_collapsed())
        {
            let _ = editor().focus();
        }
    });
}
