//! Browse machine-local names without reading file contents or sending commands.
use crate::uploads::path_argument;
use serde::Deserialize;
use serde_json::json;
use std::cell::RefCell;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::{JsFuture, spawn_local};
use web_sys::{
    AbortController, Event, Headers, HtmlButtonElement, HtmlElement, HtmlInputElement, RequestInit,
    RequestRedirect, Response,
};

#[derive(Deserialize)]
struct Entry {
    name: String,
    dir: bool,
}

#[derive(Deserialize)]
struct Page {
    path: String,
    parent: Option<String>,
    entries: Vec<Entry>,
    truncated: bool,
}

#[derive(Default)]
struct Browser {
    cwd: String,
    path: String,
    parent: Option<String>,
    hidden: bool,
    count: usize,
    generation: u64,
    pending: Option<AbortController>,
}

impl Browser {
    // Invalidate delayed filter timers and responses, even if a later pane
    // happens to have the very same current directory.
    fn cancel(&mut self) {
        self.generation += 1;
        if let Some(controller) = self.pending.take() {
            controller.abort();
        }
    }
}

thread_local! {
    static BROWSER: RefCell<Browser> = RefCell::default();
}

fn element(id: &str) -> HtmlElement {
    web_sys::window()
        .unwrap()
        .document()
        .unwrap()
        .get_element_by_id(id)
        .unwrap()
        .unchecked_into()
}

fn button(id: &str) -> HtmlButtonElement {
    element(id).unchecked_into()
}

fn filter() -> HtmlInputElement {
    element("filter").unchecked_into()
}

fn status(message: &str) {
    element("fileStatus").set_text_content(Some(message));
}

fn on(id: &str, event: &str, f: impl Fn(Event) + 'static) {
    let callback = Closure::<dyn Fn(Event)>::new(f).into_js_value();
    element(id)
        .add_event_listener_with_callback(event, callback.unchecked_ref())
        .unwrap();
}

pub fn start(insert: fn(String), dismiss: fn()) {
    let choose = move |path: &str| {
        if let Some(argument) = path_argument(path) {
            dismiss();
            insert(argument);
        } else {
            status("This path cannot be inserted safely.");
        }
    };
    on("home", "click", |_| navigate("~".into()));
    on("documents", "click", |_| navigate("~/Documents".into()));
    on("currentDir", "click", |_| {
        navigate(BROWSER.with_borrow(|s| s.cwd.clone()))
    });
    on("up", "click", |_| {
        if let Some(parent) = BROWSER.with_borrow(|s| s.parent.clone()) {
            navigate(parent);
        }
    });
    on("hiddenFiles", "click", |_| {
        BROWSER.with_borrow_mut(|s| s.hidden = !s.hidden);
        load(false, false);
    });
    on("filter", "input", |_| load(false, true));
    on("more", "click", |_| load(true, false));
    on("insertFolder", "click", move |_| {
        choose(&BROWSER.with_borrow(|s| s.path.clone()));
    });
    on("entries", "click", move |event| {
        let Some(row) = event
            .target()
            .and_then(|e| e.dyn_into::<HtmlButtonElement>().ok())
        else {
            return;
        };
        let name = row.text_content().unwrap_or_default();
        let path = BROWSER.with_borrow(|s| format!("{}/{}", s.path.trim_end_matches('/'), name));
        if row.class_list().contains("directory") {
            navigate(path);
        } else {
            choose(&path);
        }
    });
}

pub fn open(cwd: &str) {
    close();
    let known = cwd == "~" || cwd.starts_with("~/") || cwd.starts_with('/');
    button("currentDir").set_disabled(!known);
    let path = if known { cwd } else { "~" };
    BROWSER.with_borrow_mut(|s| s.cwd = path.into());
    navigate(path.into());
}

pub fn close() {
    BROWSER.with_borrow_mut(|s| {
        s.cancel();
        *s = Browser {
            generation: s.generation,
            ..Browser::default()
        };
    });
    filter().set_value("");
    for id in ["entries", "cwd", "fileStatus"] {
        element(id).set_text_content(None);
    }
    button("up").set_disabled(true);
    button("insertFolder").set_disabled(true);
    element("more").set_hidden(true);
    let _ = element("hiddenFiles").set_attribute("aria-pressed", "false");
}

fn navigate(path: String) {
    if path.is_empty() {
        return;
    }
    filter().set_value("");
    // Leave a way back if the new directory turns out to be inaccessible.
    let parent = path.trim_end_matches('/').rsplit_once('/').map(|(p, _)| {
        if p.is_empty() {
            "/".to_owned()
        } else {
            p.to_owned()
        }
    });
    button("up").set_disabled(parent.is_none());
    element("cwd").set_text_content(Some(&path));
    BROWSER.with_borrow_mut(|s| {
        s.path = path;
        s.parent = parent;
    });
    load(false, false);
}

