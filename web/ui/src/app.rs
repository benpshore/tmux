//! Single shared selection, local drafts. A late acknowledgement never consumes
//! a newer draft, and switching tmux windows never retargets an in-flight write.
mod ssh;
mod timing;
mod touch;

use crate::{
    format,
    messages::{self, Message},
};
use js_sys::Array;
use serde::{Deserialize, de::DeserializeOwned};
use serde_json::{Value, json};
use std::{cell::RefCell, collections::HashMap};
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    AbortSignal, CustomEvent, CustomEventInit, Document, Element, Event, EventSource, EventTarget,
    Headers, HtmlButtonElement, HtmlElement, HtmlIFrameElement, HtmlTextAreaElement, InputEvent,
    KeyboardEvent, MessageEvent, RequestInit, ResizeObserver, Response, Window,
};

#[derive(Clone, Deserialize, PartialEq)]
struct Pane {
    id: String,
    window: u32,
    name: String,
    index: u32,
    active: bool,
    dead: bool,
    width: usize,
}

impl Pane {
    fn label(&self) -> String {
        match self.name.as_str() {
            "cdx" => "Codex".into(),
            "clw" => "OpenClaw".into(),
            "docs" if self.index == 0 => "Documents".into(),
            "docs" => "Documents · lower".into(),
            "cc" => "Claude Code".into(),
            "ssh" => format!("SSH {}", self.window),
            "shell" => format!("Shell {}", self.window),
            _ => self.name.clone(),
        }
    }
}

#[derive(Deserialize)]
struct Listing {
    panes: Vec<Pane>,
}

#[derive(Deserialize, Default, PartialEq)]
struct Frame {
    text: String,
    #[serde(default)]
    kinds: String,
}

#[derive(Default)]
struct State {
    pane: Option<Pane>,
    panes: Vec<Pane>,
    drafts: HashMap<String, (String, u32)>,
    revision: u32,
    online: bool,
    busy: bool,
    ctrl: bool,
    raw: bool,
    gpu: bool,
    follow: bool,
    viewport: [i32; 4],
    scheduled: bool,
    listing: u32,
    browsing: u32,
    frame: Frame,
    rendered: Vec<Message>,
    stamps: Vec<String>,
    activity: Option<(String, Option<u64>)>,
    started: Option<f64>,
    stream: Option<EventSource>,
    pending: Option<String>,
}

thread_local! {
    static UI: RefCell<State> = RefCell::default();
}

fn state<T>(f: impl FnOnce(&mut State) -> T) -> T {
    UI.with_borrow_mut(f)
}

fn window() -> Window {
    web_sys::window().unwrap()
}
fn doc() -> Document {
    window().document().unwrap()
}
fn el(id: &str) -> HtmlElement {
    doc().get_element_by_id(id).unwrap().unchecked_into()
}
fn editor() -> HtmlTextAreaElement {
    el("message").unchecked_into()
}
fn attr(id: &str, k: &str, v: &str) {
    let _ = el(id).set_attribute(k, v);
}
fn attr_bool(id: &str, k: &str, v: bool) {
    attr(id, k, if v { "true" } else { "false" });
}
fn set_disabled(id: &str, v: bool) {
    el(id).unchecked_into::<HtmlButtonElement>().set_disabled(v);
}
fn on(target: &EventTarget, name: &str, f: impl FnMut(Event) + 'static) {
    let cb = Closure::<dyn FnMut(Event)>::new(f).into_js_value();
    target
        .add_event_listener_with_callback(name, cb.unchecked_ref())
        .unwrap();
}
fn after(ms: i32, f: impl FnOnce() + 'static) {
    let cb = Closure::once_into_js(f);
    let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(cb.unchecked_ref(), ms);
}
fn paint(f: impl FnOnce() + 'static) {
    let cb = Closure::once_into_js(f);
    let _ = window().request_animation_frame(cb.unchecked_ref());
}
fn warn(s: &str) {
    el("notice").set_text_content(Some(s));
    el("notice").set_hidden(s.is_empty());
}

