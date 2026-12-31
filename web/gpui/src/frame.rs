//! Same-origin events between the native HTML editor and the GPUI iframe.
use js_sys::{Array, Object, Reflect};
use std::cell::Cell;
use wasm_bindgen::prelude::*;
use web_sys::{
    CustomEvent, Event, ResizeObserver, ResizeObserverEntry, ResizeObserverSize, Window,
};

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Loading,
    Active,
    Failed,
}

thread_local! {
    static PHASE: Cell<Phase> = const { Cell::new(Phase::Loading) };
    static PENDING: Cell<Option<(String, bool, f32)>> = const { Cell::new(None) };
    static PIXELS: Cell<Option<(Object, Object)>> = const { Cell::new(None) };
}

fn signal(name: &str) {
    if let Some(frame) = web_sys::window().and_then(|w| w.frame_element().ok().flatten())
        && let Ok(event) = Event::new(name)
    {
        let _ = frame.dispatch_event(&event);
    }
}

fn fail() {
    if PHASE.replace(Phase::Failed) != Phase::Failed {
        restore_pixels();
        PENDING.take();
        signal("gpui-error");
    }
}

pub(super) fn ready() {
    restore_pixels();
    if PHASE.get() != Phase::Loading {
        return;
    }
    PHASE.set(Phase::Active);
    if let Some((text, reset, size)) = PENDING.take() {
        super::render(&text, reset, size);
    }
    signal("gpui-ready");
}

fn receive(event: CustomEvent) {
    let detail = event.detail();
    // Arrays created in the parent belong to a different JavaScript realm.
    if !Array::is_array(&detail) {
        return;
    }
    let values: Array = detail.unchecked_into();
    let Some(text) = values.get(0).as_string() else {
        return;
    };
    let reset = values.get(1).as_bool().unwrap_or(false);
    let size = values
        .get(2)
        .as_f64()
        .filter(|x| x.is_finite())
        .unwrap_or(13.)
        .clamp(8., 24.) as f32;
    match PHASE.get() {
        Phase::Loading => {
            let reset = PENDING.take().is_none_or(|(_, jump, _)| jump || reset);
            PENDING.set(Some((text, reset, size)));
        }
        Phase::Active => super::render(&text, reset, size),
        Phase::Failed => {}
    }
}

#[wasm_bindgen(start)]
pub fn boot() -> Result<(), JsValue> {
    let window = web_sys::window().ok_or("Missing browser window")?;
    if let Some(frame) = window.frame_element()? {
        let render = Closure::<dyn Fn(CustomEvent)>::new(receive).into_js_value();
        frame.add_event_listener_with_callback("gpui-render", render.unchecked_ref())?;
    }
    let error = Closure::<dyn Fn()>::new(fail).into_js_value();
    for kind in ["error", "unhandledrejection"] {
        window.add_event_listener_with_callback(kind, error.unchecked_ref())?;
    }
    let timeout = Closure::once_into_js(|| {
        if PHASE.get() == Phase::Loading {
            fail();
        }
    });
    window
        .set_timeout_with_callback_and_timeout_and_arguments_0(timeout.unchecked_ref(), 20_000)?;
    if !observe_pixels(&window).unwrap_or(false) {
        super::start();
    }
    Ok(())
}

const PIXEL_KEY: &str = "devicePixelContentBoxSize";

// GPUI 0.3.0 checks the property once during window creation. Some Chromium
// viewports expose the host pixel grid in the iframe. If it disagrees with
// CSS pixels × DPR, select GPUI's Safari calculation just for initialization.
fn observe_pixels(window: &Window) -> Result<bool, JsValue> {
    let constructor = Reflect::get(window, &"ResizeObserverEntry".into())?;
    let proto: Object = Reflect::get(&constructor, &"prototype".into())?.unchecked_into();
    let key = JsValue::from_str(PIXEL_KEY);
    let descriptor = Object::get_own_property_descriptor(&proto, &key);
    if descriptor.is_undefined() || !Reflect::get(&descriptor, &"configurable".into())?.is_truthy()
    {
        return Ok(false);
    }
    let root = window
        .document()
        .and_then(|d| d.document_element())
        .ok_or("Missing root")?;
    let dpr = window.device_pixel_ratio();
    let callback = Closure::once_into_js(move |entries: Array, observer: ResizeObserver| {
        observer.disconnect();
        if PHASE.get() != Phase::Loading {
            return;
        }
        let entry: ResizeObserverEntry = entries.get(0).unchecked_into();
        let pixel_sizes = entry.device_pixel_content_box_size();
        let mismatch = pixel_sizes.is_undefined() || pixel_sizes.length() == 0 || {
            let size: ResizeObserverSize = pixel_sizes.get(0).unchecked_into();
            // A hidden frame can initially report zero for both measurements.
            size.inline_size() == 0.
                || (size.inline_size() - entry.content_rect().width() * dpr).abs() > 1.
        };
        if mismatch && Reflect::delete_property(&proto, &key).unwrap_or(false) {
            PIXELS.set(Some((proto, descriptor.unchecked_into())));
        }
        super::start();
    });
    ResizeObserver::new(callback.unchecked_ref())?.observe(&root);
    Ok(true)
}

fn restore_pixels() {
    if let Some((proto, descriptor)) = PIXELS.take() {
        let _ = Reflect::define_property(&proto, &PIXEL_KEY.into(), &descriptor);
    }
}