fn load(append: bool, debounce: bool) {
    let generation = BROWSER.with_borrow_mut(|s| {
        s.cancel();
        if !append {
            s.count = 0;
        }
        let _ = element("hiddenFiles")
            .set_attribute("aria-pressed", if s.hidden { "true" } else { "false" });
        s.generation
    });
    if !append {
        element("entries").set_text_content(None);
        element("entries").set_scroll_top(0);
        element("more").set_hidden(true);
        button("insertFolder").set_disabled(true);
    }
    status("Loading…");
    button("more").set_disabled(true);

    let run = move || {
        if !BROWSER.with_borrow(|s| s.generation == generation && !s.path.is_empty()) {
            return;
        }
        spawn_local(async move {
            let page = request(generation).await;
            BROWSER.with_borrow_mut(|s| {
                if s.generation != generation {
                    return;
                }
                s.pending = None;
                button("more").set_disabled(false);
                match page {
                    Ok(data) if s.count == 0 || data.path == s.path => render(s, data),
                    Err(code) if code.as_f64() == Some(504.) => {
                        status("Folder timed out. Check for a permission prompt on the host.")
                    }
                    Err(code) if code.as_f64() == Some(403.) => {
                        status("Folder access denied on the host.")
                    }
                    _ => status("Couldn’t read this folder. Check access or try again."),
                }
            });
        });
    };
    if debounce {
        let callback = Closure::once_into_js(run);
        let _ = web_sys::window()
            .unwrap()
            .set_timeout_with_callback_and_timeout_and_arguments_0(callback.unchecked_ref(), 180);
    } else {
        run();
    }
}

async fn request(generation: u64) -> Result<Page, JsValue> {
    let controller = AbortController::new()?;
    let body = BROWSER
        .with_borrow_mut(|s| {
            if generation != s.generation {
                return None;
            }
            s.pending = Some(controller.clone());
            Some(
                json!({
                    "path": s.path,
                    "hidden": s.hidden,
                    "offset": s.count,
                    "query": filter().value(),
                })
                .to_string(),
            )
        })
        .ok_or(JsValue::NULL)?;
    let headers = Headers::new()?;
    headers.set("Content-Type", "application/json")?;
    headers.set("X-Tmux-Request", "1")?;
    let opts = RequestInit::new();
    opts.set_method("POST");
    opts.set_redirect(RequestRedirect::Error);
    opts.set_headers_headers(&headers);
    opts.set_body_opt_str(Some(&body));
    opts.set_signal(Some(&controller.signal()));
    let window = web_sys::window().unwrap();
    let response: Response = JsFuture::from(window.fetch_with_str_and_init("/api/browse", &opts))
        .await?
        .dyn_into()?;
    if !response.ok() {
        return Err(JsValue::from(response.status()));
    }
    let body = JsFuture::from(response.text()?)
        .await?
        .as_string()
        .ok_or(JsValue::NULL)?;
    let page: Page = serde_json::from_str(&body).map_err(|_| JsValue::NULL)?;
    if !page.path.starts_with('/') || page.parent.as_ref().is_some_and(|p| !p.starts_with('/')) {
        return Err(JsValue::NULL);
    }
    Ok(page)
}

fn render(s: &mut Browser, page: Page) {
    s.path = page.path;
    s.parent = page.parent;
    let location = element("cwd");
    location.set_text_content(Some(&s.path));
    location.set_scroll_left(location.scroll_width());
    button("up").set_disabled(s.parent.is_none());
    button("insertFolder").set_disabled(false);
    element("more").set_hidden(!page.truncated || page.entries.is_empty());
    let list = element("entries");
    let document = list.owner_document().unwrap();
    s.count += page.entries.len();
    for entry in page.entries {
        if matches!(entry.name.as_str(), "" | "." | "..") || entry.name.contains('/') {
            continue;
        }
        let row: HtmlButtonElement = document.create_element("button").unwrap().unchecked_into();
        row.set_type("button");
        row.set_class_name(if entry.dir {
            "file-row directory"
        } else {
            "file-row file"
        });
        row.set_text_content(Some(&entry.name));
        let action = if entry.dir {
            "Open folder"
        } else {
            "Insert path"
        };
        let _ = row.set_attribute("aria-label", &format!("{action} {}", entry.name));
        list.append_child(&row).unwrap();
    }
    match s.count {
        0 if filter().value().is_empty() => status("Folder is empty"),
        0 => status("No matches"),
        1 => status("1 item"),
        n => status(&format!("{n} items")),
    }
}