async fn request<T: DeserializeOwned>(route: &str, payload: Option<Value>) -> Result<T, JsValue> {
    let opts = RequestInit::new();
    opts.set_signal(Some(&AbortSignal::timeout_with_u32(if payload.is_some() {
        30000
    } else {
        8500
    })));
    if let Some(data) = payload {
        opts.set_method("POST");
        let headers = Headers::new()?;
        headers.set("Content-Type", "application/json")?;
        headers.set("X-Tmux-Request", "1")?;
        opts.set_headers_headers(&headers);
        opts.set_body_opt_str(Some(&data.to_string()));
    }
    let response: Response =
        JsFuture::from(window().fetch_with_str_and_init(&format!("/api/{route}"), &opts))
            .await?
            .dyn_into()?;
    if !response.ok() {
        return Err(JsValue::NULL);
    }
    let body = JsFuture::from(response.text()?)
        .await?
        .as_string()
        .ok_or(JsValue::NULL)?;
    serde_json::from_str(&body).map_err(|_| JsValue::NULL)
}

fn is_shell() -> bool {
    state(|s| {
        s.pane
            .as_ref()
            .is_some_and(|p| matches!(p.name.as_str(), "shell" | "docs" | "ssh" | "pi2"))
    })
}
fn controls() {
    timing::refresh();
    state(|s| {
        let dead = s.pane.as_ref().is_some_and(|p| p.dead);
        let disabled = s.busy || !s.online || s.pane.is_none();
        let empty = editor().value().is_empty();
        for id in ["send", "paste"] {
            set_disabled(id, disabled || empty || dead);
        }
        set_disabled("new", s.busy || !s.online);
        set_disabled("folder", s.pane.is_none());
        ssh::update(disabled);
        set_disabled("retry", disabled);
        el("send").set_hidden(dead);
        el("retry").set_hidden(!dead);
        editor().set_read_only(dead);
        attr_bool("ctrl", "aria-pressed", s.ctrl);
        set_disabled("ctrl", disabled || dead);
        let keys = el("keys").query_selector_all("[data-key]").unwrap();
        for i in 0..keys.length() {
            keys.item(i)
                .unwrap()
                .unchecked_into::<HtmlButtonElement>()
                .set_disabled(disabled || dead);
        }
        let status = if !s.online {
            "Reconnecting"
        } else if dead {
            "Exited"
        } else {
            "Live"
        };
        attr("state", "aria-label", status);
        attr("state", "title", status);
        el("state").set_class_name(if s.online && !dead { "live" } else { "" });
    });
}
fn resize_editor() {
    let input = editor();
    // Avoid measuring a collapsed textarea on every keystroke. Modern Safari
    // sizes the field in CSS, older browsers need a multiline fallback.
    if !web_sys::css::supports_with_value("field-sizing", "content").unwrap_or(false)
        && (input.client_height() > 30 || input.scroll_height() > input.client_height())
    {
        let _ = input.style().set_property("height", "auto");
        let _ = input
            .style()
            .set_property("height", &format!("{}px", input.scroll_height()));
    }
    let disabled = state(|s| s.busy || !s.online || s.pane.as_ref().is_none_or(|p| p.dead))
        || input.value().is_empty();
    for b in ["send", "paste"] {
        set_disabled(b, disabled);
    }
}
fn schedule_viewport() {
    if !state(|s| std::mem::replace(&mut s.scheduled, true)) {
        paint(|| {
            state(|s| s.scheduled = false);
            viewport();
        });
    }
}
fn viewport() {
    let Some(v) = window().visual_viewport() else {
        return;
    };
    if (v.scale() - 1.).abs() > 0.01 || v.width() <= 0. || v.height() <= 0. {
        return;
    }
    // Track the actual visible rectangle once per frame. No animated CSS
    // heights, focus timers or layout reads after writes during keyboard motion.
    let rect =
        [v.width(), v.height(), v.offset_left(), v.offset_top()].map(|n| n.max(0.).round() as i32);
    let previous = state(|s| std::mem::replace(&mut s.viewport, rect));
    if previous == rect {
        return;
    }
    let root: HtmlElement = doc().document_element().unwrap().unchecked_into();
    for (i, key) in ["--width", "--height", "--left", "--top"]
        .iter()
        .enumerate()
    {
        if previous[i] != rect[i] {
            let _ = root.style().set_property(key, &format!("{}px", rect[i]));
        }
    }
    let h = rect[1];
    for (name, condition) in [
        ("compact", h < 510),
        ("short", h < 340),
        ("shortest", h < 165),
    ] {
        let _ = root.class_list().toggle_with_force(name, condition);
    }
    if previous[0] != rect[0] {
        paint(resize_editor);
    }
}
fn scrollable() -> HtmlElement {
    el(if state(|s| s.raw) { "output" } else { "thread" })
}
fn bottom() {
    let list = scrollable();
    let end = (list.scroll_height() - list.client_height()).max(0);
    if list.scroll_top() != end {
        list.set_scroll_top(end);
    }
    state(|s| s.follow = true);
    el("bottom").set_hidden(true);
}
fn scroll() {
    let list = scrollable();
    let near = list.scroll_height() - list.scroll_top() - list.client_height() < 36;
    state(|s| s.follow = near);
    el("bottom").set_hidden(near || state(|s| s.raw && s.gpu));
}

fn font_size() -> i32 {
    match el("screen").client_width() {
        0..370 => 11,
        370..600 => 12,
        _ => 13,
    }
}

fn fit() {
    if !el("directory").hidden() {
        return;
    }
    if state(|s| s.follow) {
        bottom();
    }
    // A viewport belongs to one phone. Never resize a shared tmux window
    // when the keyboard, controls or another browser change size.
    if !state(|s| s.raw) {
        return;
    }
    let size = font_size();
    let _ = el("output")
        .style()
        .set_property("font-size", &format!("{size}px"));
    render_gpu(false);
}
fn render_gpu(reset: bool) {
    if !state(|s| s.raw && s.gpu) {
        return;
    }
    let detail = Array::new();
    state(|s| detail.push(&s.frame.text.trim_end_matches('\n').into()));
    detail.push(&reset.into());
    detail.push(&font_size().into());
    let init = CustomEventInit::new();
    init.set_detail(&detail);
    if let Ok(e) = CustomEvent::new_with_event_init_dict("gpui-render", &init) {
        let _ = el("gpu").dispatch_event(&e);
    }
}
fn view() {
    let (raw, gpu) = state(|s| (s.raw, s.gpu));
    attr_bool("terminal", "aria-pressed", raw);
    let frame: HtmlIFrameElement = el("gpu").unchecked_into();
    el("thread").set_hidden(raw);
    el("output").set_hidden(!raw || gpu);
    frame.set_hidden(!raw);
    let _ = frame
        .style()
        .set_property("visibility", if gpu { "visible" } else { "hidden" });
    if raw && !frame.has_attribute("src") {
        frame.set_src("/gpui/index.html");
    }
    render(true);
    fit();
}
fn render(reset: bool) {
    let list = el("messages");
    let follow = state(|s| s.follow) || reset;
    let raw = state(|s| s.raw);
    if raw {
        if state(|s| s.gpu) {
            render_gpu(reset);
        } else {
            state(|s| el("output").set_text_content(Some(s.frame.text.trim_end_matches('\n'))));
        }
    } else {
        state(|s| {
            let Some(p) = &s.pane else { return };
            let items = messages::parse(
                &p.name,
                s.frame.text.trim_end_matches('\n'),
                &s.frame.kinds,
                p.width,
            );
            // Stable turns keep selection and scroll position during streaming.
            let shared = items
                .iter()
                .zip(&s.rendered)
                .take_while(|(a, b)| a == b)
                .count();
            while list.child_element_count() as usize > shared {
                list.last_element_child().unwrap().remove();
            }
            let observed = timing::observed();
            let mut stamps = s.stamps.split_off(shared).into_iter();
            for (i, item) in items.iter().enumerate().skip(shared) {
                let article = doc().create_element("article").unwrap();
                article.set_class_name(item.role);
                article.set_inner_html(&format::render(&item.text, item.role));
                let prior = stamps.next();
                let mut stamp = String::new();
                if matches!(item.role, "incoming" | "outgoing") {
                    let continuing = s.rendered.get(i).is_some_and(|old| {
                        old.role == item.role && item.text.starts_with(&old.text)
                    });
                    stamp = timing::stamp(&item.text)
                        .or_else(|| prior.filter(|_| continuing))
                        .unwrap_or_else(|| observed.clone());
                    let row = doc().create_element("div").unwrap();
                    row.set_class_name("turn");
                    let _ = row.set_attribute("data-time", &stamp);
                    let _ = row.append_child(&article);
                    let _ = list.append_child(&row);
                } else {
                    let _ = list.append_child(&article);
                }
                s.stamps.push(stamp);
            }
            s.rendered = items;
        });
    }
    if !el("directory").hidden() {
        return;
    }
    if follow { bottom() } else { scroll() }
}
fn display(mut frame: Frame) {
    if frame.text.ends_with('\n') {
        frame.text.pop();
    }
    if state(|s| {
        if s.frame == frame {
            return false;
        }
        s.frame = frame;
        true
    }) {
        timing::refresh();
        render(false);
    }
}
fn directory() {
    if el("directory").hidden() {
        return;
    }
    let Some(id) = state(|s| s.pane.as_ref().map(|p| p.id.clone())) else {
        return;
    };
    let ticket = state(|s| s.browsing);
    spawn_local(async move {
        let data = request::<Value>(&format!("cwd/{id}"), None).await;
        if !state(|s| s.browsing == ticket) {
            return;
        }
        if !el("directory").hidden() && current(&id) {
            let text = data
                .as_ref()
                .ok()
                .and_then(|v| v["cwd"].as_str())
                .unwrap_or("~");
            crate::browser::open(text);
        }
    });
}
fn panel(button: &str, id: &str, open: bool) {
    if el(id).hidden() != open {
        return;
    }
    el(id).set_hidden(!open);
    attr_bool(button, "aria-expanded", open);
    if id == "directory" {
        state(|s| s.browsing += 1);
        if open {
            let _ = editor().blur();
            directory();
        } else {
            crate::browser::close();
        }
    }
    if id == "shortcuts" && !open {
        ssh::toggle(false);
        state(|s| s.ctrl = false);
        controls();
    }
}
fn toggle(button: &str) {
    let target = el(button).get_attribute("aria-controls").unwrap();
    let open = el(&target).hidden();
    for (b, id) in [
        ("windows", "tabs"),
        ("folder", "directory"),
        ("tools", "shortcuts"),
    ] {
        panel(b, id, b == button && open);
    }
    if open && button == "windows" {
        refresh();
    }
}
fn tabs() {
    let nav = el("tabs");
    nav.set_text_content(None);
    state(|s| {
        for p in &s.panes {
            let b = doc().create_element("button").unwrap();
            b.set_text_content(Some(&p.label()));
            for (name, value) in [
                ("data-id", p.id.clone()),
                ("data-window", p.window.to_string()),
                ("data-index", p.index.to_string()),
                ("aria-current", p.active.to_string()),
            ] {
                let _ = b.set_attribute(name, &value);
            }
            let _ = nav.append_child(&b);
        }
    });
}
fn current(id: &str) -> bool {
    state(|s| s.pane.as_ref().is_some_and(|p| p.id == id))
}
fn disconnect() {
    state(|s| {
        if let Some(stream) = s.stream.take() {
            stream.close();
        }
        s.pending = None;
    });
}
fn is_stream(event: &Event) -> bool {
    state(|s| {
        s.stream
            .as_ref()
            .is_some_and(|src| event.target().as_ref() == Some(src.as_ref()))
    })
}
fn connect(p: &Pane) {
    if p.dead || state(|s| s.stream.is_some()) {
        return;
    }
    let Ok(source) = EventSource::new(&format!("/api/stream/{}", p.id)) else {
        return;
    };
    on(&source, "message", |e| {
        if !is_stream(&e) {
            return;
        }
        let Some(data) = e.unchecked_into::<MessageEvent>().data().as_string() else {
            return;
        };
        if state(|s| s.pending.replace(data).is_some()) {
            return;
        }
        paint(|| {
            if let Some(data) = state(|s| s.pending.take())
                && let Ok(frame) = serde_json::from_str(&data)
            {
                display(frame);
            }
        });
    });
    on(&source, "selection", |e| {
        if is_stream(&e) {
            refresh()
        }
    });
    for event in ["error", "unavailable"] {
        on(&source, event, |e| {
            if is_stream(&e) {
                disconnect();
                state(|s| s.online = false);
                controls();
                after(600, refresh);
            }
        });
    }
    state(|s| s.stream = Some(source));
}
fn select(pane: &Pane) {
    let changed = !current(&pane.id);
    if changed {
        panel("folder", "directory", false);
        crate::uploads::clear();
        disconnect();
        let input = editor();
        let draft = state(|s| {
            if let Some(old) = s.pane.take() {
                let text = input.value();
                if text.is_empty() {
                    s.drafts.remove(&old.id);
                } else {
                    s.drafts.insert(old.id, (text, s.revision));
                }
            }
            s.online = false;
            s.ctrl = false;
            s.follow = true;
            s.revision += 1;
            s.frame = Frame::default();
            s.rendered.clear();
            s.stamps.clear();
            s.drafts
                .remove(&pane.id)
                .map(|(text, _)| text)
                .unwrap_or_default()
        });
        input.set_value(&draft);
        el("messages").set_text_content(None);
        el("output").set_text_content(None);
        el("cwd").set_text_content(None);
        warn("");
        render_gpu(true);
    }
    let width_changed = state(|s| {
        s.pane
            .replace(pane.clone())
            .is_some_and(|old| old.width != pane.width)
    });
    el("name").set_text_content(Some(&pane.label()));
    if changed {
        attr(
            "message",
            "enterkeyhint",
            if is_shell() { "send" } else { "enter" },
        );
        attr(
            "message",
            "aria-label",
            if is_shell() { "Command" } else { "Message" },
        );
        resize_editor();
        controls();
        fit();
    } else if width_changed {
        render(false);
    }
}
async fn read_pane(ticket: u32) -> Result<(), JsValue> {
    let list = request::<Listing>("panes", None).await?;
    if state(|s| ticket != s.listing) {
        return Ok(());
    }
    let selected = list.panes.iter().find(|p| p.active).cloned();
    if state(|s| {
        if s.panes == list.panes {
            return false;
        }
        s.panes = list.panes;
        s.drafts.retain(|id, _| s.panes.iter().any(|p| &p.id == id));
        true
    }) {
        tabs();
    }
    let Some(p) = selected else {
        warn("The active pane is unavailable.");
        return Err(JsValue::NULL);
    };
    if el("notice").text_content().as_deref() == Some("The active pane is unavailable.") {
        warn("");
    }
    select(&p);
    if state(|s| s.stream.is_none()) {
        let frame = request::<Frame>(&format!("pane/{}", p.id), None).await?;
        if state(|s| ticket != s.listing) || !current(&p.id) {
            return Ok(());
        }
        display(frame);
        connect(&p);
    }
    Ok(())
}
fn refresh() {
    if doc().hidden() {
        return;
    }
    let ticket = state(|s| {
        s.listing += 1;
        s.listing
    });
    spawn_local(async move {
        let result = read_pane(ticket).await;
        if state(|s| s.listing != ticket) {
            return;
        }
        state(|s| s.online = result.is_ok());
        if result.is_err() {
            disconnect();
        }
        controls();
        after(if result.is_ok() { 4000 } else { 1400 }, move || {
            if state(|s| s.listing == ticket) {
                refresh();
            }
        });
    });
}

fn post(path: String, data: Value) {
    let Some((id, revision)) = state(|s| {
        if s.busy || (!s.online && data["key"] != "Select") {
            return None;
        }
        s.busy = true;
        s.ctrl = false;
        Some((s.pane.as_ref().map(|p| p.id.clone()), s.revision))
    }) else {
        return;
    };
    controls();
    warn("");
    spawn_local(async move {
        let result = request::<Value>(&path, Some(data.clone())).await;
        if result.is_err() && path == "ssh" {
            warn("Couldn’t confirm the SSH window. Check the destination and windows.");
        } else if result.is_err() {
            warn("Unconfirmed. Check the window before retrying.");
        } else if let (Some(id), Some(sent)) = (id, data["text"].as_str()) {
            if current(&id) && state(|s| s.revision == revision) && editor().value() == sent {
                editor().set_value("");
                resize_editor();
            } else if !current(&id) {
                state(|s| {
                    if s.drafts
                        .get(&id)
                        .is_some_and(|(draft, rev)| *rev == revision && draft == sent)
                    {
                        s.drafts.remove(&id);
                    }
                });
            }
        }
        state(|s| s.busy = false);
        controls();
        refresh();
    });
}
fn send(data: Value) {
    if let Some(id) = state(|s| s.pane.as_ref().map(|p| p.id.clone())) {
        post(format!("pane/{id}"), data);
    }
}
fn submit(enter: bool) {
    let text = editor().value();
    if !text.is_empty() {
        send(json!({"text":text,"enter":enter}));
    }
}
fn control_letter(text: &str) -> bool {
    if !state(|s| s.ctrl) {
        return false;
    }
    let key = text.to_ascii_lowercase();
    if matches!(key.as_bytes(), [b'a'..=b'z' | b'[']) {
        send(json!({"key":format!("C-{key}")}));
        return true;
    }
    false
}
fn clicked(e: Event) {
    let Some(b) = e
        .target()
        .and_then(|v| v.dyn_into::<Element>().ok())
        .and_then(|el| el.closest("button").ok().flatten())
    else {
        return;
    };
    match b.id().as_str() {
        "new" => {
            panel("windows", "tabs", false);
            panel("folder", "directory", false);
            post("windows".into(), json!({}));
        }
        "windows" | "folder" | "tools" => toggle(&b.id()),
        "ssh" => ssh::toggle(el("sshPanel").hidden()),
        "connect" => ssh::connect(),
        "ctrl" => {
            state(|s| s.ctrl = !s.ctrl);
            let _ = editor().focus();
            controls();
        }
        "terminal" => {
            state(|s| s.raw = !s.raw);
            panel("tools", "shortcuts", false);
            view();
        }
        "send" => submit(true),
        "paste" => submit(false),
        "retry" => send(json!({"key":"Retry"})),
        "bottom" => bottom(),
        _ => {
            if let Some(host) = b.get_attribute("data-host") {
                ssh::choose(&host)
            } else if let Some(key) = b.get_attribute("data-key") {
                send(json!({"key":key}));
            } else if let Some(id) = b.get_attribute("data-id") {
                panel("windows", "tabs", false);
                post(format!("pane/{id}"), json!({"key":"Select"}));
            }
        }
    }
}
fn suspend() {
    disconnect();
    state(|s| {
        s.listing += 1;
        s.online = false;
    });
    controls();
}

// Add only the paths the user has explicitly selected. Browser selections
// use UTF-16 offsets. Keep punctuation, surrounding whitespace and emoji intact.
fn insert_paths(paths: String) {
    let field = editor();
    let text = field.value();
    let units: Vec<u16> = text.encode_utf16().collect();
    let a = field
        .selection_start()
        .ok()
        .flatten()
        .unwrap_or(units.len() as u32);
    let b = field.selection_end().ok().flatten().unwrap_or(a);
    let needs_space = |n: usize| {
        units
            .get(n)
            .is_some_and(|&u| !matches!(u, 9 | 10 | 13 | 32))
    };
    let mut addition = paths;
    if a > 0 && needs_space(a as usize - 1) {
        addition.insert(0, ' ');
    }
    if needs_space(b as usize) {
        addition.push(' ');
    }
    if field
        .set_range_text_with_start_and_end_and_mode(&addition, a, b, "end")
        .is_ok()
    {
        state(|s| s.revision += 1);
        resize_editor();
        let _ = field.focus();
        if b as usize == units.len() {
            paint(|| {
                let input = editor();
                if input.selection_end().ok().flatten() == Some(input.text_length()) {
                    input.set_scroll_top(input.scroll_height());
                }
            });
        }
    }
}

#[wasm_bindgen(start)]
pub fn start() -> Result<(), JsValue> {
    ssh::start();
    touch::start();
    timing::start();
    crate::uploads::start(insert_paths);
    crate::browser::start(insert_paths, || panel("folder", "directory", false));
    state(|s| s.follow = true);
    for event in ["focusin", "focusout"] {
        on(&doc(), event, |event| {
            let Some(target) = event.target().and_then(|t| t.dyn_into::<Element>().ok()) else {
                return;
            };
            if !matches!(target.id().as_str(), "message" | "host" | "filter") {
                return;
            }
            schedule_viewport();
            // WebKit may settle after its last resize event. Read the current
            // viewport again, never a cached keyboard size or a guessed inset.
            // Unchanged geometry does not cause a style write or scroll.
            for ms in [260, 620] {
                after(ms, schedule_viewport);
            }
        });
    }
    on(&doc(), "click", clicked);
    on(&doc(), "pointerdown", |e| {
        if doc().active_element().is_some_and(|a| a.id() == "message")
            && e.target()
                .and_then(|a| a.dyn_into::<Element>().ok())
                .is_some_and(|t| t.closest("button").ok().flatten().is_some())
        {
            e.prevent_default();
        }
    });
    on(&editor(), "input", |_| {
        state(|s| s.revision += 1);
        resize_editor();
    });
    on(&editor(), "beforeinput", |e| {
        let input: InputEvent = e.unchecked_into();
        if input.cancelable()
            && !input.is_composing()
            && input.input_type() == "insertText"
            && input.data().is_some_and(|data| control_letter(&data))
        {
            input.prevent_default();
        }
    });
    on(&editor(), "keydown", |e| {
        let k: KeyboardEvent = e.unchecked_into();
        if k.is_composing() {
            return;
        }
        if k.key() == "Enter" && (k.meta_key() || k.ctrl_key() || (is_shell() && !k.shift_key())) {
            k.prevent_default();
            if is_shell() && editor().value().is_empty() {
                send(json!({"key":"Enter"}));
            } else {
                submit(true);
            }
        } else if control_letter(&k.key()) {
            k.prevent_default();
        }
    });
    for id in ["thread", "output"] {
        on(&el(id), "scroll", move |_| {
            if !el(id).hidden() {
                scroll();
            }
        });
    }
    for (event, ready) in [("gpui-ready", true), ("gpui-error", false)] {
        on(&el("gpu"), event, move |_| {
            state(|s| s.gpu = ready);
            view();
        });
    }
    let cb = Closure::<dyn FnMut()>::new(fit).into_js_value();
    ResizeObserver::new(cb.unchecked_ref())?.observe(&el("screen"));
    if let Some(v) = window().visual_viewport() {
        for name in ["scroll", "resize", "scrollend"] {
            on(&v, name, |_| schedule_viewport());
        }
    }
    for name in ["resize", "orientationchange", "scroll"] {
        on(&window(), name, |_| schedule_viewport());
    }
    on(&window(), "online", |_| refresh());
    on(&window(), "pagehide", |_| suspend());
    on(&window(), "pageshow", |_| {
        viewport();
        refresh()
    });
    on(&doc(), "visibilitychange", |_| {
        if doc().hidden() {
            suspend()
        } else {
            viewport();
            refresh()
        }
    });
    viewport();
    controls();
    refresh();
    Ok(())
}
